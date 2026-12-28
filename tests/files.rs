//! Files, uploads, downloads and mods, as the web uses them.

mod common;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use common::Panel;
use cubel::proto::{ModLoader, Server};
use serde_json::{Value, json};
use std::{collections::HashMap, io::Write, time::Duration};

fn server(panel: &Panel, port: i32, loader: ModLoader) -> String {
    let config = Server { name: "a".into(), port, mod_loader: loader as i32, ..Default::default() };
    panel.servers.create(config, HashMap::new()).unwrap().config.id
}

async fn put(panel: &Panel, token: &str, id: &str, offset: usize, body: Vec<u8>) -> u16 {
    let request = reqwest::Client::new().put(format!("{}/api/v1/upload/{id}", panel.url)).bearer_auth(token);
    request.header("x-upload-offset", offset).body(body).send().await.unwrap().status().as_u16()
}

async fn upload(panel: &Panel, token: &str, name: &str, content: &[u8]) -> String {
    let body = json!({ "filename": name, "totalSize": content.len() });
    let id = panel.ok(token, "UploadService/InitUpload", body).await["sessionId"].as_str().unwrap().to_owned();
    assert_eq!(put(panel, token, &id, 0, content.to_vec()).await, 200);
    id
}

#[tokio::test]
async fn files_are_written_listed_packed_and_downloaded() {
    let panel = Panel::start().await;
    let admin = panel.admin().await;
    let id = server(&panel, 25565, ModLoader::Paper);
    let with = |more: Value| {
        let mut body = json!({ "serverId": id });
        body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        body
    };
    let content = STANDARD.encode("a: 1\n");
    panel
        .ok(&admin, "FileService/UpdateFile", with(json!({ "path": "plugins/x/config.yml", "content": content })))
        .await;
    let tree = panel.ok(&admin, "FileService/ListFiles", with(json!({ "tree": true }))).await;
    let file = &tree["files"][0]["children"][0]["children"][0];
    assert_eq!((&file["path"], &file["isEditable"]), (&json!("plugins/x/config.yml"), &json!(true)));
    panel.ok(&admin, "FileService/CopyFile", with(json!({ "sourcePath": "plugins/x", "destinationPath": "y" }))).await;
    panel.ok(&admin, "FileService/RenameFile", with(json!({ "path": "y/config.yml", "newName": "b.yml" }))).await;
    assert_eq!(
        panel.no(&admin, "FileService/RenameFile", with(json!({ "path": "y/b.yml", "newName": "../b" }))).await,
        "invalid_argument"
    );
    let packed = json!({ "paths": ["y", "plugins"], "archiveName": "all" });
    panel.ok(&admin, "FileService/CreateArchive", with(packed)).await;
    panel.ok(&admin, "FileService/DeleteFile", with(json!({ "paths": ["y", "plugins"] }))).await;
    let done = panel.ok(&admin, "FileService/ExtractArchive", with(json!({ "path": "all.zip" }))).await;
    let mut state = json!({});
    for _ in 0..100 {
        let ask = with(json!({ "operationId": done["operationId"] }));
        state = panel.ok(&admin, "FileService/GetExtractionStatus", ask).await;
        if state["state"] != "EXTRACTION_STATE_EXTRACTING" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!((&state["state"], &state["filesExtracted"]), (&json!("EXTRACTION_STATE_COMPLETED"), &json!(2)));
    let got = panel.ok(&admin, "FileService/GetFile", with(json!({ "path": "/y/b.yml" }))).await;
    assert_eq!(got["content"], content);

    let offered = panel.ok(&admin, "FileService/InitFileDownload", with(json!({ "path": "y/b.yml" }))).await;
    let url = format!("{}/api/v1/download/{}", panel.url, offered["sessionId"].as_str().unwrap());
    let answer = reqwest::get(&url).await.unwrap();
    assert!(answer.headers()["content-disposition"].to_str().unwrap().starts_with("attachment"));
    assert_eq!(answer.text().await.unwrap(), "a: 1\n");
    assert_eq!(reqwest::get(format!("{}/api/v1/download/x", panel.url)).await.unwrap().status(), 404);
    let offered = panel.ok(&admin, "FileService/DownloadArchive", with(json!({ "paths": ["y"] }))).await;
    assert_eq!(offered["filename"], "y.zip");
    let url = format!("{}/api/v1/download/{}", panel.url, offered["sessionId"].as_str().unwrap());
    assert!(reqwest::get(&url).await.unwrap().bytes().await.unwrap().starts_with(b"PK"));

    // What a plugin leaves pointing outside is of no use.
    std::os::unix::fs::symlink("/etc", panel.servers.home(&id).join("door")).unwrap();
    for (method, path) in
        [("GetFile", "door/passwd"), ("GetFile", "../../x"), ("ListFiles", "door"), ("GetFile", "door")]
    {
        let code = panel.no(&admin, &format!("FileService/{method}"), with(json!({ "path": path }))).await;
        assert_eq!(code, "invalid_argument", "{method} {path}");
    }
}

#[tokio::test]
async fn uploads_go_on_and_belong_to_who_sends_them() {
    let panel = Panel::start().await;
    let admin = panel.admin().await;
    let id = server(&panel, 25565, ModLoader::Fabric);
    let role = json!({ "name": "uploader", "permissions": [
        { "resource": "RESOURCE_TYPE_UPLOADS", "action": "ACTION_TYPE_UNSPECIFIED" }] });
    panel.ok(&admin, "RoleService/CreateRole", role).await;
    let (ana, _) = panel.user(&admin, "ana", &["uploader"]).await;

    let begun = panel.ok(&admin, "UploadService/InitUpload", json!({ "filename": "a.bin", "totalSize": 6 })).await;
    let session = begun["sessionId"].as_str().unwrap();
    assert_eq!(put(&panel, &admin, session, 0, b"abc".to_vec()).await, 200);
    assert_eq!(put(&panel, &admin, session, 0, b"abc".to_vec()).await, 400, "it is not at the beginning");
    assert_eq!(put(&panel, &ana, session, 3, b"def".to_vec()).await, 404);
    assert_eq!(put(&panel, "", session, 3, b"def".to_vec()).await, 401);
    let save = json!({ "serverId": id, "uploadSessionId": session, "destinationPath": "maps" });
    assert_eq!(panel.no(&admin, "FileService/SaveUploadedFile", save.clone()).await, "failed_precondition");
    assert_eq!(put(&panel, &admin, session, 3, b"defgh".to_vec()).await, 400, "more than it said");
    let state = panel.ok(&admin, "UploadService/GetUploadStatus", json!({ "sessionId": session })).await;
    assert_eq!(state["bytesReceived"], "3");
    assert_eq!(put(&panel, &admin, session, 3, b"def".to_vec()).await, 200);
    panel.ok(&admin, "FileService/SaveUploadedFile", save).await;
    assert_eq!(std::fs::read(panel.servers.home(&id).join("maps/a.bin")).unwrap(), b"abcdef");
    assert_eq!(std::fs::read_dir(panel.folder.path().join("transfers")).unwrap().count(), 0);

    let huge = json!({ "filename": "a", "totalSize": "9000000000000000000" });
    assert_eq!(panel.no(&admin, "UploadService/InitUpload", huge).await, "resource_exhausted");
}

fn jar(id: &str, version: &str) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default()).unwrap();
    write!(zip, "{}", json!({ "id": id, "name": id.to_uppercase(), "version": version })).unwrap();
    zip.finish().unwrap().into_inner()
}

#[tokio::test]
async fn a_new_version_of_a_mod_turns_off_the_old_one() {
    let panel = Panel::start().await;
    let admin = panel.admin().await;
    let id = server(&panel, 25565, ModLoader::Fabric);
    let import = async |name: &str, content: Vec<u8>| {
        let session = upload(&panel, &admin, name, &content).await;
        panel.ok(&admin, "ModService/ImportUploadedMod", json!({ "serverId": id, "uploadSessionId": session })).await
    };
    let old = import("lithium-1.jar", jar("lithium", "1")).await["mod"].clone();
    assert_eq!((&old["displayName"], &old["enabled"]), (&json!("LITHIUM"), &json!(true)));
    assert_eq!(import("lithium-2.jar", jar("lithium", "2")).await["superseded"], json!(["lithium-1.jar"]));
    let mods = panel.ok(&admin, "ModService/ListMods", json!({ "serverId": id })).await["mods"].clone();
    let on: Vec<_> = mods.as_array().unwrap().iter().map(|own| own["enabled"] == true).collect();
    assert_eq!((mods.as_array().unwrap().len(), on.iter().filter(|on| **on).count()), (2, 1));
    assert!(panel.servers.home(&id).join("mods/lithium-1.jar.disabled").exists());

    let one = json!({ "serverId": id, "modId": old["id"] });
    let mut turn = one.clone();
    turn["enabled"] = json!(true);
    assert_eq!(panel.ok(&admin, "ModService/UpdateMod", turn).await["mod"]["id"], old["id"]);
    panel.ok(&admin, "ModService/DeleteMod", one.clone()).await;
    assert_eq!(panel.no(&admin, "ModService/GetMod", one).await, "not_found");

    let vanilla = server(&panel, 25566, ModLoader::Vanilla);
    let answer = panel.no(&admin, "ModService/ListMods", json!({ "serverId": vanilla })).await;
    assert_eq!(answer, "failed_precondition");
}
