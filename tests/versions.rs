//! The web talks to the Rust backend as it did to the Go one: Connect with JSON.

use axum::{Json, Router, routing::get};
use cubel::{api, versions::Versions};
use serde_json::{Value, json};

async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    address
}

async fn call(panel: &str, method: &str) -> (u16, Value) {
    let answer = reqwest::Client::new()
        .post(format!("{panel}/cubel.v1.MinecraftService/{method}"))
        .header("connect-protocol-version", "1")
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    (answer.status().as_u16(), answer.json().await.unwrap())
}

#[tokio::test]
async fn versions_reach_the_web() {
    let manifest = json!({
        "latest": { "release": "1.21.4", "snapshot": "25w01a" },
        "versions": [{ "id": "1.21.4", "type": "release", "url": "https://example.com/1.21.4.json",
            "time": "2024-12-03T10:12:57+00:00", "releaseTime": "2024-12-03T10:12:57+00:00", "sha1": "", "complianceLevel": 1 }],
    });
    let mojang = serve(Router::new().route("/", get(|| async { Json(manifest) }))).await;
    let panel = serve(api::router(api::Minecraft { versions: Versions::at(mojang).unwrap() })).await;
    let (status, body) = call(&panel, "GetMinecraftVersions").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body,
        json!({ "latest": "1.21.4", "versions": [{ "id": "1.21.4", "type": "release",
            "releaseTime": "2024-12-03T10:12:57+00:00", "url": "https://example.com/1.21.4.json" }] })
    );
}

#[tokio::test]
async fn errors_are_the_ones_of_connect() {
    let nobody = Versions::at("http://127.0.0.1:1").unwrap();
    let panel = serve(api::router(api::Minecraft { versions: nobody })).await;
    let (status, body) = call(&panel, "GetMinecraftVersions").await;
    assert_eq!((status, &body["code"]), (503, &json!("unavailable")));
    assert_eq!(call(&panel, "GetModLoaders").await.1["code"], "unimplemented");
}

#[tokio::test]
async fn speaks_binary_and_refuses_the_rest() {
    let nobody = Versions::at("http://127.0.0.1:1").unwrap();
    let panel = serve(api::router(api::Minecraft { versions: nobody })).await;
    let send = async |kind: &str, body: &'static [u8]| {
        let url = format!("{panel}/cubel.v1.MinecraftService/GetMinecraftVersions");
        let answer = reqwest::Client::new().post(url).header("content-type", kind).body(body).send().await.unwrap();
        let status = answer.status().as_u16();
        (status, answer.json::<Value>().await.unwrap_or_default()["code"].clone())
    };
    assert_eq!(send("application/proto", b"").await, (503, json!("unavailable")));
    assert_eq!(send("application/json; charset=utf-8", b"{\"from_the_future\":1}").await, (503, json!("unavailable")));
    assert_eq!(send("application/json", b"{").await, (400, json!("invalid_argument")));
    assert_eq!(send("application/proto", b"\xff").await, (400, json!("invalid_argument")));
    // A form of another site cannot call the API.
    assert_eq!(send("text/plain", b"{}").await.0, 415);
}
