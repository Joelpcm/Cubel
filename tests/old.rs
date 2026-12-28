//! What Cubel 0.0.x left, with the columns that its database had.

use cubel::{
    accounts::{self, Accounts},
    backups, config, crypto,
    db::Db,
    kept,
    old::{self, Old},
    proto::ModLoader,
    servers, tasks,
};
use std::{fs, io::Write, path::Path, sync::Arc};

const DATABASE: &str = r#"
CREATE TABLE users (id TEXT, username TEXT, email TEXT, password_hash TEXT, auth_provider TEXT, oidc_subject TEXT,
    oidc_issuer TEXT, is_active NUMERIC, last_login DATETIME, created_at DATETIME, updated_at DATETIME);
CREATE TABLE roles (id TEXT, name TEXT, description TEXT, is_system NUMERIC, is_default NUMERIC);
CREATE TABLE user_roles (id TEXT, user_id TEXT, role_name TEXT, source TEXT);
CREATE TABLE casbin_rule (id INTEGER, ptype TEXT, v0 TEXT, v1 TEXT, v2 TEXT, v3 TEXT);
CREATE TABLE servers (id TEXT, name TEXT, mod_loader TEXT, mc_version TEXT, port INTEGER, proxy_hostname TEXT,
    max_players INTEGER, memory INTEGER, docker_image TEXT, data_path TEXT, additional_ports TEXT, created_at DATETIME);
CREATE TABLE server_configs (id TEXT, server_id TEXT, difficulty TEXT, j_vm_opts TEXT, use_aikar_flags NUMERIC,
    eula TEXT, rcon_password TEXT, cf_api_key TEXT, modrinth_modpack TEXT);
CREATE TABLE indexed_modpacks (id TEXT, indexer_id TEXT, indexer TEXT, slug TEXT);
CREATE TABLE scheduled_tasks (id TEXT, server_id TEXT, name TEXT, task_type TEXT, status TEXT, schedule TEXT,
    cron_expr TEXT, timezone TEXT, config TEXT, timeout INTEGER);
CREATE TABLE modules (id TEXT, name TEXT);
INSERT INTO users VALUES ('u1', 'Joel', NULL, 'HASH', 'local', '', '', 1, NULL,
    '2026-12-28 14:06:34.754026903+00:00', '2026-12-28 14:06:34.754026903+00:00');
INSERT INTO users VALUES ('u2', 'ana', NULL, 'HASH', 'local', '', '', 1, NULL, '2026-12-28 14:06:34+00:00', NULL);
INSERT INTO roles VALUES ('r1', 'admin', '', 1, 0), ('r2', 'helper', 'Helps', 0, 1);
INSERT INTO user_roles VALUES ('a', 'u1', 'admin', 'local'), ('b', 'u2', 'helper', 'oidc');
INSERT INTO casbin_rule VALUES (1, 'p', 'admin', '*', '*', '*'), (2, 'p', 'helper', 'server_config', 'read', 's1'),
    (3, 'p', 'helper', 'gone', 'read', '*');
INSERT INTO servers VALUES
    ('s1', 'Pack', 'modrinth', '1.21.1', 25600, 'Pack.Example.com', 7, 512, 'java21', '/app/data/servers/pack_s1',
     '[{"name":"map","container_port":8100,"host_port":80},{"name":"voice","container_port":24454,"host_port":24454,"protocol":"udp"}]',
     '2026-12-28 14:06:34+00:00'),
    ('s2', 'Same port', 'paper', '1.21.1', 25600, '', 0, 2048, 'java21-graalvm', '/app/data/servers/other_s2', NULL, NULL);
INSERT INTO server_configs VALUES
    ('global-settings', 'global-settings', 'easy', NULL, NULL, 'TRUE', 'secret', 'the-key', NULL),
    ('c1', 's1', 'hard', '-Da=b', 1, 'TRUE', 'secret', NULL, 'PROJECT');
INSERT INTO indexed_modpacks VALUES ('modrinth-PROJECT', 'PROJECT', 'modrinth', 'a-pack');
INSERT INTO scheduled_tasks VALUES
    ('t1', 's1', 'hello', 'command', 'enabled', 'cron', '0 5 * * *', 'Europe/Madrid', '{"command":"say hi"}', 300),
    ('t2', 's1', 'empty', 'command', 'enabled', 'cron', '0 5 * * *', 'UTC', '{}', 300);
INSERT INTO modules VALUES ('m1', 'Bedrock');
"#;

fn write(path: impl AsRef<Path>, content: &str) {
    fs::create_dir_all(path.as_ref().parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn left(folder: &Path) {
    let hash = bcrypt::hash("oldpass1", 4).unwrap();
    fs::create_dir_all(folder.join("data")).unwrap();
    let database = rusqlite::Connection::open(folder.join("data/cubel.db")).unwrap();
    database.execute_batch(&DATABASE.replace("HASH", &hash)).unwrap();
    let home = folder.join("data/servers/pack_s1");
    write(home.join("eula.txt"), "#\neula=true\n");
    write(home.join("world/level.dat"), "x");
    write(home.join("mods/a.jar"), "a");
    write(home.join("fabric-server-mc.1.21.1-loader.0.16.10-launcher.1.0.1.jar"), "");
    write(home.join(".cubel/kept-settings.json"), r#"[{"file":"config/a.json","key":"b","value":"1"}]"#);
    let manifest = r#"{"files":["mods/a.jar","../../cubel.db"],"projectSlug":"a-pack","versionId":"V1"}"#;
    write(home.join(".modrinth-modpack-manifest.json"), manifest);
    std::os::unix::fs::symlink("/etc/passwd", home.join("link")).unwrap();
    fs::create_dir_all(folder.join("backups/pack_s1")).unwrap();
    let mut zip = zip::ZipWriter::new(fs::File::create(folder.join("backups/pack_s1/old.zip")).unwrap());
    zip.add_directory("world/", zip::write::SimpleFileOptions::default()).unwrap();
    zip.start_file("world/level.dat", zip::write::SimpleFileOptions::default()).unwrap();
    zip.write_all(b"x").unwrap();
    zip.set_comment(r#"{"scope":"world","reason":"scheduled"}"#).unwrap();
    zip.finish().unwrap();
}

fn panel(data: &Path) -> Arc<Accounts> {
    let db = Db::open(&data.join("panel.db")).unwrap();
    Accounts::new(db, config::Accounts::default(), None, false).unwrap()
}

#[tokio::test]
async fn brings_what_the_old_one_had() {
    let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    left(from.path());
    let accounts = panel(to.path());
    let place = |take| Old { data: from.path().join("data"), backups: Some(from.path().join("backups")), take };
    let report = old::import(&place(false), &accounts, to.path()).await.unwrap();
    assert_eq!((report.accounts, report.servers.len(), report.tasks, report.backups), (2, 2, 1, 1));
    for what in ["port 25600", "port 80", "task empty", "module Bedrock", "Same port: its files"] {
        assert!(report.notes.iter().any(|note| note.contains(what)), "{what}: {:?}", report.notes);
    }

    let (users, hash, records, backups, tasks, kept, defaults) = accounts
        .db
        .with(|tx| {
            let hash: String = tx.query_row("SELECT password_hash FROM users LIMIT 1", [], |row| row.get(0))?;
            cubel::connect::Result::Ok((
                accounts::list_users(tx)?,
                hash,
                servers::list(tx)?,
                backups::list(tx, "s1")?,
                tasks::list(tx, "s1")?,
                kept::list(tx, "s1")?,
                servers::defaults(tx)?,
            ))
        })
        .unwrap();
    assert!(crypto::verify_password("oldpass1".into(), Some(hash.clone())).await.unwrap());
    assert!(!crypto::verify_password("oldpass2".into(), Some(hash)).await.unwrap());
    let ana = users.iter().find(|user| user.username == "ana").unwrap();
    assert_eq!(ana.roles, ["helper"]);
    let allowed = accounts.db.with(|tx| accounts::user_permissions(tx, &ana.id)).unwrap();
    assert_eq!(allowed.len(), 1);
    assert_eq!(allowed[0].object_id, "s1");

    let own = &records[0];
    assert_eq!(own.config.mod_loader(), ModLoader::Fabric);
    assert_eq!((own.config.memory, own.config.port, own.config.max_players), (1024, 25600, 7));
    assert_eq!(own.config.proxy_hostnames, ["pack.example.com"]);
    assert_eq!(own.config.additional_ports.len(), 1);
    assert_eq!(own.config.modpack_id, "modrinth:PROJECT");
    let pack = own.pack.as_ref().unwrap();
    assert_eq!((pack.version.as_str(), pack.files.len()), ("V1", 1), "a path that leaves the server is ignored");
    for (key, value) in [
        ("difficulty", "hard"),
        ("jvmOpts", "-Da=b"),
        ("useAikarFlags", "true"),
        ("loaderVersion", "0.16.10"),
        ("eula", "true"),
    ] {
        assert_eq!(own.settings.get(key).map(String::as_str), Some(value), "{key}");
    }
    assert_ne!(records[1].config.port, 25600);
    assert_eq!(records[1].config.docker_image, "");
    assert_eq!(records[1].settings["eula"], "false");
    assert_eq!(defaults["cfApiKey"], "the-key");
    assert!(!defaults.contains_key("eula"));
    assert_eq!(backups[0].paths, ["world"]);
    assert_eq!((tasks[0].name.as_str(), kept.len()), ("hello", 1));
    assert!(tasks[0].next_run.is_some());
    assert!(to.path().join("servers/s1/world/level.dat").is_file());
    assert!(to.path().join("backups/s1/old.zip").is_file());
    assert!(fs::symlink_metadata(to.path().join("servers/s1/link")).is_err());
    assert!(from.path().join("data/servers/pack_s1/world/level.dat").is_file(), "the old one stays");
    assert!(old::import(&place(false), &accounts, to.path()).await.is_err(), "only once");
}

#[tokio::test]
async fn what_fails_leaves_everything_where_it_was() {
    let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    left(from.path());
    let database = rusqlite::Connection::open(from.path().join("data/cubel.db")).unwrap();
    database.execute("UPDATE servers SET id = '../s2' WHERE id = 's2'", []).unwrap();
    let accounts = panel(to.path());
    let place = Old { data: from.path().join("data"), backups: Some(from.path().join("backups")), take: true };
    assert!(old::import(&place, &accounts, to.path()).await.is_err());
    assert!(from.path().join("data/servers/pack_s1/world/level.dat").is_file());
    assert!(from.path().join("backups/pack_s1/old.zip").is_file());
    assert!(!to.path().join("servers/s1").exists());
    assert!(!accounts.db.with(accounts::has_users).unwrap());
}
