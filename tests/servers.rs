//! The life of a server, with an engine that runs nothing.

mod common;

use axum::{Json, Router, routing::get};
use common::Panel;
use cubel::proto::{
    AuthMessage, CommandMessage, SubscribeMessage, WebSocketClientMessage, WebSocketServerMessage, WsMessageType,
    web_socket_client_message::Payload as Ask, web_socket_server_message::Payload as Say,
};
use futures_util::{SinkExt, StreamExt};
use prost::Message as _;
use serde_json::{Value, json};
use std::time::Duration;
use tokio_tungstenite::tungstenite::{self, client::IntoClientRequest};

/// A Mojang with one version, whose server is the word `game`.
async fn mojang() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let version = |id: &str| json!({ "id": id, "type": "release", "releaseTime": "", "url": format!("{url}/{id}") });
    let manifest = json!({ "latest": { "release": "1.21.4" }, "versions": [version("1.21.4"), version("1.0")] });
    let sha1 = "cda051c901386f0e24914b0eeb92ef4e380c159d";
    let detail = |sha1: &str| {
        json!({ "javaVersion": { "majorVersion": 16 },
            "downloads": { "server": { "url": format!("{url}/jar"), "sha1": sha1 } } })
    };
    let (good, bad) = (detail(sha1), detail("00"));
    let router = Router::new()
        .route("/", get(|| async { Json(manifest) }))
        .route("/1.21.4", get(|| async { Json(good) }))
        .route("/1.0", get(|| async { Json(bad) }))
        .route("/jar", get(|| async { "game" }));
    listener.set_nonblocking(true).unwrap();
    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    url
}

async fn panel() -> (Panel, String) {
    let panel = Panel::with(Default::default(), &mojang().await).await;
    let admin = panel.admin().await;
    (panel, admin)
}

async fn create(panel: &Panel, token: &str, more: Value) -> String {
    let mut body = json!({ "name": "Survival", "mcVersion": "1.21.4", "acceptEula": true });
    body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    let answer = panel.ok(token, "ServerService/CreateServer", body).await;
    answer["server"]["id"].as_str().unwrap().to_owned()
}

async fn wait(panel: &Panel, token: &str, id: &str, status: &str) -> Value {
    let status = format!("SERVER_STATUS_{status}");
    for _ in 0..200 {
        let server = panel.ok(token, "ServerService/GetServer", json!({ "id": id })).await["server"].clone();
        if server["status"] == status {
            return server;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let logs = panel.ok(token, "ServerService/GetServerLogs", json!({ "id": id })).await;
    panic!("it never was {status}: {logs:#}");
}

#[tokio::test]
async fn a_server_is_installed_started_commanded_and_stopped() {
    let (panel, admin) = panel().await;
    let id = create(&panel, &admin, json!({ "memory": 2048, "maxPlayers": 5 })).await;
    let name = format!("cubel-{id}");
    let body = json!({ "id": id });
    panel.ok(&admin, "ServerService/StartServer", body.clone()).await;
    assert_eq!(panel.no(&admin, "ServerService/StartServer", body.clone()).await, "failed_precondition");
    let server = wait(&panel, &admin, &id, "STARTING").await;
    assert_eq!(server["javaVersion"], 17, "the one after the 16 that Mojang asks for");

    let home = panel.servers.home(&id);
    assert_eq!(std::fs::read_to_string(home.join("server.jar")).unwrap(), "game");
    assert_eq!(std::fs::read_to_string(home.join("eula.txt")).unwrap(), "eula=true\n");
    assert!(std::fs::read_to_string(home.join("server.properties")).unwrap().contains("max-players=5\n"));
    let spec = panel.engine.spec(&name);
    assert!(spec.command.starts_with(&["java".into(), "-Xms1024M".into(), "-Xmx1536M".into()]));
    assert!(spec.command.ends_with(&["-jar".into(), "server.jar".into(), "nogui".into()]));
    assert_eq!((spec.memory_mb, spec.home), (2048, home.clone()));

    panel.engine.says(&name, "[10:00:00] [Server thread/INFO]: Done (5.1s)! For help, type \"help\"");
    wait(&panel, &admin, &id, "RUNNING").await;
    let command = |line: &str| json!({ "id": id, "command": line });
    let done = panel.ok(&admin, "ServerService/SendCommand", command("/say hi")).await;
    assert_eq!(done["success"], true);
    let done = panel.ok(&admin, "ServerService/SendCommand", command("say hi\nstop")).await;
    assert_ne!(done["success"], true, "one command is not two");

    // Changing something says that it needs a restart, and does not throw anybody out.
    let updates = json!({ "serverId": id, "updates": { "viewDistance": "6" } });
    panel.ok(&admin, "PropertiesService/UpdateServerProperties", updates).await;
    assert_eq!(wait(&panel, &admin, &id, "RUNNING").await["restartNeeded"], true);
    panel.ok(&admin, "ServerService/RestartServer", body.clone()).await;
    let server = wait(&panel, &admin, &id, "STARTING").await;
    assert_ne!(server["restartNeeded"], true);
    assert!(std::fs::read_to_string(home.join("server.properties")).unwrap().contains("view-distance=6\n"));

    assert_eq!(panel.no(&admin, "ServerService/DeleteServer", body.clone()).await, "failed_precondition");
    panel.ok(&admin, "ServerService/StopServer", body.clone()).await;
    wait(&panel, &admin, &id, "STOPPED").await;
    let logs = panel.ok(&admin, "ServerService/GetServerLogs", body.clone()).await.to_string();
    assert!(logs.contains("> say hi") && logs.contains("> stop") && logs.contains("the server stopped"));
    panel.ok(&admin, "ServerService/DeleteServer", body.clone()).await;
    assert!(!home.exists());
    assert_eq!(panel.no(&admin, "ServerService/GetServer", body).await, "not_found");
}

#[tokio::test]
async fn nothing_starts_without_the_licence_or_with_another_file() {
    let (panel, admin) = panel().await;
    let id = create(&panel, &admin, json!({ "acceptEula": false })).await;
    assert_eq!(panel.no(&admin, "ServerService/StartServer", json!({ "id": id })).await, "failed_precondition");
    let id = create(&panel, &admin, json!({ "mcVersion": "1.0", "startImmediately": true })).await;
    wait(&panel, &admin, &id, "ERROR").await;
    assert_eq!(std::fs::read_dir(panel.servers.home(&id)).unwrap().count(), 0, "nothing is left halfway");
    for wrong in [
        json!({ "name": "", "mcVersion": "1.21.4" }),
        json!({ "name": "a", "mcVersion": "9.9" }),
        json!({ "name": "a", "mcVersion": "1.21.4", "modLoader": "MOD_LOADER_MAGMA" }),
        json!({ "name": "a", "mcVersion": "1.21.4", "dockerImage": "docker.io/evil/image" }),
    ] {
        assert_eq!(panel.no(&admin, "ServerService/CreateServer", wrong).await, "invalid_argument");
    }
    let folders = std::fs::read_dir(panel.folder.path().join("servers")).unwrap().count();
    assert_eq!(folders, 2, "those refused leave no folder");
}

#[tokio::test]
async fn a_server_that_fails_is_started_again_but_not_for_ever() {
    let (panel, admin) = panel().await;
    let id = create(&panel, &admin, json!({ "startImmediately": true })).await;
    for _ in 0..4 {
        wait(&panel, &admin, &id, "STARTING").await;
        panel.engine.ends(&format!("cubel-{id}"), 1);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    wait(&panel, &admin, &id, "ERROR").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    wait(&panel, &admin, &id, "ERROR").await;
}

#[tokio::test]
async fn each_one_only_reaches_their_servers() {
    let (panel, admin) = panel().await;
    let mine = create(&panel, &admin, json!({})).await;
    let other = create(&panel, &admin, json!({ "name": "Other" })).await;
    let read = |resource: &str, action: &str| json!({ "resource": resource, "action": action, "objectId": mine });
    let role = json!({ "name": "friends", "permissions": [
        read("RESOURCE_TYPE_SERVERS", "ACTION_TYPE_READ"),
        read("RESOURCE_TYPE_SERVERS", "ACTION_TYPE_UPDATE"),
        read("RESOURCE_TYPE_SERVER_PROPERTIES", "ACTION_TYPE_READ"),
    ] });
    panel.ok(&admin, "RoleService/CreateRole", role).await;
    let (friend, _) = panel.user(&admin, "ana", &["friends"]).await;

    let seen = panel.ok(&friend, "ServerService/ListServers", json!({})).await;
    assert_eq!(seen["servers"].as_array().unwrap().len(), 1);
    assert_eq!(seen["servers"][0]["id"], json!(mine));
    assert_eq!(panel.no(&friend, "ServerService/GetServer", json!({ "id": other })).await, "permission_denied");
    assert_eq!(panel.no(&friend, "ServerService/StartServer", json!({ "id": mine })).await, "permission_denied");
    // Folders of the machine hold the keys of the panel.
    let volumes = json!({ "id": mine, "dockerOverrides": { "volumes": [{ "source": "/root", "target": "/a" }] } });
    assert_eq!(panel.no(&friend, "ServerService/UpdateServer", volumes.clone()).await, "permission_denied");
    panel.ok(&admin, "ServerService/UpdateServer", volumes).await;
    panel.ok(&friend, "ServerService/UpdateServer", json!({ "id": mine, "name": "Ours" })).await;

    let updates = json!({ "serverId": mine, "updates": { "rconPassword": "xyzzy42" } });
    panel.ok(&admin, "PropertiesService/UpdateServerProperties", updates).await;
    let shown = panel.ok(&friend, "PropertiesService/GetServerProperties", json!({ "serverId": mine })).await;
    assert!(shown["categories"].as_array().unwrap().len() > 5 && !shown.to_string().contains("xyzzy42"));
}

type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn ask(socket: &mut Socket, kind: WsMessageType, payload: Ask) {
    let message = WebSocketClientMessage { r#type: kind as i32, payload: Some(payload) };
    socket.send(tungstenite::Message::Binary(message.encode_to_vec().into())).await.unwrap();
}

async fn hear(socket: &mut Socket) -> Say {
    let next = tokio::time::timeout(Duration::from_secs(5), socket.next()).await.unwrap().unwrap().unwrap();
    WebSocketServerMessage::decode(next.into_data()).unwrap().payload.unwrap()
}

#[tokio::test]
async fn the_console_is_live_and_only_for_who_may() {
    let (panel, admin) = panel().await;
    let id = create(&panel, &admin, json!({ "startImmediately": true })).await;
    wait(&panel, &admin, &id, "STARTING").await;
    let url = format!("{}/ws", panel.url.replace("http", "ws"));

    let mut other = url.as_str().into_client_request().unwrap();
    other.headers_mut().insert("origin", "https://evil.example".parse().unwrap());
    assert!(tokio_tungstenite::connect_async(other).await.is_err());

    let (mut socket, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    ask(&mut socket, WsMessageType::Auth, Ask::Auth(AuthMessage { token: "made up".into() })).await;
    assert!(matches!(hear(&mut socket).await, Say::AuthFail(_)));

    let subscribe = || Ask::Subscribe(SubscribeMessage { server_id: id.clone(), tail: 100, metrics: false });
    let command = || Ask::Command(CommandMessage { server_id: id.clone(), command: "list".into(), silent: None });
    let (mut socket, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    ask(&mut socket, WsMessageType::Auth, Ask::Auth(AuthMessage { token: admin.clone() })).await;
    assert!(matches!(hear(&mut socket).await, Say::AuthOk(who) if who.username == "joel"));
    ask(&mut socket, WsMessageType::Subscribe, subscribe()).await;
    let mut lines = Vec::new();
    ask(&mut socket, WsMessageType::Command, command()).await;
    while !lines.contains(&"> list".to_owned()) {
        match hear(&mut socket).await {
            Say::Logs(first) => lines.extend(first.logs.into_iter().map(|log| log.message)),
            Say::Log(log) => lines.push(log.log.unwrap().message),
            Say::CommandResult(result) => assert!(result.success),
            Say::Subscribed(_) => {}
            other => panic!("{other:?}"),
        }
    }
    assert!(lines.iter().any(|line| line.contains("downloading")), "{lines:?}");

    panel.ok(&admin, "RoleService/CreateRole", json!({ "name": "nothing" })).await;
    let (nobody, _) = panel.user(&admin, "ana", &["nothing"]).await;
    let (mut socket, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    ask(&mut socket, WsMessageType::Auth, Ask::Auth(AuthMessage { token: nobody })).await;
    hear(&mut socket).await;
    ask(&mut socket, WsMessageType::Subscribe, subscribe()).await;
    let answer = hear(&mut socket).await;
    ask(&mut socket, WsMessageType::Command, command()).await;
    let second = hear(&mut socket).await;
    assert!(matches!(answer, Say::Error(_)) && matches!(second, Say::CommandResult(result) if !result.success));
}

#[tokio::test]
async fn the_panel_takes_up_the_servers_that_went_on() {
    let (panel, admin) = panel().await;
    let id = create(&panel, &admin, json!({ "startImmediately": true })).await;
    wait(&panel, &admin, &id, "STARTING").await;
    // Another panel with the same data and engine is one that started again.
    let installer = cubel::install::Installer::new(panel.engine.clone(), panel.servers.installer.versions.clone());
    let again = cubel::servers::Servers::new(
        panel.accounts.clone(),
        panel.engine.clone(),
        installer.unwrap(),
        panel.folder.path().join("servers"),
    );
    again.resume().await.unwrap();
    assert_eq!(again.status(&id), cubel::proto::ServerStatus::Starting);
    again.close().await.unwrap();
    assert_eq!(again.status(&id), cubel::proto::ServerStatus::Stopped);
}
