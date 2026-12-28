//! The console of the servers, live. The messages are those of
//! `websocket.proto`, always in binary.

use crate::{
    accounts::{Accounts, Caller},
    proto::{web_socket_client_message::Payload as Ask, web_socket_server_message::Payload as Say, *},
    rpc::{ActionType, ResourceType},
    servers::Servers,
};
use axum::{
    Router,
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::get,
};
use prost::Message as _;
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::{
    sync::{broadcast::error::RecvError, mpsc},
    task::AbortHandle,
    time::{Instant, interval, timeout, timeout_at},
};

const MOST: usize = 64 << 10;
/// To say who they are.
const HURRY: Duration = Duration::from_secs(10);
const CHECK: Duration = Duration::from_secs(30);
const METRICS: Duration = Duration::from_secs(5);
/// The web writes every 30 seconds.
const SILENCE: Duration = Duration::from_secs(90);

#[derive(Clone)]
struct Shared {
    accounts: Arc<Accounts>,
    servers: Arc<Servers>,
}

pub fn router(accounts: &Arc<Accounts>, servers: &Arc<Servers>) -> Router {
    let shared = Shared { accounts: accounts.clone(), servers: servers.clone() };
    Router::new().route("/ws", get(open)).with_state(shared)
}

/// Browsers let any page open a socket to any place, but they say which page.
fn same_site(headers: &HeaderMap) -> bool {
    let text = |name| headers.get(name).and_then(|value| value.to_str().ok());
    match text(header::ORIGIN) {
        None => true,
        Some(origin) => {
            let origin = origin.parse::<Uri>().ok();
            origin.as_ref().and_then(|origin| origin.authority()).map(|own| own.as_str()) == text(header::HOST)
        }
    }
}

async fn open(State(shared): State<Shared>, headers: HeaderMap, upgrade: WebSocketUpgrade) -> Response {
    if !same_site(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    upgrade.max_message_size(MOST).on_upgrade(async move |socket| {
        // Only says that the other side left.
        let _ = talk(shared, socket).await;
    })
}

fn message(payload: Say) -> Message {
    use WsMessageType::*;
    let kind = match &payload {
        Say::AuthOk(_) => AuthOk,
        Say::AuthFail(_) => AuthFail,
        Say::Subscribed(_) => Subscribed,
        Say::Unsubscribed(_) => Unsubscribed,
        Say::Logs(_) => Logs,
        Say::Log(_) => Log,
        Say::CommandResult(_) => CommandResult,
        Say::Error(_) => Error,
        Say::Metrics(_) => Metrics,
        Say::CommandCompletionsResult(_) => CommandCompletionsResult,
    };
    let message = WebSocketServerMessage { r#type: kind as i32, payload: Some(payload) };
    Message::Binary(message.encode_to_vec().into())
}

fn failure(error: impl Into<String>) -> Message {
    message(Say::Error(ErrorMessage { error: error.into() }))
}

/// What it is told of each server, and whether it is its metrics.
#[derive(Default)]
struct Following(HashMap<(String, bool), AbortHandle>);

impl Following {
    fn drop_one(&mut self, key: &(String, bool)) {
        if let Some(task) = self.0.remove(key) {
            task.abort();
        }
    }
}

impl Drop for Following {
    fn drop(&mut self) {
        self.0.values().for_each(AbortHandle::abort);
    }
}

async fn talk(shared: Shared, mut socket: WebSocket) -> Result<(), axum::Error> {
    let hurry = Instant::now() + HURRY;
    let token = loop {
        let Ok(Some(Ok(raw))) = timeout_at(hurry, socket.recv()).await else { return Ok(()) };
        match read(&raw).and_then(|asked| asked.payload) {
            Some(Ask::Auth(auth)) => break Some(auth.token).filter(|token| !token.is_empty()),
            _ if matches!(raw, Message::Ping(_) | Message::Pong(_)) => {}
            _ => return Ok(()),
        }
    };
    let caller = || shared.accounts.caller(token.as_deref());
    match caller() {
        Ok(Caller { user, .. }) => {
            socket.send(message(Say::AuthOk(AuthOkMessage { user_id: user.id, username: user.username }))).await?;
        }
        Err(error) => {
            return socket.send(message(Say::AuthFail(AuthFailMessage { error: error.message }))).await;
        }
    }

    // Who reads slowly makes its own tasks wait, and nobody else.
    let (out, mut waiting) = mpsc::channel::<Message>(64);
    let mut following = Following::default();
    let mut check = interval(CHECK);
    loop {
        tokio::select! {
            Some(next) = waiting.recv() => {
                match timeout(HURRY, socket.send(next)).await {
                    Ok(sent) => sent?,
                    Err(_) => return Ok(()),
                }
            }
            raw = timeout(SILENCE, socket.recv()) => {
                let Ok(Some(raw)) = raw else { return Ok(()) };
                let raw = raw?;
                let Some(asked) = read(&raw) else { continue };
                // The session may have ended, or lost a permission.
                let Ok(caller) = caller() else { return expired(&mut socket).await };
                if let Some(answer) = shared.answer(&caller, asked, &out, &mut following).await {
                    socket.send(answer).await?;
                }
            }
            _ = check.tick() => {
                let Ok(caller) = caller() else { return expired(&mut socket).await };
                let lost: Vec<_> = following.0.keys().filter(|(id, _)| !may(&caller, ActionType::Read, id)).cloned().collect();
                lost.iter().for_each(|key| following.drop_one(key));
            }
        }
    }
}

async fn expired(socket: &mut WebSocket) -> Result<(), axum::Error> {
    socket.send(message(Say::AuthFail(AuthFailMessage { error: "the session ended".into() }))).await
}

fn read(raw: &Message) -> Option<WebSocketClientMessage> {
    match raw {
        Message::Binary(raw) => WebSocketClientMessage::decode(raw.as_ref()).ok(),
        _ => None,
    }
}

fn may(caller: &Caller, action: ActionType, server: &str) -> bool {
    caller.access.allows(ResourceType::Servers, action, server)
}

impl Shared {
    async fn answer(
        &self,
        caller: &Caller,
        asked: WebSocketClientMessage,
        out: &mpsc::Sender<Message>,
        following: &mut Following,
    ) -> Option<Message> {
        if asked.r#type == WsMessageType::Ping as i32 {
            let pong = WebSocketServerMessage { r#type: WsMessageType::Pong as i32, payload: None };
            return Some(Message::Binary(pong.encode_to_vec().into()));
        }
        match asked.payload? {
            Ask::Subscribe(SubscribeMessage { server_id, tail, metrics }) => {
                if !may(caller, ActionType::Read, &server_id) || self.servers.find(&server_id).is_err() {
                    return Some(failure("there is no such server for you"));
                }
                let key = (server_id.clone(), metrics);
                following.drop_one(&key);
                let task = if metrics {
                    tokio::spawn(send_metrics(self.servers.clone(), server_id.clone(), out.clone()))
                } else {
                    tokio::spawn(send_console(
                        self.servers.clone(),
                        server_id.clone(),
                        tail.max(0) as usize,
                        out.clone(),
                    ))
                };
                following.0.insert(key, task.abort_handle());
                Some(message(Say::Subscribed(SubscribedMessage { server_id })))
            }
            Ask::Unsubscribe(UnsubscribeMessage { server_id, metrics }) => {
                following.drop_one(&(server_id.clone(), metrics));
                Some(message(Say::Unsubscribed(UnsubscribedMessage { server_id })))
            }
            Ask::Command(CommandMessage { server_id, command, .. }) => {
                let done = if may(caller, ActionType::Command, &server_id) {
                    self.servers.command(&server_id, &command).await.map_err(|error| error.message)
                } else {
                    Err("you do not have permission to do that".into())
                };
                let (success, error) = (done.is_ok(), done.err().unwrap_or_default());
                let result = CommandResultMessage { server_id, success, error, output: String::new() };
                Some(message(Say::CommandResult(result)))
            }
            // The agent of a later phase knows them.
            Ask::CommandCompletions(CommandCompletionsMessage { server_id, command }) => {
                let result = CommandCompletionsResultMessage { server_id, command, tokens: Vec::new() };
                Some(message(Say::CommandCompletionsResult(result)))
            }
            Ask::Auth(_) => None,
        }
    }
}

async fn send_console(servers: Arc<Servers>, server_id: String, tail: usize, out: mpsc::Sender<Message>) {
    loop {
        let (logs, mut news) = servers.console(&server_id, tail);
        if out.send(message(Say::Logs(LogsMessage { server_id: server_id.clone(), logs }))).await.is_err() {
            return;
        }
        loop {
            match news.recv().await {
                Ok(log) => {
                    let log = LogMessage { server_id: server_id.clone(), log: Some(log) };
                    if out.send(message(Say::Log(log))).await.is_err() {
                        return;
                    }
                }
                // Too slow: begin again from the last lines.
                Err(RecvError::Lagged(_)) => break,
                Err(RecvError::Closed) => return,
            }
        }
    }
}

async fn send_metrics(servers: Arc<Servers>, server_id: String, out: mpsc::Sender<Message>) {
    let mut tick = interval(METRICS);
    loop {
        tick.tick().await;
        let Ok(record) = servers.find(&server_id) else { return };
        let server = servers.show(&record);
        let sample = MetricsSample {
            timestamp: Some(crate::accounts::time(crate::db::now())),
            players: server.players_online,
            cpu_percent: server.cpu_percent,
            memory_mb: server.memory_usage as f64 / f64::from(1 << 20),
            disk_bytes: server.disk_usage,
            server_id: server_id.clone(),
            ..Default::default()
        };
        let metrics = MetricsMessage { server_id: server_id.clone(), sample: Some(sample) };
        if out.send(message(Say::Metrics(metrics))).await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_pages_cannot_open_it() {
        let headers = |origin: &str| {
            let mut headers = HeaderMap::from_iter([(header::HOST, "panel.lan:8080".parse().unwrap())]);
            if !origin.is_empty() {
                headers.insert(header::ORIGIN, origin.parse().unwrap());
            }
            headers
        };
        assert!(same_site(&headers("")) && same_site(&headers("http://panel.lan:8080")));
        for other in ["http://panel.lan", "https://evil.example", "http://panel.lan:8080.evil.example", "null"] {
            assert!(!same_site(&headers(other)), "{other}");
        }
    }
}
