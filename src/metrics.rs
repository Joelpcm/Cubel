//! How the servers were doing: now, and in the past for the charts.

use crate::{
    accounts::time,
    connect::Result,
    db::{Db, now},
    proto::MetricsSample,
};
use parking_lot::Mutex;
use prost::Message;
use rusqlite::params;
use std::collections::{BTreeMap, HashMap, VecDeque};

/// Seconds between samples.
pub const STEP: i64 = 5;
const HOUR: i64 = 3600;
const MINUTE: i64 = 60;
const QUARTER: i64 = 900;
const KEEP_MINUTES: i64 = 7 * 24 * HOUR;
const KEEP_QUARTERS: i64 = 365 * 24 * HOUR;
/// Points of a chart when nobody says how many.
const POINTS: i64 = 300;

#[derive(Default)]
pub struct Metrics {
    recent: Mutex<HashMap<String, VecDeque<MetricsSample>>>,
}

fn at(sample: &MetricsSample) -> i64 {
    sample.timestamp.as_ref().map_or(0, |time| time.seconds)
}

/// Several samples as one.
fn together(samples: &[MetricsSample], start: i64, resolution: i64) -> MetricsSample {
    let mean = |of: fn(&MetricsSample) -> f64, zeros: bool| {
        // Without the agent there is no zero, but nothing.
        let values: Vec<f64> = samples.iter().map(of).filter(|value| zeros || *value > 0.0).collect();
        if values.is_empty() { 0.0 } else { values.iter().sum::<f64>() / values.len() as f64 }
    };
    let sum = |of: fn(&MetricsSample) -> i64| samples.iter().map(of).sum();
    let last = samples.last().cloned().unwrap_or_default();
    MetricsSample {
        timestamp: Some(time(start)),
        tps: mean(|one| one.tps, false),
        mspt: mean(|one| one.mspt, false),
        players: samples.iter().map(|one| one.players).max().unwrap_or_default(),
        cpu_percent: mean(|one| one.cpu_percent, true),
        memory_mb: mean(|one| one.memory_mb, true),
        disk_bytes: last.disk_bytes,
        heap_used_mb: mean(|one| one.heap_used_mb, false),
        proxy_active_conns: samples.iter().map(|one| one.proxy_active_conns).max().unwrap_or_default(),
        proxy_bytes_in: sum(|one| one.proxy_bytes_in),
        proxy_bytes_out: sum(|one| one.proxy_bytes_out),
        proxy_logins: sum(|one| one.proxy_logins),
        id: 0,
        server_id: last.server_id,
        resolution: resolution as i32,
        gc_pause_count: sum(|one| one.gc_pause_count),
        gc_pause_total_ms: samples.iter().map(|one| one.gc_pause_total_ms).sum(),
        gc_pause_max_ms: samples.iter().map(|one| one.gc_pause_max_ms).fold(0.0, f64::max),
    }
}

fn grouped(samples: Vec<MetricsSample>, resolution: i64) -> Vec<MetricsSample> {
    let mut groups: BTreeMap<i64, Vec<MetricsSample>> = BTreeMap::new();
    for sample in samples {
        groups.entry(at(&sample).div_euclid(resolution) * resolution).or_default().push(sample);
    }
    groups.into_iter().map(|(start, group)| together(&group, start, resolution)).collect()
}

fn stored(tx: &rusqlite::Transaction, server: &str, resolution: i64, from: i64, to: i64) -> Result<Vec<MetricsSample>> {
    let rows: Vec<Vec<u8>> = tx
        .prepare_cached(
            "SELECT data FROM metrics WHERE server_id = ?1 AND resolution = ?2 AND at >= ?3 AND at <= ?4 ORDER BY at",
        )?
        .query_map(params![server, resolution, from, to], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows.iter().filter_map(|raw| MetricsSample::decode(raw.as_slice()).ok()).collect())
}

fn store(tx: &rusqlite::Transaction, sample: &MetricsSample) -> Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO metrics VALUES (?1, ?2, ?3, ?4)",
        params![sample.server_id, sample.resolution, at(sample), sample.encode_to_vec()],
    )?;
    Ok(())
}

impl Metrics {
    /// Take note of how a server is now.
    pub fn add(&self, db: &Db, sample: MetricsSample) -> Result<()> {
        let (server, new) = (sample.server_id.clone(), at(&sample));
        let done: Option<(i64, Vec<MetricsSample>)> = {
            let mut all = self.recent.lock();
            let recent = all.entry(server.clone()).or_default();
            let minute = recent.back().map(|last| at(last).div_euclid(MINUTE) * MINUTE);
            let done = minute.filter(|minute| new >= minute + MINUTE).map(|minute| {
                (minute, recent.iter().rev().take_while(|one| at(one) >= minute).cloned().collect::<Vec<_>>())
            });
            recent.push_back(sample);
            while recent.front().is_some_and(|first| at(first) < new - HOUR) {
                recent.pop_front();
            }
            done
        };
        let Some((minute, mut samples)) = done else { return Ok(()) };
        samples.reverse();
        db.with(|tx| {
            store(tx, &together(&samples, minute, MINUTE))?;
            let quarter = minute.div_euclid(QUARTER) * QUARTER;
            // Again with each minute, in case the panel ends before the quarter.
            store(tx, &together(&stored(tx, &server, MINUTE, quarter, quarter + QUARTER - 1)?, quarter, QUARTER))?;
            for (resolution, keep) in [(MINUTE, KEEP_MINUTES), (QUARTER, KEEP_QUARTERS)] {
                tx.execute(
                    "DELETE FROM metrics WHERE server_id = ?1 AND resolution = ?2 AND at < ?3",
                    params![server, resolution, new - keep],
                )?;
            }
            Ok(())
        })
    }

    pub fn last(&self, server: &str) -> Option<MetricsSample> {
        self.recent.lock().get(server)?.back().cloned()
    }

    /// The samples of the last seconds.
    pub fn recent(&self, server: &str, seconds: i64) -> Vec<MetricsSample> {
        let from = now() - seconds;
        let all = self.recent.lock();
        all.get(server).map_or_else(Vec::new, |own| own.iter().filter(|one| at(one) >= from).cloned().collect())
    }

    pub fn forget(&self, server: &str) {
        self.recent.lock().remove(server);
    }

    /// The samples between two moments, and the seconds of each one.
    pub fn history(
        &self,
        db: &Db,
        server: &str,
        from: Option<i64>,
        to: Option<i64>,
        resolution: i64,
    ) -> Result<(Vec<MetricsSample>, i64)> {
        let to = to.unwrap_or_else(now);
        let from = from.unwrap_or(to - HOUR).min(to);
        let steps = [STEP, 15, 30, MINUTE, 300, QUARTER, HOUR, 6 * HOUR, 24 * HOUR];
        let fits = |step: &&i64| (to - from) / **step <= POINTS;
        let mut resolution = match resolution {
            0 => *steps.iter().find(fits).unwrap_or(&steps[8]),
            some => some.max(STEP).max((to - from) / 5000),
        };
        // What is kept of the old is less detailed.
        let age = now() - from;
        if age > KEEP_MINUTES + HOUR {
            resolution = resolution.max(QUARTER);
        } else if age > HOUR + MINUTE {
            resolution = resolution.max(MINUTE);
        }
        let samples = if resolution < MINUTE {
            self.recent.lock().get(server).map_or_else(Vec::new, |own| own.iter().cloned().collect())
        } else {
            let kept = if resolution < QUARTER || resolution % QUARTER != 0 { MINUTE } else { QUARTER };
            db.with(|tx| stored(tx, server, kept, from, to))?
        };
        let samples = samples.into_iter().filter(|one| (from..=to).contains(&at(one))).collect();
        Ok((grouped(samples, resolution), resolution))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_samples_become_fewer() {
        let db = Db::in_memory().unwrap();
        db.with(|tx| tx.execute("INSERT INTO servers (id, config, settings) VALUES ('a', '{}', '{}')", [])).unwrap();
        let metrics = Metrics::default();
        let end = now();
        let start = (end - 2 * HOUR).div_euclid(QUARTER) * QUARTER;
        for at in (start..end).step_by(STEP as usize) {
            let tps = if at % 10 == 0 { 20.0 } else { 0.0 };
            let one = MetricsSample {
                timestamp: Some(time(at)),
                server_id: "a".into(),
                tps,
                cpu_percent: 50.0,
                gc_pause_count: 1,
                gc_pause_max_ms: (at % 60) as f64,
                ..Default::default()
            };
            metrics.add(&db, one).unwrap();
        }
        let (now, step) = metrics.history(&db, "a", Some(end - 600), None, 0).unwrap();
        assert!(step == 5 && now.len() >= 118, "{step} {}", now.len());
        let (minutes, step) = metrics.history(&db, "a", Some(start), Some(start + 599), 0).unwrap();
        assert_eq!((step, minutes.len()), (60, 10));
        assert_eq!((minutes[0].gc_pause_count, minutes[0].gc_pause_max_ms), (12, 55.0));
        assert_eq!((minutes[0].tps, minutes[0].cpu_percent), (20.0, 50.0), "nothing is not zero");
        let (quarters, _) = metrics.history(&db, "a", Some(start), Some(start + QUARTER - 1), QUARTER).unwrap();
        assert_eq!((quarters.len(), quarters[0].gc_pause_count), (1, 180));
        assert!(metrics.recent("a", 60).len() <= 13 && metrics.last("a").is_some());
    }
}
