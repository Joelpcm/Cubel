//! The checks of the machine, the log and the file to ask for help.

mod common;

use common::{Panel, create, mojang};
use serde_json::{Value, json};
use std::{io::Read, time::Duration};

async fn wait(panel: &Panel, token: &str, id: &str) -> Value {
    for _ in 0..200 {
        let now = panel.ok(token, "SupportService/GetSupportBundle", json!({ "bundleId": id })).await;
        if now["state"] != "SUPPORT_BUNDLE_STATE_RUNNING" {
            return now;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("it never ends");
}

#[tokio::test]
async fn a_bundle_helps_without_telling_secrets() {
    let panel = Panel::with(Default::default(), &mojang().await).await;
    let admin = panel.admin().await;
    let more = json!({ "dockerOverrides": { "environment": { "KEY": "xyzzy-env" } } });
    let server = &create(&panel, &admin, more).await;
    let change = json!({ "serverId": server, "updates": { "rconPassword": "xyzzy-rcon", "motd": "Hello" } });
    panel.ok(&admin, "PropertiesService/UpdateServerProperties", change).await;
    let home = panel.servers.home(server);
    std::fs::create_dir_all(home.join("logs")).unwrap();
    std::fs::write(home.join("logs/latest.log"), "somebody joined").unwrap();

    let id = panel.ok(&admin, "SupportService/GenerateSupportBundle", json!({})).await["bundleId"].clone();
    let id = id.as_str().unwrap();
    let done = wait(&panel, &admin, id).await;
    assert_eq!(done["state"], "SUPPORT_BUNDLE_STATE_READY", "{done}");
    let checks = done["diagnostics"]["checks"].as_array().unwrap();
    assert!(
        checks.iter().any(|check| check["id"] == "podman.answers" && check["severity"] == "DIAGNOSTIC_SEVERITY_PASS")
    );

    // Not even another administrator gets what somebody else asked for.
    let (other, _) = panel.user(&admin, "other", &["admin"]).await;
    let wanted = json!({ "bundleId": id });
    assert_eq!(panel.no(&other, "SupportService/DownloadSupportBundle", wanted.clone()).await, "not_found");

    let there = panel.ok(&admin, "SupportService/DownloadSupportBundle", wanted.clone()).await;
    let url = format!("{}/api/v1/download/{}", panel.url, there["sessionId"].as_str().unwrap());
    let raw = reqwest::get(url).await.unwrap().bytes().await.unwrap();
    assert_eq!(panel.no(&admin, "SupportService/DownloadSupportBundle", wanted).await, "not_found");
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(raw)).unwrap();
    let mut all = String::new();
    for at in 0..zip.len() {
        let mut file = zip.by_index(at).unwrap();
        all += &file.name().unwrap();
        file.read_to_string(&mut all).unwrap();
    }
    assert!(all.contains("somebody joined") && all.contains("Hello") && all.contains("panel/panel.log"));
    assert!(!all.contains("xyzzy"), "{all}");
}

#[tokio::test]
async fn a_version_that_cannot_be_looked_up_is_not_an_error() {
    let panel = Panel::start().await;
    let admin = panel.admin().await;
    let version = panel.ok(&admin, "SupportService/GetVersionStatus", json!({})).await;
    assert!(version["updateAvailable"].is_null() && version["checkError"].is_string(), "{version}");
    panel.ok(&admin, "SupportService/RunDiagnostics", json!({})).await;
    for _ in 0..200 {
        let now = panel.ok(&admin, "SupportService/GetDiagnostics", json!({})).await;
        if now["running"].is_null() {
            assert_eq!(now["report"]["trigger"], "manual");
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("it never ends");
}
