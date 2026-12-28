//! The web talks to the Rust backend as it did to the Go one: Connect with JSON.

mod common;

use axum::{Json, Router, routing::get};
use common::{Panel, serve};
use serde_json::{Value, json};

const VERSIONS: &str = "MinecraftService/GetMinecraftVersions";

#[tokio::test]
async fn versions_reach_the_web() {
    let manifest = json!({
        "latest": { "release": "1.21.4", "snapshot": "25w01a" },
        "versions": [{ "id": "1.21.4", "type": "release", "url": "https://example.com/1.21.4.json",
            "time": "2024-12-03T10:12:57+00:00", "releaseTime": "2024-12-03T10:12:57+00:00", "sha1": "", "complianceLevel": 1 }],
    });
    let mojang = serve(Router::new().route("/", get(|| async { Json(manifest) }))).await;
    let panel = Panel::with(Default::default(), &mojang).await;
    let admin = panel.admin().await;
    assert_eq!(
        panel.ok(&admin, VERSIONS, json!({})).await,
        json!({ "latest": "1.21.4", "versions": [{ "id": "1.21.4", "type": "release",
            "releaseTime": "2024-12-03T10:12:57+00:00", "url": "https://example.com/1.21.4.json" }] })
    );
}

#[tokio::test]
async fn speaks_binary_and_refuses_the_rest() {
    let panel = Panel::start().await;
    let admin = panel.admin().await;
    assert_eq!(panel.no(&admin, VERSIONS, json!({})).await, "unavailable");
    assert_eq!(panel.no(&admin, "MinecraftService/GetModLoaders", json!({})).await, "unimplemented");

    let send = async |kind: &str, body: &'static [u8]| {
        let request = reqwest::Client::new().post(format!("{}/cubel.v1.{VERSIONS}", panel.url)).bearer_auth(&admin);
        let answer = request.header("content-type", kind).body(body).send().await.unwrap();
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
