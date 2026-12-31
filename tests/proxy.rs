//! One port for many servers: by the name that each one wrote.

mod common;

use common::{Panel, create, mojang, wait};
use cubel::wire::{Client, Hello, Reader, text_packet};
use serde_json::{Value, json};
use std::{net::SocketAddr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

fn free() -> u16 {
    std::net::TcpListener::bind("[::]:0").unwrap().local_addr().unwrap().port()
}

async fn panel() -> (Panel, String, u16) {
    let panel = Panel::with(Default::default(), &mojang().await).await;
    let admin = panel.admin().await;
    let port = free();
    let body = json!({ "name": "Players", "port": port, "enabled": true });
    panel.ok(&admin, "ProxyService/CreateProxyListener", body).await;
    let body = json!({ "enabled": true, "hostnames": ["panel.lan"] });
    let status = panel.ok(&admin, "ProxyService/UpdateProxyConfig", body).await;
    assert_eq!((&status["running"], &status["listenPorts"]), (&json!(true), &json!([port])));
    (panel, admin, port)
}

async fn hello(port: u16, host: &str, next: i32) -> Client {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let hello = Hello { protocol: 767, host: host.into(), port, next };
    stream.write_all(&hello.write()).await.unwrap();
    stream.write_all(&if next == 1 { vec![1, 0] } else { text_packet(0, "joel") }).await.unwrap();
    Client::new(stream)
}

async fn said(client: &mut Client) -> Value {
    let body = tokio::time::timeout(Duration::from_secs(5), client.packet()).await.unwrap().unwrap();
    let mut reader = Reader(&body);
    assert_eq!(reader.number().unwrap(), 0);
    serde_json::from_str(reader.text(100_000).unwrap()).unwrap()
}

/// A game that gives back what it hears.
async fn game(port: u16) -> tokio::task::JoinHandle<(Hello, String)> {
    let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    tokio::spawn(async move {
        loop {
            let mut client = Client::new(listener.accept().await.unwrap().0);
            let hello = client.hello().await.unwrap();
            // The panel asks too.
            if hello.next == 2 {
                let login = client.packet().await.unwrap();
                client.write_all(&text_packet(0, "\"inside\"")).await.unwrap();
                return (hello, String::from_utf8_lossy(&login[2..]).into_owned());
            }
        }
    })
}

#[tokio::test]
async fn joining_starts_the_server_and_waits_for_it() {
    let (panel, admin, port) = panel().await;
    let own = free();
    let id = create(&panel, &admin, json!({ "port": own, "proxyHostnames": ["Play.lan"] })).await;
    let updates = json!({ "serverId": id, "updates": { "motd": "The best", "offlineMotd": "" } });
    panel.ok(&admin, "PropertiesService/UpdateServerProperties", updates).await;

    let mut other = hello(port, "other.lan", 2).await;
    assert!(said(&mut other).await["text"].as_str().unwrap().contains("no server"));
    let mut stopped = hello(port, "play.lan", 2).await;
    assert!(said(&mut stopped).await["text"].as_str().unwrap().contains("stopped"));
    assert!(hello(port, "play.lan", 1).await.packet().await.is_err(), "it does not say that it exists");

    let updates = json!({ "serverId": id, "updates": { "enableWakeOnConnect": "true", "enableWhitelist": "true" } });
    panel.ok(&admin, "PropertiesService/UpdateServerProperties", updates).await;
    let seen = said(&mut hello(port, "play.lan.", 1).await).await;
    assert!(seen["description"]["text"].as_str().unwrap().contains("The best\n"), "{seen}");
    let mut stranger = hello(port, "play.lan", 2).await;
    assert!(said(&mut stranger).await["text"].as_str().unwrap().contains("white list"));
    std::fs::write(panel.servers.home(&id).join("whitelist.json"), r#"[{"uuid":"","name":"Joel"}]"#).unwrap();

    let mut player = hello(port, "play.lan\0FML3\0", 2).await;
    wait(&panel, &admin, &id, "STARTING").await;
    let status = panel.ok(&admin, "ProxyService/GetProxyStatus", json!({})).await;
    assert_eq!(status["waiting"][&id], 1);
    let spec = panel.engine.spec(&format!("cubel-{id}"));
    assert!(spec.ports[0].local && spec.ports[0].host == own, "nobody goes around the proxy");
    let game = game(own).await;
    panel.engine.says(&format!("cubel-{id}"), "[10:00:00] [Server thread/INFO]: Done (5s)! For help, type \"help\"");
    assert_eq!(said(&mut player).await, "inside");
    let (heard, name) = game.await.unwrap();
    assert_eq!((heard.host.as_str(), name.as_str()), ("localhost\0FML3\0", "joel"));

    let actions = panel.ok(&admin, "ServerService/GetServerActions", json!({ "id": id })).await.to_string();
    assert!(actions.contains("SERVER_WAKE") && actions.contains("joel"), "{actions}");
}

#[tokio::test]
async fn web_pages_go_by_their_name() {
    let (panel, admin, port) = panel().await;
    let map = free();
    let page = json!({ "name": "map", "hostPort": map, "containerPort": 8100, "protocol": "MODULE_PROTOCOL_HTTP",
        "proxyEnabled": true, "hostnames": ["map.lan"] });
    let id = create(&panel, &admin, json!({ "port": free(), "additionalPorts": [page.clone()] })).await;
    let ask = async |host: &str, path: &str| {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let body =
            format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nX-Forwarded-For: 9.9.9.9\r\nConnection: close\r\n\r\n");
        stream.write_all(body.as_bytes()).await.unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        answer
    };
    assert!(ask("map.lan", "/").await.starts_with("HTTP/1.1 503"));
    assert!(ask("nothing.lan", "/").await.starts_with("HTTP/1.1 404"));
    assert!(ask("panel.lan", "/api/v1/nothing").await.contains("does not have that method"));

    // The panel is only given through HTTPS, in this same port.
    let to = SocketAddr::from(([127, 0, 0, 1], port));
    let authority = reqwest::get(format!("{}/ca.crt", panel.url)).await.unwrap().text().await.unwrap();
    let browser = reqwest::Client::builder()
        .resolve("panel.lan", to)
        .tls_certs_only([reqwest::Certificate::from_pem(authority.as_bytes()).unwrap()])
        .build()
        .unwrap();
    let answer = browser.get(format!("http://panel.lan:{port}/api/v1/tls?a=b")).send().await.unwrap();
    assert_eq!(answer.url().as_str(), format!("https://panel.lan:{port}/api/v1/tls?a=b"));
    assert_eq!(answer.json::<Value>().await.unwrap()["mode"], "made");

    panel.ok(&admin, "ServerService/StartServer", json!({ "id": id })).await;
    wait(&panel, &admin, &id, "STARTING").await;
    let listener = TcpListener::bind(("127.0.0.1", map)).await.unwrap();
    let served = tokio::spawn(async move {
        let mut stream = listener.accept().await.unwrap().0;
        let mut head = vec![0; 1000];
        let size = stream.read(&mut head).await.unwrap();
        stream.write_all(b"HTTP/1.1 200 OK\r\n\r\nthe map").await.unwrap();
        String::from_utf8_lossy(&head[..size]).into_owned()
    });
    assert!(ask("map.lan:25565", "/tiles").await.ends_with("the map"));
    let heard = served.await.unwrap();
    assert!(
        heard.starts_with("GET /tiles") && heard.contains("x-forwarded-for: 127.0.0.1") && !heard.contains("9.9.9.9")
    );

    let same = json!({ "name": "b", "mcVersion": "1.21.4", "port": free(), "additionalPorts": [
        { "hostPort": free(), "containerPort": 80, "protocol": "MODULE_PROTOCOL_HTTP", "proxyEnabled": true,
          "hostnames": ["MAP.lan"] }] });
    assert_eq!(panel.no(&admin, "ServerService/CreateServer", same).await, "already_exists");
}

#[tokio::test]
async fn it_says_which_ports_answer_from_outside() {
    let (panel, admin, port) = panel().await;
    // Nowhere, so that the first look does not find anything.
    panel.proxy.lives_at("").await;
    let look = async || {
        let seen = panel.ok(&admin, "ProxyService/GetNetworkTopology", json!({})).await;
        (seen["openPorts"].clone(), seen["closedPorts"].clone())
    };
    assert_eq!(look().await, (Value::Null, Value::Null));
    panel.proxy.lives_at("127.0.0.1").await;
    assert_eq!(panel.proxy.look().await, (vec![port], vec![]));
    assert_eq!(look().await, (json!([port]), Value::Null));
}

#[tokio::test]
async fn the_proxy_takes_the_port_of_the_first_server() {
    let panel = Panel::with(Default::default(), &mojang().await).await;
    let admin = panel.admin().await;
    let port = free();
    let id = create(&panel, &admin, json!({ "port": port })).await;
    let listener = json!({ "name": "Players", "port": port, "enabled": true });
    let made = panel.ok(&admin, "ProxyService/CreateProxyListener", listener).await["listener"].clone();
    assert_eq!(made["isDefault"], true);
    let on = json!({ "enabled": true });
    panel.ok(&admin, "ServerService/StartServer", json!({ "id": id })).await;
    wait(&panel, &admin, &id, "STARTING").await;
    assert_eq!(panel.no(&admin, "ProxyService/UpdateProxyConfig", on.clone()).await, "failed_precondition");
    panel.ok(&admin, "ServerService/StopServer", json!({ "id": id })).await;
    wait(&panel, &admin, &id, "STOPPED").await;
    panel.ok(&admin, "ProxyService/UpdateProxyConfig", on).await;
    let server = wait(&panel, &admin, &id, "STOPPED").await;
    assert_ne!(server["port"], port);
    assert_eq!((&server["proxyCatchAll"], &server["proxyPort"]), (&json!(true), &json!(port)));
    assert!(said(&mut hello(port, "192.168.1.5", 2).await).await["text"].as_str().unwrap().contains("stopped"));

    // A port that somebody else has changes nothing.
    let busy = std::net::TcpListener::bind("[::]:0").unwrap();
    let mut other = made.clone();
    other["port"] = busy.local_addr().unwrap().port().into();
    for field in ["createdAt", "updatedAt"] {
        other.as_object_mut().unwrap().remove(field);
    }
    assert_eq!(panel.no(&admin, "ProxyService/UpdateProxyListener", other).await, "failed_precondition");
    assert!(TcpStream::connect(("127.0.0.1", port)).await.is_ok());
    let last = json!({ "id": made["id"] });
    assert_eq!(panel.no(&admin, "ProxyService/DeleteProxyListener", last).await, "failed_precondition");
    let (reader, _) = panel.user(&admin, "ana", &[]).await;
    assert_eq!(panel.no(&reader, "ProxyService/UpdateProxyConfig", json!({})).await, "permission_denied");

    panel.ok(&admin, "ProxyService/UpdateProxyConfig", json!({ "enabled": false })).await;
    assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
}
