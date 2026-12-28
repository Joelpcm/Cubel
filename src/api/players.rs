//! The players of the servers.

use crate::{
    accounts::{Accounts, time},
    connect::{Context, Result, Service},
    faces::Faces,
    players::{self, OLD_QUESTION, QUESTIONS},
    proto::*,
    rpc::player_service as call,
    servers::{Record, Servers},
    settings::text,
};
use axum::Router;
use parking_lot::Mutex;
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};

/// Many pages may be looking at the same.
const FRESH: Duration = Duration::from_secs(4);

type Entry = Arc<tokio::sync::Mutex<Option<(Instant, Vec<Player>)>>>;

struct Api {
    servers: Arc<Servers>,
    faces: Arc<Faces>,
    entries: Mutex<HashMap<String, Entry>>,
}

pub fn router(accounts: &Arc<Accounts>, servers: &Arc<Servers>, faces: Arc<Faces>) -> Router {
    Service::new(accounts, Api { servers: servers.clone(), faces, entries: Mutex::default() })
        .method(call::ListPlayers, Api::list)
        .method(call::RunPlayerAction, Api::act)
        .router()
}

/// What the system knows of the connections to a port.
async fn pings(port: i32) -> HashMap<SocketAddr, f64> {
    let filter = format!("( sport = :{port} )");
    let asked =
        tokio::process::Command::new("ss").args(["-Htin", "state", "established", &filter]).kill_on_drop(true).output();
    match tokio::time::timeout(Duration::from_secs(2), asked).await {
        Ok(Ok(said)) => players::read_pings(&String::from_utf8_lossy(&said.stdout)),
        _ => HashMap::new(),
    }
}

impl Api {
    /// Ask a running server who is inside and how they are.
    async fn inside(&self, record: &Record) -> Vec<Player> {
        let id = &record.config.id;
        let entry = self.entries.lock().entry(id.clone()).or_default().clone();
        let mut entry = entry.lock().await;
        if let Some((at, players)) = entry.as_ref()
            && at.elapsed() < FRESH
        {
            return players.clone();
        }
        let players = self.ask(record).await.unwrap_or_else(|error| {
            tracing::debug!("players of {id}: {error:#}");
            Vec::new()
        });
        *entry = Some((Instant::now(), players.clone()));
        players
    }

    async fn ask(&self, record: &Record) -> anyhow::Result<Vec<Player>> {
        let (id, prefix) = (&record.config.id, players::prefix(record.config.mod_loader()));
        let ask = async |questions: &[&str]| {
            let whole: Vec<String> = questions.iter().map(|question| format!("{prefix}{question}")).collect();
            self.servers.ask(id, &whole.iter().map(String::as_str).collect::<Vec<_>>()).await
        };
        let answers = ask(&["list uuids"]).await?;
        let found = players::read_list(answers.first().map_or("", String::as_str));
        if found.is_empty() {
            return Ok(Vec::new());
        }
        let names: Vec<String> = found.iter().map(|(name, _)| name.clone()).collect();
        let mut answers = ask(&QUESTIONS).await.unwrap_or_default();
        if let Some(last) = answers.last_mut()
            && !last.contains(" for entity ")
        {
            *last = ask(&[OLD_QUESTION]).await?.pop().unwrap_or_default();
        }
        let mut stats = players::read_stats(&names, &answers);
        let known = self.servers.inside(id);
        let routing = self.servers.routing();
        let port = match routing.listener(&record.config.proxy_listener_id) {
            Some(listener) if routing.serves(&record.config) => listener.port,
            _ => record.config.port,
        };
        let pings = pings(port).await;
        let player = |(name, uuid): (String, String)| {
            let (since, address) = known.get(&name).copied().unwrap_or_default();
            Player {
                online: true,
                bedrock: players::is_bedrock(&uuid),
                stats: stats.remove(&name),
                ping_ms: address.and_then(|address| pings.get(&address).copied()),
                connected_since: (since > 0).then(|| time(since / 1000)),
                name,
                uuid,
                ..Default::default()
            }
        };
        Ok(found.into_iter().map(player).collect())
    }

    async fn list(self: Arc<Self>, _: Context, request: ListPlayersRequest) -> Result<ListPlayersResponse> {
        let record = self.servers.find(&request.server_id)?;
        let status = self.servers.status(&request.server_id);
        let running = matches!(status, ServerStatus::Running | ServerStatus::Unhealthy);
        let inside = if running { self.inside(&record).await } else { Vec::new() };
        let files = self.servers.files(&request.server_id)?;
        let level = text(&record.settings, "level").to_owned();
        let known = tokio::task::spawn_blocking(move || players::known(&files, &level, inside));
        let mut players = known.await.map_err(crate::connect::Error::internal)?;
        // Those seen first are those who matter: the rest wait to appear.
        for player in players.iter_mut().take(200) {
            player.face = self.faces.get(&player.name, &player.uuid);
        }
        Ok(ListPlayersResponse { players, running })
    }

    async fn act(self: Arc<Self>, cx: Context, request: RunPlayerActionRequest) -> Result<RunPlayerActionResponse> {
        let record = self.servers.find(&request.server_id)?;
        let loader = record.config.mod_loader();
        let command = players::command(loader, request.action(), &request.name, &request.uuid, &request.value)?;
        let answer = match self.servers.ask(&request.server_id, &[&command]).await {
            Ok(mut answers) => answers.pop().unwrap_or_default().trim().to_owned(),
            // Without an answer, but it is done.
            Err(_) => {
                self.servers.command(&request.server_id, &command).await?;
                String::new()
            }
        };
        let who = &cx.caller()?.user.username;
        self.servers.act(&request.server_id, who, ServerActionKind::CommandRun, command);
        self.entries.lock().remove(&request.server_id);
        Ok(RunPlayerActionResponse { success: !players::failed(&answer), output: answer })
    }
}
