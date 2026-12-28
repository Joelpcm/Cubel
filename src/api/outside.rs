//! What other programs and people without an account ask for: metrics for
//! Prometheus, and how the servers with a public page are.

use crate::{
    accounts::{Accounts, Caller},
    connect::{Error, bearer},
    proto::{Server, ServerStatus as Status},
    rpc::{ActionType, ResourceType},
    servers::Servers,
};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::json;
use std::{
    fmt::Write,
    sync::{Arc, atomic::Ordering::Relaxed},
};

#[derive(Clone)]
struct Shared {
    accounts: Arc<Accounts>,
    servers: Arc<Servers>,
}

pub fn router(accounts: &Arc<Accounts>, servers: &Arc<Servers>) -> Router {
    let shared = Shared { accounts: accounts.clone(), servers: servers.clone() };
    let openapi = || async { ([(header::CONTENT_TYPE, "application/json")], crate::OPENAPI) };
    Router::new()
        .route("/metrics", get(metrics))
        .route("/api/v1/status/{id}", get(status))
        .route("/api/v1/openapi.json", get(openapi))
        .with_state(shared)
}

fn text(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")
}

type Measure = (&'static str, &'static str, &'static str, fn(&Server) -> Option<f64>);

/// Whether the agent can tell the ticks: Folia has no single ones.
fn ticks(server: &Server, value: f64) -> Option<f64> {
    (server.tps > 0.0).then_some(value)
}

fn agent(server: &Server, value: f64) -> Option<f64> {
    server.agent_connected.then_some(value)
}

const MEASURES: &[Measure] = &[
    ("up", "gauge", "Whether the server can be played", |own| Some(f64::from(own.status() == Status::Running))),
    ("players", "gauge", "Players inside", |own| Some(own.players_online.into())),
    ("players_max", "gauge", "Players that fit", |own| Some(own.max_players.into())),
    ("tps", "gauge", "Ticks per second, of 20", |own| ticks(own, own.tps)),
    ("tick_milliseconds", "gauge", "Time that each tick takes, of 50", |own| ticks(own, own.mspt)),
    ("cpu_percent", "gauge", "Processor in use; 100 is a whole core", |own| Some(own.cpu_percent)),
    ("memory_bytes", "gauge", "Memory in use", |own| Some((own.memory_usage << 20) as f64)),
    ("heap_bytes", "gauge", "Memory in use inside of Java", |own| agent(own, own.heap_used_mb * 1048576.0)),
    ("heap_max_bytes", "gauge", "Memory that Java may use", |own| agent(own, own.heap_max_mb * 1048576.0)),
    ("disk_bytes", "gauge", "Size of the folder of the server", |own| Some(own.disk_usage as f64)),
    ("world_bytes", "gauge", "Size of the world", |own| Some(own.world_size as f64)),
];

async fn metrics(State(shared): State<Shared>, headers: HeaderMap) -> Result<Response, Error> {
    let caller: Caller = shared.accounts.caller(bearer(&headers).as_deref())?;
    let all = shared.servers.list()?;
    let sees = |id: &str| caller.access.allows(ResourceType::Servers, ActionType::Read, id);
    let all: Vec<Server> =
        all.iter().filter(|one| sees(&one.config.id)).map(|record| shared.servers.show(record)).collect();
    let mut out = String::new();
    let mut write = |name: &str, kind: &str, help: &str, value: &dyn Fn(&Server) -> Option<f64>| {
        let _ = writeln!(out, "# HELP cubel_server_{name} {help}.\n# TYPE cubel_server_{name} {kind}");
        for server in &all {
            if let Some(value) = value(server) {
                let _ = writeln!(
                    out,
                    "cubel_server_{name}{{id=\"{}\",name=\"{}\"}} {value}",
                    text(&server.id),
                    text(&server.name)
                );
            }
        }
    };
    for (name, kind, help, value) in MEASURES {
        write(name, kind, help, value);
    }
    let count = |server: &Server| shared.servers.live(&server.id).count.clone();
    write("proxy_connections", "gauge", "Players that go through the proxy", &|own| {
        Some(count(own).active.load(Relaxed) as f64)
    });
    write("proxy_received_bytes_total", "counter", "What players sent through the proxy", &|own| {
        Some(count(own).to_server.load(Relaxed) as f64)
    });
    write("proxy_sent_bytes_total", "counter", "What was sent to players through the proxy", &|own| {
        Some(count(own).to_client.load(Relaxed) as f64)
    });
    Ok(([(header::CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8")], out).into_response())
}

/// The same for those that do not exist and those without a public page.
async fn status(State(shared): State<Shared>, Path(id): Path<String>) -> Response {
    let record = shared.servers.find(&id).ok().filter(|record| record.config.public_status);
    let Some(record) = record else { return StatusCode::NOT_FOUND.into_response() };
    let server = shared.servers.show(&record);
    let state = match server.status() {
        Status::Running => "online",
        // Joining wakes it.
        Status::Paused => "asleep",
        Status::Starting | Status::Provisioning => "starting",
        _ => "offline",
    };
    let (host, port) = match server.proxy_hostnames.first() {
        Some(host) if server.proxy_port > 0 => (host.as_str(), server.proxy_port),
        _ => ("", server.port),
    };
    let body = json!({
        "name": server.name,
        "description": server.description,
        "state": state,
        "players": { "online": server.players_online, "max": server.max_players, "some": server.player_sample },
        "motd": server.motd,
        "version": server.mc_version,
        "icon": server.favicon,
        "host": host,
        "port": port,
    });
    ([(header::CACHE_CONTROL, "max-age=10")], Json(body)).into_response()
}
