//! The bot, with a Discord that obeys the tests.

mod common;

use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, State, WebSocketUpgrade, ws::Message},
    http::{HeaderMap, Method},
    response::{IntoResponse, Response},
    routing::{any, get},
};
use common::{Panel, create, wait};
use cubel::config;
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::broadcast;

struct Fake {
    url: String,
    asked: Mutex<Vec<(String, Value)>>,
    heard: Mutex<Vec<Value>>,
    say: broadcast::Sender<Value>,
}

impl Fake {
    async fn asked(&self, what: impl Fn(&str, &Value) -> bool) -> Value {
        for _ in 0..300 {
            if let Some(found) = self.asked.lock().unwrap().iter().find(|one| what(&one.0, &one.1)) {
                return found.1.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("nobody asked it: {:#?}", self.asked.lock().unwrap());
    }
}

async fn rest(
    State(own): State<Arc<Fake>>,
    method: Method,
    Path(path): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if headers.get("authorization").is_none_or(|own| own != "Bot good") {
        return (axum::http::StatusCode::UNAUTHORIZED, "{}").into_response();
    }
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    own.asked.lock().unwrap().push((format!("{method} /{path}"), body.clone()));
    let answer = match (method.as_str(), path.as_str()) {
        (_, "applications/@me") => json!({ "id": "77" }),
        (_, "users/@me") => json!({ "username": "Cubelin" }),
        (_, "users/@me/guilds") => json!([{ "id": "5", "name": "Friends" }]),
        ("GET", "guilds/5/channels") => json!([{ "id": "50", "name": "general", "type": 0 }]),
        ("POST", "guilds/5/channels") if body["type"] == 4 => json!({ "id": "60" }),
        ("POST", "guilds/5/channels") => json!({ "id": "61" }),
        (_, "gateway") => json!({ "url": own.url.replace("http", "ws") }),
        _ => json!({ "id": "90" }),
    };
    Json(answer).into_response()
}

async fn talk(State(own): State<Arc<Fake>>, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(async move |mut socket| {
        let mut say = own.say.subscribe();
        let hello = json!({ "op": 10, "d": { "heartbeat_interval": 1000 } });
        socket.send(Message::text(hello.to_string())).await.unwrap();
        loop {
            tokio::select! {
                said = socket.recv() => {
                    let Some(Ok(Message::Text(said))) = said else { return };
                    let said: Value = serde_json::from_str(&said).unwrap();
                    let answer = match said["op"].as_i64() {
                        Some(1) => json!({ "op": 11 }),
                        Some(2) => json!({ "op": 0, "s": 1, "t": "READY", "d": { "session_id": "a",
                            "resume_gateway_url": own.url.replace("http", "ws") } }),
                        Some(6) => json!({ "op": 0, "s": 9, "t": "RESUMED", "d": {} }),
                        _ => Value::Null,
                    };
                    own.heard.lock().unwrap().push(said);
                    if !answer.is_null() {
                        socket.send(Message::text(answer.to_string())).await.unwrap();
                    }
                }
                Ok(what) = say.recv() => socket.send(Message::text(what.to_string())).await.unwrap(),
            }
        }
    })
}

async fn fake() -> Arc<Fake> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let own = Arc::new(Fake { url, asked: Mutex::default(), heard: Mutex::default(), say: broadcast::Sender::new(16) });
    let web = Router::new().route("/", get(talk)).route("/discord/{*path}", any(rest)).with_state(own.clone());
    tokio::spawn(async move { axum::serve(listener, web).await.unwrap() });
    own
}

#[tokio::test]
async fn the_bot_joins_discord_with_the_servers() {
    let discord = fake().await;
    let panel = Panel::build(config::Accounts::default(), None, &common::mojang().await, &discord.url).await;
    let admin = panel.admin().await;
    let server = create(&panel, &admin, json!({})).await;
    let name = format!("cubel-{server}");

    assert_eq!(panel.no(&admin, "DiscordService/ListDiscordPlaces", json!({ "token": "bad" })).await, "unavailable");
    let places = panel.ok(&admin, "DiscordService/ListDiscordPlaces", json!({ "token": "good", "guildId": "5" })).await;
    assert_eq!((&places["guilds"][0]["name"], &places["channels"][0]["id"]), (&json!("Friends"), &json!("50")));
    assert!(places["inviteUrl"].as_str().unwrap().contains("client_id=77"));

    let mut settings = panel.ok(&admin, "DiscordService/GetDiscord", json!({})).await["settings"].clone();
    settings["enabled"] = json!(true);
    let ask = |settings: &Value| json!({ "settings": settings });
    assert_eq!(panel.no(&admin, "DiscordService/UpdateDiscord", ask(&settings)).await, "invalid_argument");
    settings["token"] = json!("good");
    settings["guildId"] = json!("5");
    settings["control"] = json!(true);
    // Who cannot command the servers cannot do it with a bot.
    let role = json!({ "name": "looks", "permissions": [{ "resource": "RESOURCE_TYPE_SETTINGS",
        "action": "ACTION_TYPE_UNSPECIFIED", "objectId": "" }] });
    panel.ok(&admin, "RoleService/CreateRole", role).await;
    let (ana, _) = panel.user(&admin, "ana", &["looks"]).await;
    assert_eq!(panel.no(&ana, "DiscordService/UpdateDiscord", ask(&settings)).await, "permission_denied");
    let kept = panel.ok(&admin, "DiscordService/UpdateDiscord", ask(&settings)).await;
    assert_ne!(kept["settings"]["token"], "good");

    let commands = discord.asked(|path, _| path == "PUT /applications/77/guilds/5/commands").await;
    let stop = commands.as_array().unwrap().iter().find(|one| one["name"] == "stop").unwrap().clone();
    assert_eq!(stop["default_member_permissions"], "0", "only for administrators");
    discord.asked(|path, body| path == "POST /guilds/5/channels" && body["parent_id"] == "60").await;
    for _ in 0..200 {
        if panel.ok(&admin, "DiscordService/GetDiscord", json!({})).await["state"] == "DISCORD_STATE_CONNECTED" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let now = panel.ok(&admin, "DiscordService/GetDiscord", json!({})).await;
    assert_eq!(
        (&now["state"], &now["settings"]["channels"][0]["channelId"]),
        (&json!("DISCORD_STATE_CONNECTED"), &json!("61"))
    );

    // A command, and the same from another Discord.
    let order = |guild: &str, id: &str| {
        json!({ "op": 0, "s": 5, "t": "INTERACTION_CREATE", "d": { "id": id, "token": "t", "type": 2, "guild_id": guild,
            "member": { "user": { "username": "joel" } },
            "data": { "name": "start", "options": [{ "name": "server", "value": server }] } } })
    };
    discord.say.send(order("6", "1")).unwrap();
    discord.say.send(order("5", "2")).unwrap();
    let answer = discord.asked(|path, _| path == "POST /interactions/2/t/callback").await;
    assert_eq!(answer["data"]["content"], "Survival is starting.");
    assert!(!discord.asked.lock().unwrap().iter().any(|one| one.0.contains("/interactions/1/")));
    wait(&panel, &admin, &server, "STARTING").await;

    // From the game to Discord, where nothing that a player writes is a link.
    panel.engine.says(&name, "[10:00:00] [Server thread/INFO]: Done (5.1s)! For help, type \"help\"");
    discord.asked(|_, body| body["content"].as_str().is_some_and(|text| text.contains("ready"))).await;
    panel.engine.says(&name, "[10:00:00] [Server thread/INFO]: <ana> [free](http://bad.example) @everyone");
    let said = discord.asked(|_, body| body["content"].as_str().is_some_and(|text| text.contains("bad"))).await;
    assert_eq!(said["content"], r"**ana**: \[free\]\(http://bad.example\) \@everyone");
    assert_eq!(said["allowed_mentions"]["parse"], json!([]));

    // It goes on after a cut.
    discord.say.send(json!({ "op": 7 })).unwrap();
    for _ in 0..200 {
        if discord.heard.lock().unwrap().iter().any(|one| one["op"] == 6 && one["d"]["seq"] == 5) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(discord.heard.lock().unwrap().iter().any(|one| one["op"] == 6 && one["d"]["session_id"] == "a"));

    panel.engine.ends(&name, 3);
    discord.asked(|_, body| body["content"].as_str().is_some_and(|text| text.contains("failed: it ended"))).await;

    settings["token"] = json!("other");
    panel.ok(&admin, "DiscordService/UpdateDiscord", ask(&settings)).await;
    for _ in 0..200 {
        let now = panel.ok(&admin, "DiscordService/GetDiscord", json!({})).await;
        if now["state"] == "DISCORD_STATE_FAILED" {
            assert!(now["problem"].as_str().unwrap().contains("token"));
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("it does not say that the token is wrong");
}
