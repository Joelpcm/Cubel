//! Modpacks, kept settings, and servers that come from elsewhere.

mod common;

use axum::{
    Json, Router,
    extract::{Path, State},
    http::HeaderMap,
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use common::{Panel, create, mojang, upload, wait};
use serde_json::{Value, json};
use sha1::Digest;
use std::{
    io::{Cursor, Write},
    path::Path as FilePath,
};

fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, content) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(content).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn sha1(raw: &[u8]) -> String {
    hex::encode(sha1::Sha1::digest(raw))
}

fn jar(id: &str, environment: &str) -> Vec<u8> {
    let about = json!({ "id": id, "version": "1", "environment": environment }).to_string();
    zip(&[("fabric.mod.json", about.as_bytes())])
}

/// A CurseForge where the pack 100 has the versions 1 and 2, made of the files
/// 11 to 14. Nobody can download the 14.
#[derive(Clone)]
struct Forge {
    url: String,
}

impl Forge {
    fn content(file: u32) -> Vec<u8> {
        let pack = |files: &[u32], config: &str| {
            let files: Vec<_> = files.iter().map(|file| json!({ "projectID": 5, "fileID": file })).collect();
            let manifest = json!({ "minecraft": { "version": "1.21.4", "modLoaders": [] }, "name": "Pack",
                "version": "x", "files": files, "overrides": "overrides" });
            zip(&[
                ("manifest.json", manifest.to_string().as_bytes()),
                ("overrides/config/a.toml", config.as_bytes()),
                ("overrides/config/same.toml", b"x = 1\n"),
                ("overrides/server.properties", b"motd=Pack\n"),
            ])
        };
        match file {
            1 => pack(&[11, 12, 13], "# one\na = 1\nb = 1\n"),
            2 => pack(&[11, 21], "# two\nb = 2\na = 1\n"),
            3 => pack(&[11, 14], ""),
            13 => jar("minimap", "client"),
            file => jar(&format!("mod{file}"), "*"),
        }
    }

    fn file(&self, file: u32) -> Value {
        let (project, kind) = if file < 10 { (100, 1) } else { (5, 1) };
        json!({ "id": file, "modId": project, "displayName": format!("File {file}"), "fileName": format!("f{file}.jar"),
            "releaseType": kind, "fileDate": format!("2026-01-{file:02}T00:00:00Z"), "gameVersions": ["1.21.4", "Fabric"],
            "hashes": [{ "value": sha1(&Self::content(file)), "algo": 1 }],
            "downloadUrl": if file == 14 { Value::Null } else { json!(format!("{}/files/{file}", self.url)) } })
    }

    fn project(id: u32) -> Value {
        json!({ "id": id, "name": format!("Project {id}"), "slug": "p", "classId": if id == 100 { 4471 } else { 6 },
            "links": { "websiteUrl": "https://www.curseforge.com/p" }, "summary": "s", "downloadCount": 5.0,
            "logo": null, "latestFilesIndexes": [{ "gameVersion": "1.21.4", "modLoader": 4 }] })
    }

    async fn start() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        async fn search(headers: HeaderMap) -> Json<Value> {
            assert_eq!(headers["x-api-key"], "my key");
            Json(json!({ "data": [Forge::project(100)], "pagination": { "totalCount": 1 } }))
        }
        let router = Router::new()
            .route("/curseforge/mods/search", get(search))
            .route(
                "/curseforge/mods/{id}",
                get(|Path(id): Path<u32>| async move { Json(json!({ "data": Forge::project(id) })) }),
            )
            .route(
                "/curseforge/mods/100/files",
                get(|State(own): State<Forge>| async move { Json(json!({ "data": [own.file(1), own.file(2)] })) }),
            )
            .route(
                "/curseforge/mods/100/files/{file}",
                get(|State(own): State<Forge>, Path(file): Path<u32>| async move {
                    Json(json!({ "data": own.file(file) }))
                }),
            )
            .route(
                "/curseforge/mods/files",
                post(|State(own): State<Forge>, Json(body): Json<Value>| async move {
                    let ids = body["fileIds"].as_array().unwrap().iter();
                    Json(json!({ "data": ids.map(|id| own.file(id.as_u64().unwrap() as u32)).collect::<Vec<_>>() }))
                }),
            )
            .route("/curseforge/mods", post(|| async { Json(json!({ "data": [Forge::project(5)] })) }))
            .route("/modrinth/version_files", post(|| async { Json(json!({})) }))
            .route("/files/{file}", get(|Path(file): Path<u32>| async move { Forge::content(file) }))
            .with_state(Forge { url: url.clone() });
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        url
    }
}

async fn panel() -> (Panel, String) {
    let panel = Panel::build(Default::default(), None, &mojang().await, &Forge::start().await).await;
    let admin = panel.admin().await;
    (panel, admin)
}

fn read(home: &FilePath, path: &str) -> String {
    std::fs::read_to_string(home.join(path)).unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pack_is_updated_without_losing_what_the_owner_changed() {
    let (panel, admin) = panel().await;
    let search = json!({ "indexer": "curseforge" });
    assert_eq!(
        panel.no(&admin, "ModpackService/SearchModpacks", search.clone()).await,
        "unavailable",
        "it needs a key"
    );
    let key = json!({ "updates": { "cfApiKey": "my key" } });
    panel.ok(&admin, "PropertiesService/UpdateGlobalSettings", key).await;
    let found = panel.ok(&admin, "ModpackService/SearchModpacks", search).await;
    assert_eq!((&found["modpacks"][0]["id"], &found["total"]), (&json!("curseforge:100"), &json!(1)));
    let versions = panel.ok(&admin, "ModpackService/GetModpackVersions", json!({ "id": "curseforge:100" })).await;
    assert_eq!(versions["versions"][0]["id"], "2", "the newest goes first");

    let pack = json!({ "modpackId": "curseforge:100", "modpackVersionId": "1", "startImmediately": true });
    let id = create(&panel, &admin, pack).await;
    let own = json!({ "id": id });
    wait(&panel, &admin, &id, "STARTING").await;
    let home = panel.servers.home(&id);
    let mods = || {
        let entries = std::fs::read_dir(home.join("mods")).unwrap();
        let mut names: Vec<_> = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    };
    assert_eq!(mods(), ["f11.jar", "f12.jar"], "the minimap is only for players");
    assert!(read(&home, "server.properties").contains("motd=Pack\n"));
    let properties = panel.ok(&admin, "PropertiesService/GetServerProperties", json!({ "serverId": id })).await;
    assert!(!properties.to_string().contains("my key") && !properties.to_string().contains("cfApiKey"));

    // The owner changes a value in the editor, another in the list, and turns a mod off.
    let edit = json!({ "serverId": id, "path": "/config/a.toml", "content": STANDARD.encode("# one\na = 7\nb = 1\n") });
    panel.ok(&admin, "FileService/UpdateFile", edit).await;
    let keep = |key: &str, value: &str| json!({ "serverId": id, "setting": { "file": "config/same.toml", "key": key, "value": value } });
    panel.ok(&admin, "PropertiesService/KeepSetting", keep("x", "3")).await;
    assert_eq!(panel.no(&admin, "PropertiesService/KeepSetting", keep("x", "1\ny = 2")).await, "invalid_argument");
    let kept = panel.ok(&admin, "PropertiesService/ListKeptSettings", json!({ "serverId": id })).await;
    assert_eq!(
        kept["settings"],
        json!([
        { "file": "config/a.toml", "key": "a", "value": "7" }, { "file": "config/same.toml", "key": "x", "value": "3" }])
    );
    std::fs::rename(home.join("mods/f11.jar"), home.join("mods/f11.jar.disabled")).unwrap();
    std::fs::write(home.join("mods/mine.jar"), "mine").unwrap();

    panel.servers.look_for_updates().await.unwrap();
    let server = panel.ok(&admin, "ServerService/GetServer", own.clone()).await["server"].clone();
    assert_eq!(server["modpackUpdateVersionId"], "2");
    let update = json!({ "id": id, "name": "Survival", "modpackId": "curseforge:100", "modpackVersionId": "2" });
    panel.ok(&admin, "ServerService/UpdateServer", update).await;
    panel.ok(&admin, "ServerService/StopServer", own.clone()).await;
    wait(&panel, &admin, &id, "STOPPED").await;
    panel.ok(&admin, "ServerService/StartServer", own.clone()).await;
    let server = wait(&panel, &admin, &id, "STARTING").await;
    assert_eq!(server.get("modpackUpdateVersionId"), None);
    assert_eq!(mods(), ["f11.jar.disabled", "f21.jar", "mine.jar"]);
    assert_eq!(read(&home, "config/a.toml"), "# two\nb = 2\na = 7\n", "the new file with the value of the owner");
    assert_eq!(read(&home, "config/same.toml"), "x = 3\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn says_which_mods_must_be_downloaded_by_hand() {
    let (panel, admin) = panel().await;
    let key = json!({ "updates": { "cfApiKey": "my key" } });
    panel.ok(&admin, "PropertiesService/UpdateGlobalSettings", key).await;
    let pack = json!({ "modpackId": "curseforge:100", "modpackVersionId": "3", "startImmediately": true });
    let id = create(&panel, &admin, pack).await;
    wait(&panel, &admin, &id, "ERROR").await;
    let logs = panel.ok(&admin, "ServerService/GetServerLogs", json!({ "id": id })).await.to_string();
    assert!(logs.contains("Project 5 (f14.jar): https://www.curseforge.com/p/files/14"), "{logs}");
    std::fs::create_dir_all(panel.servers.home(&id).join("mods")).unwrap();
    std::fs::write(panel.servers.home(&id).join("mods/f14.jar"), Forge::content(14)).unwrap();
    panel.ok(&admin, "ServerService/StartServer", json!({ "id": id })).await;
    wait(&panel, &admin, &id, "STARTING").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn uploaded_packs_and_favorites() {
    let (panel, admin) = panel().await;
    let index = json!({ "formatVersion": 1, "game": "minecraft", "versionId": "1", "name": "Mine", "files": [],
        "dependencies": { "minecraft": "1.21.4" } });
    let raw = zip(&[
        ("modrinth.index.json", index.to_string().as_bytes()),
        ("overrides/mods/a.jar", b"a"),
        ("overrides/config/a.toml", b"a = 1"),
        ("server-overrides/config/a.toml", b"a = 2"),
        ("overrides/.cubel/x", b""),
        ("client-overrides/options.txt", b""),
    ]);
    let session = upload(&panel, &admin, "mine.mrpack", &raw).await;
    let added = panel.ok(&admin, "ModpackService/ImportUploadedModpack", json!({ "uploadSessionId": session })).await;
    let pack = added["modpack"]["id"].as_str().unwrap().to_owned();
    assert_eq!(added["modpack"]["name"], "Mine");
    let found = panel.ok(&admin, "ModpackService/SearchModpacks", json!({ "indexer": "upload", "query": "min" })).await;
    assert_eq!(found["modpacks"][0]["id"], pack.as_str());

    panel.ok(&admin, "ModpackService/ToggleFavorite", json!({ "id": pack })).await;
    let favorites = panel.ok(&admin, "ModpackService/ListFavorites", json!({})).await;
    assert_eq!(favorites["modpacks"][0]["isFavorited"], true);

    let id = create(&panel, &admin, json!({ "modpackId": pack, "startImmediately": true })).await;
    wait(&panel, &admin, &id, "STARTING").await;
    let home = panel.servers.home(&id);
    assert_eq!((read(&home, "mods/a.jar"), read(&home, "config/a.toml")), ("a".into(), "a = 2".into()));
    assert!(!home.join("options.txt").exists() && !home.join(".cubel/x").exists());
    let body = json!({ "id": pack });
    assert_eq!(panel.no(&admin, "ModpackService/DeleteModpack", body.clone()).await, "failed_precondition");
    panel.ok(&admin, "ServerService/StopServer", json!({ "id": id })).await;
    wait(&panel, &admin, &id, "STOPPED").await;
    panel.ok(&admin, "ServerService/DeleteServer", json!({ "id": id })).await;
    panel.ok(&admin, "ModpackService/DeleteModpack", body).await;
    assert_eq!(std::fs::read_dir(panel.folder.path().join("modpacks")).unwrap().count(), 0);
    let session = upload(&panel, &admin, "other.zip", &zip(&[("a", b"")])).await;
    let wrong = json!({ "uploadSessionId": session });
    assert_eq!(panel.no(&admin, "ModpackService/ImportUploadedModpack", wrong).await, "invalid_argument");
}

#[tokio::test(flavor = "multi_thread")]
async fn whole_servers_and_worlds_are_imported() {
    let (panel, admin) = panel().await;
    let raw = zip(&[
        ("old/server.properties", b"level-name=earth\nmax-players=8\nview-distance=5\nmotd=Old"),
        ("old/earth/level.dat", b"x"),
        ("old/paper-1.21.4-5.jar", b""),
        ("old/plugins/a.jar", b""),
    ]);
    let session = upload(&panel, &admin, "old server.zip", &raw).await;
    let found = panel.ok(&admin, "ServerService/AnalyzeServerImport", json!({ "uploadSessionId": session })).await;
    assert_eq!(
        (&found["modLoader"], &found["mcVersion"], &found["hasWorld"], &found["maxPlayers"], &found["pluginCount"]),
        (&json!("MOD_LOADER_PAPER"), &json!("1.21.4"), &json!(true), &json!(8), &json!(1))
    );
    let (other, _) = panel.user(&admin, "ana", &["admin"]).await;
    let wanted = json!({ "importId": found["importId"], "modLoader": "MOD_LOADER_VANILLA", "maxPlayers": 8 });
    let mut stolen = json!({ "name": "a", "mcVersion": "1.21.4" });
    stolen.as_object_mut().unwrap().extend(wanted.as_object().unwrap().clone());
    assert_eq!(panel.no(&other, "ServerService/CreateServer", stolen).await, "not_found");
    let id = create(&panel, &admin, wanted).await;
    let home = panel.servers.home(&id);
    assert_eq!(read(&home, "earth/level.dat"), "x");
    panel.ok(&admin, "ServerService/StartServer", json!({ "id": id })).await;
    wait(&panel, &admin, &id, "STARTING").await;
    let properties = read(&home, "server.properties");
    for line in ["level-name=earth", "view-distance=5", "motd=Old", "max-players=8", "server-port=25565"] {
        assert!(properties.lines().any(|own| own == line), "{line} in {properties}");
    }

    let raw = zip(&[("w/level.dat", b"y"), ("w_nether/DIM-1/a", b"z")]);
    let session = upload(&panel, &admin, "w.zip", &raw).await;
    let id = create(&panel, &admin, json!({ "worldUploadSessionId": session })).await;
    let home = panel.servers.home(&id);
    assert_eq!((read(&home, "world/level.dat"), read(&home, "world_nether/DIM-1/a")), ("y".into(), "z".into()));

    let session = upload(&panel, &admin, "w.zip", &zip(&[("a", b"")])).await;
    let empty = json!({ "name": "a", "mcVersion": "1.21.4", "worldUploadSessionId": session });
    assert_eq!(panel.no(&admin, "ServerService/CreateServer", empty).await, "invalid_argument");
    assert_eq!(panel.servers.list().unwrap().len(), 2, "what failed leaves no server");
}
