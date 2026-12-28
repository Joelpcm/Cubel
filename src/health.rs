//! Advice about how a server is doing, in plain words.

use crate::{
    doctor::{Incident, Outcome},
    proto::{
        FindingSource as Source, MetricsSample, PerformanceFinding, PerformanceSeverity as Severity, Server,
        ServerAction,
    },
    settings::{Settings, flag, number},
};
use serde::Deserialize;

const DAY: i64 = 24 * 3600;

/// What the agent writes from inside the game.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Inside {
    pub at: i64,
    pub ticks: bool,
    pub tps: f64,
    pub mspt: f64,
    pub worst: f64,
    pub heap: i64,
    pub heap_most: i64,
    pub classes: i32,
    pub threads: i32,
    pub gc_count: i64,
    pub gc_total: f64,
    pub gc_most: f64,
}

/// Everything that is looked at.
pub struct View<'a> {
    pub server: &'a Server,
    pub settings: &'a Settings,
    /// Of the last ten minutes.
    pub samples: &'a [MetricsSample],
    /// Of the last day.
    pub crashes: &'a [ServerAction],
    /// The last crash report of the game.
    pub report: Option<&'a str>,
    /// The last time that it did not start and what was done.
    pub doctor: Option<&'a Incident>,
    /// When the last backup was made.
    pub backup: Option<i64>,
    pub now: i64,
}

struct Found(Vec<PerformanceFinding>);

impl Found {
    fn add(&mut self, id: &str, severity: Severity, source: Source, title: &str, detail: &str, evidence: Vec<String>) {
        self.0.push(PerformanceFinding {
            id: id.into(),
            severity: severity as i32,
            title: title.into(),
            detail: detail.into(),
            source: source as i32,
            evidence,
            // What was dismissed comes back if it gets worse.
            epoch: format!("{}", severity as i32),
            ..Default::default()
        });
    }
}

pub fn look(view: &View) -> Vec<PerformanceFinding> {
    let (server, settings) = (view.server, view.settings);
    let mut found = Found(Vec::new());
    if !doctor(view, &mut found) {
        crashes(view, &mut found);
    }

    let ticking: Vec<&MetricsSample> = view.samples.iter().filter(|one| one.tps > 0.0 && one.players > 0).collect();
    if ticking.len() >= 12 {
        let count = ticking.len() as f64;
        let tps = ticking.iter().map(|one| one.tps).sum::<f64>() / count;
        let mspt = ticking.iter().map(|one| one.mspt).sum::<f64>() / count;
        if tps < 18.0 {
            let severity = if tps < 12.0 { Severity::Critical } else { Severity::Warning };
            let evidence = vec![format!("{tps:.1} ticks per second of 20"), format!("{mspt:.0} ms each tick, of 50")];
            let detail = "The game cannot do in time all that it has to, so everything goes slower for the players. \
                          Lowering the view and simulation distances is what helps most; then, fewer animals and \
                          machines together, or a faster processor.";
            found.add("tps", severity, Source::Telemetry, "The game is slow", detail, evidence);
        }
    }
    if !view.samples.is_empty() {
        let most = view.samples.iter().map(|one| one.gc_pause_max_ms).fold(0.0, f64::max);
        let total: f64 = view.samples.iter().map(|one| one.gc_pause_total_ms).sum();
        let share = total / (view.samples.len() as f64 * crate::metrics::STEP as f64 * 1000.0) * 100.0;
        if most > 1000.0 || share > 5.0 {
            let evidence =
                vec![format!("the longest pause was of {most:.0} ms"), format!("{share:.1} % of the time stopped")];
            let detail = "Java stops the game while it cleans its memory. It happens when it has too little, or far \
                          too much with the usual cleaner. Try more memory, or the options of Aikar or ZGC.";
            found.add("gc", Severity::Warning, Source::Telemetry, "Java stops the game to clean", detail, evidence);
        }
    }
    // Between two cleanings it always grows: what counts is the lowest.
    let heap: Vec<f64> = view.samples.iter().map(|one| one.heap_used_mb).filter(|used| *used > 0.0).collect();
    if heap.len() >= 60 && server.heap_max_mb > 0.0 {
        let lowest = heap.iter().copied().fold(f64::MAX, f64::min);
        let share = lowest / server.heap_max_mb * 100.0;
        if share > 85.0 {
            let severity = if share > 95.0 { Severity::Critical } else { Severity::Warning };
            let evidence = vec![format!("never below {lowest:.0} MB of {:.0} in ten minutes", server.heap_max_mb)];
            let detail = "Almost all the memory of Java is in use all the time. Give more to the server before it \
                          runs out and crashes.";
            found.add("heap", severity, Source::Telemetry, "Java is running out of memory", detail, evidence);
        }
    }
    if server.cpu_throttle_percent > 25.0 {
        let evidence = vec![format!("stopped {:.0} % of the times", server.cpu_throttle_percent)];
        let detail = "The server has a limit of processor and reaches it. Raise the limit, or remove it.";
        found.add("throttle", Severity::Warning, Source::Telemetry, "The limit of processor is low", detail, evidence);
    }
    let free = server.disk_total - server.disk_used;
    if server.disk_total > 0 && free < 5 << 30 {
        let severity = if free < 1 << 30 { Severity::Critical } else { Severity::Warning };
        let evidence = vec![format!("{:.1} GB free", free as f64 / f64::from(1 << 30))];
        let detail = "If the disk fills up, the game cannot save the world and may break it. Delete old backups or \
                      servers that nobody uses.";
        found.add("disk", severity, Source::Telemetry, "The disk is almost full", detail, evidence);
    }

    if !server.modpack_id.is_empty() && server.memory_max < 4096 {
        let evidence = vec![format!("Java can use {} MB", server.memory_max)];
        let detail = "Modpacks usually need from 4 to 8 GB.";
        found.add("pack-memory", Severity::Info, Source::Config, "Little memory for a modpack", detail, evidence);
    }
    let distance = number(settings, "viewDistance");
    if distance > 12 {
        let evidence = vec![format!("{distance} chunks")];
        let detail = "The work grows with the square of the distance. With 10 or less it goes far better, and players \
                      hardly notice.";
        found.add("distance", Severity::Info, Source::Config, "The view distance is long", detail, evidence);
    }
    if !flag(settings, "onlineMode") {
        let detail = "Nobody checks the accounts, so anybody can enter with the name of an operator. Turn on the \
                      online mode, unless another proxy such as Velocity already checks them.";
        found.add("online", Severity::Warning, Source::Config, "Accounts are not checked", detail, Vec::new());
    }
    if !flag(settings, "enableAgent") {
        let detail = "Turn on the agent to know how many ticks per second the game does and how Java is.";
        found.add("agent", Severity::Info, Source::Config, "The game is not measured", detail, Vec::new());
    }
    let created = server.created_at.as_ref().map_or(view.now, |at| at.seconds);
    if view.backup.unwrap_or(created) < view.now - 7 * DAY {
        let evidence = match view.backup {
            Some(at) => vec![format!("the last one is {} days old", (view.now - at) / DAY)],
            None => vec!["there is none".into()],
        };
        let detail = "Create a task that makes one each night: it costs little, and saves the world the day that \
                      something breaks.";
        found.add("backup", Severity::Info, Source::Config, "There are no recent backups", detail, evidence);
    }

    if found.0.is_empty() {
        found.add("ok", Severity::Ok, Source::Telemetry, "Everything is fine", "Nothing to improve.", Vec::new());
    }
    found.0.sort_by_key(|one| -one.severity);
    found.0
}

/// What the Doctor says. Whether it explains the last failure.
fn doctor(view: &View, found: &mut Found) -> bool {
    let Some(own) = view.doctor.filter(|own| own.outcome != Outcome::Undone) else { return false };
    let done: Vec<_> = own.steps.iter().map(|step| step.what.clone()).collect();
    let (severity, title, detail, action) = match own.outcome {
        // It started by itself or because of the owner.
        Outcome::Repaired if done.is_empty() || own.changed < view.now - 7 * DAY => return false,
        Outcome::Repaired => (
            Severity::Info,
            "The Doctor repaired the server",
            "It did not start because of its mods. Check that everything is as you want: it can be undone.".to_owned(),
            done.join("; "),
        ),
        Outcome::GaveUp => (
            Severity::Critical,
            "The server does not start",
            own.advice.join(". "),
            if done.is_empty() { String::new() } else { format!("It was tried and undone: {}", done.join("; ")) },
        ),
        _ => (Severity::Warning, "The Doctor is repairing the server", String::new(), done.join("; ")),
    };
    found.0.push(PerformanceFinding {
        id: "doctor".into(),
        severity: severity as i32,
        title: title.into(),
        detail,
        source: Source::CrashDoctor as i32,
        evidence: own.causes.clone(),
        action,
        action_log_start_ms: own.opened * 1000 - 60_000,
        epoch: own.changed.to_string(),
        can_undo: own.can_undo(),
        ..Default::default()
    });
    let last = view.crashes.last().and_then(|last| last.timestamp.as_ref()).map_or(0, |at| at.seconds);
    last <= own.changed
}

fn crashes(view: &View, found: &mut Found) {
    let Some(last) = view.crashes.last() else { return };
    let mut evidence = vec![format!("{} times in the last day; the last one, {}", view.crashes.len(), last.message)];
    evidence.extend(view.report.map(read_report).unwrap_or_default());
    let at = last.timestamp.as_ref().map_or(0, |at| at.seconds);
    found.0.push(PerformanceFinding {
        id: "crash".into(),
        severity: Severity::Critical as i32,
        title: "The server ended by itself".into(),
        detail: "The last lines of the console and the folder crash-reports usually say why.".into(),
        source: Source::CrashDoctor as i32,
        evidence,
        action: "Cubel starts it again up to three times in ten minutes.".into(),
        action_log_start_ms: at * 1000 - 60_000,
        epoch: at.to_string(),
        ..Default::default()
    });
}

/// What a crash report says in few words.
pub fn read_report(report: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut lines = report.lines().skip_while(|line| !line.starts_with("Description: "));
    if let Some(line) = lines.next() {
        out.push(line.trim_start_matches("Description: ").to_owned());
    }
    out.extend(lines.by_ref().find(|line| !line.trim().is_empty()).map(str::to_owned));
    // The last cause is where it all began.
    let cause = lines.take_while(|line| !line.starts_with("A detailed walkthrough"));
    out.extend(cause.filter(|line| line.starts_with("Caused by: ")).last().map(str::to_owned));
    out.iter_mut().for_each(|line| *line = line.chars().take(300).collect());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(view: &View) -> Vec<String> {
        look(view).into_iter().map(|one| one.id).collect()
    }

    #[test]
    fn advises_only_when_something_happens() {
        let now = 100 * DAY;
        let time = |at| Some(crate::accounts::time(at));
        let server = Server { created_at: time(now), heap_max_mb: 1000.0, ..Default::default() };
        let good = MetricsSample { tps: 20.0, mspt: 10.0, players: 2, heap_used_mb: 500.0, ..Default::default() };
        let samples = vec![good.clone(); 120];
        let settings = Settings::new();
        let view = View {
            server: &server,
            settings: &settings,
            samples: &samples,
            crashes: &[],
            report: None,
            doctor: None,
            backup: None,
            now,
        };
        assert_eq!(ids(&view), ["ok"]);

        let slow = MetricsSample { tps: 10.0, heap_used_mb: 960.0, gc_pause_max_ms: 2000.0, ..good.clone() };
        let samples = vec![slow; 120];
        assert_eq!(ids(&View { samples: &samples, ..view }), ["tps", "heap", "gc"]);
        // Nobody notices it.
        let empty = vec![MetricsSample { tps: 1.0, players: 0, ..good }; 120];
        assert_eq!(ids(&View { samples: &empty, ..view }), ["ok"]);

        let old = Server { created_at: time(0), disk_total: 100 << 30, disk_used: 98 << 30, ..Default::default() };
        let settings = Settings::from([("onlineMode".into(), "false".into())]);
        let crash = ServerAction { timestamp: time(now - 5), message: "code 1".into(), ..Default::default() };
        let report = "---- Minecraft Crash Report ----\nDescription: Ticking entity\n\njava.lang.Boom: a\n\tat x\n\
                      Caused by: java.lang.First: b\n\tat y\n\nA detailed walkthrough of the error\nCaused by: no\n";
        let view = View {
            server: &old,
            settings: &settings,
            samples: &[],
            crashes: std::slice::from_ref(&crash),
            report: Some(report),
            doctor: None,
            backup: None,
            now,
        };
        assert_eq!(ids(&view), ["crash", "disk", "online", "backup"]);
        assert_eq!(
            look(&view)[0].evidence[1..],
            ["Ticking entity", "java.lang.Boom: a", "Caused by: java.lang.First: b"]
        );
    }
}
