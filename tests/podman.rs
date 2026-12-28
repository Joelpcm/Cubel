//! Real servers in the Podman of this user. They download hundreds of
//! megabytes, so they only run when asked:
//!
//!     cargo test --test podman -- --ignored --nocapture
//!
//! `CUBEL_TEST` chooses some, such as `paper:1.21.11,modrinth:cobblemon-fabric`.

use cubel::{
    accounts::Accounts,
    api::{self, Parts},
    backups::Order,
    catalog::Catalog,
    config,
    db::Db,
    discord::{DISCORD, Discord},
    engine::{self, Engine, Podman},
    faces::Faces,
    install::Installer,
    meta::LOADERS,
    modules::Modules,
    packs::Packs,
    proto::{
        BackupScope, ProxyListener, ScheduleType, ScheduledTask, ScriptTaskConfig, Server, ServerStatus as Status,
        TaskTrigger, TaskType,
    },
    proxy::Proxy,
    servers::Servers,
    support::{Journal, RELEASES, SOURCES, Support},
    tasks::Tasks,
    transfers::Transfers,
    versions::Versions,
    wire,
};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::io::AsyncWriteExt;

/// A panel in the Podman of this user, without its web.
async fn panel(folder: &std::path::Path) -> (Arc<Accounts>, Arc<Servers>, Arc<Tasks>) {
    let podman = Podman::connect(&engine::default_socket()).await.unwrap();
    let podman: Arc<dyn Engine> = Arc::new(podman);
    let accounts = Accounts::new(Db::in_memory().unwrap(), config::Accounts::default(), None, false).unwrap();
    let installer = Installer::new(podman.clone(), Arc::new(Versions::new().unwrap())).unwrap();
    let packs = Packs::new(accounts.clone(), Catalog::new().unwrap(), folder.join("modpacks")).unwrap();
    let servers = Servers::new(accounts.clone(), podman, installer, packs, folder).unwrap();
    let tasks = Tasks::new(accounts.clone(), servers.clone()).unwrap();
    (accounts, servers, tasks)
}

/// The rest of the panel.
fn whole(
    folder: &std::path::Path,
    accounts: &Arc<Accounts>,
    servers: &Arc<Servers>,
    tasks: &Arc<Tasks>,
) -> (axum::Router, Arc<Proxy>, Arc<Modules>) {
    let transfers = Transfers::new(accounts.clone(), folder.join("transfers")).unwrap();
    let journal = Journal::open(folder).unwrap();
    let parts = Parts {
        support: Support::new(servers, &transfers, journal, folder, SOURCES, RELEASES).unwrap(),
        accounts: accounts.clone(),
        servers: servers.clone(),
        tasks: tasks.clone(),
        transfers,
        modules: Modules::new(servers, folder).unwrap(),
        faces: Faces::new().unwrap(),
        bot: Discord::new(servers, DISCORD).unwrap(),
        tls: None,
    };
    let (web, proxy) = api::router(&parts, 8080);
    (web, proxy, parts.modules)
}

/// Somebody who enters an old version, and stays while this exists.
async fn enter(port: u16) -> tokio::task::JoinHandle<()> {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(&wire::Hello { protocol: 754, host: "a".into(), port, next: 2 }.write()).await.unwrap();
    stream.write_all(&wire::text_packet(0, "joel")).await.unwrap();
    tokio::spawn(async move {
        let _ = tokio::io::copy(&mut stream, &mut tokio::io::sink()).await;
    })
}

/// Somebody at 203.0.113.7 who joins as far as the server accepts them.
async fn join(port: u16) -> anyhow::Result<i32> {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
    let to = stream.peer_addr()?;
    stream.write_all(&wire::proxy_header(Some("203.0.113.7:4000".parse()?), to)).await?;
    stream.write_all(&wire::Hello { protocol: 774, host: "play.lan".into(), port, next: 2 }.write()).await?;
    let mut login = Vec::new();
    wire::write_text(&mut login, "joel");
    login.extend([7; 16]);
    stream.write_all(&wire::packet(0, &login)).await?;
    let mut client = wire::Client::new(stream);
    loop {
        let body = client.packet().await?;
        let mut reader = wire::Reader(&body);
        let id = reader.number()?;
        if id != 4 {
            return Ok(id);
        }
        // What the game says to a question that it does not know.
        let mut answer = Vec::new();
        wire::write_number(&mut answer, reader.number()?);
        answer.push(0);
        client.write_all(&wire::packet(2, &answer)).await?;
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads and runs real servers"]
async fn a_real_server_sleeps_and_wakes() {
    let folder = tempfile::tempdir_in(std::env::var("HOME").unwrap()).unwrap();
    let (_, servers, _) = panel(folder.path()).await;
    let proxy = Proxy::new(servers.clone(), 8080, axum::Router::new(), None);
    proxy
        .change(|routing| {
            routing.config.enabled = true;
            routing.listeners.push(ProxyListener {
                id: "a".into(),
                name: "a".into(),
                port: 25990,
                enabled: true,
                is_default: true,
                ingress_proxy_protocol: true,
                trusted_proxies: vec!["127.0.0.1".into()],
                ..Default::default()
            });
            Ok(())
        })
        .await
        .unwrap();
    let mut config = Server {
        name: "a".into(),
        port: 25999,
        memory: 3072,
        mc_version: "1.21.11".into(),
        proxy_hostnames: vec!["play.lan".into()],
        ..Default::default()
    };
    config.set_mod_loader(cubel::proto::ModLoader::Paper);
    let chosen = [
        ("eula", "true"),
        ("levelType", "flat"),
        ("viewDistance", "3"),
        ("onlineMode", "false"),
        ("enableWakeOnConnect", "true"),
        ("enableProxyProtocol", "true"),
        ("enableAutopause", "true"),
        ("autopauseTimeoutEst", "60"),
        ("autopauseTimeoutInit", "60"),
    ];
    let chosen = chosen.map(|(key, value)| (key.to_owned(), value.to_owned()));
    let id = servers.create(config, chosen.into()).unwrap().config.id;
    let said = |what: &str| servers.console(&id, 0).0.iter().filter(|line| line.message.contains(what)).count();
    let reached = async |wanted: Status| {
        for _ in 0..240 {
            if servers.status(&id) == wanted {
                return true;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        false
    };
    let test = async {
        let began = Instant::now();
        let first = join(25990).await;
        println!("it was started and let in, {:?}: {first:?}", began.elapsed());
        anyhow::ensure!(first? == 3, "3 begins to compress");
        tokio::time::sleep(Duration::from_secs(12)).await;
        println!("ping {}", servers.show(&servers.find(&id)?).slp_available);
        anyhow::ensure!(said("203.0.113.7") > 0, "it does not know who joins");
        anyhow::ensure!(reached(Status::Paused).await, "it was not frozen");
        println!("frozen after {:?}", began.elapsed());
        // More than what Paper waits before thinking that it hung.
        tokio::time::sleep(Duration::from_secs(80)).await;
        let began = Instant::now();
        anyhow::ensure!(join(25990).await? == 3, "it did not wake up");
        println!("awake in {:?}", began.elapsed());
        tokio::time::sleep(Duration::from_secs(12)).await;
        anyhow::ensure!(servers.status(&id) == Status::Running, "it died after waking up");
        anyhow::ensure!(reached(Status::Paused).await, "it was not frozen again");
        servers.stop(&id)?;
        anyhow::ensure!(reached(Status::Stopped).await && said("it did not stop when asked") == 0, "it did not stop");
        anyhow::Ok(())
    };
    let done = test.await;
    if done.is_err() {
        for line in servers.console(&id, 80).0 {
            println!("{}", line.message);
        }
        let _ = servers.stop(&id);
        reached(Status::Stopped).await;
    }
    servers.delete(&id).await.unwrap();
    done.unwrap();
}

const ALL: &str = "vanilla:1.21.11,vanilla:1.16.5,vanilla:1.8.9,paper:1.21.11,folia:1.21.11,purpur:1.21.11,fabric:1.21.11,\
                   quilt:1.21.1,neoforge:1.21.1,neoforge:1.20.1,forge:1.21.1,forge:1.20.1,forge:1.12.2";

#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads and runs real servers"]
async fn real_servers_start_obey_and_stop() {
    let folder = tempfile::tempdir_in(std::env::var("HOME").unwrap()).unwrap();
    let (accounts, servers, tasks) = panel(folder.path()).await;
    let (web, ..) = whole(folder.path(), &accounts, &servers, &tasks);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, web).await });
    let chosen = std::env::var("CUBEL_TEST").unwrap_or(ALL.into());
    let mut failed = Vec::new();
    for one in chosen.split(',') {
        let began = Instant::now();
        let (name, version) = one.split_once(':').unwrap();
        let mut config = Server { name: one.replace(':', " "), port: 25999, memory: 3072, ..Default::default() };
        if name == "modrinth" {
            let pack = servers.packs.find(one).await.unwrap();
            let version = servers.packs.choose(&pack.id, "").await.unwrap();
            println!("{} {}", pack.name, version.number);
            config = Server { modpack_id: pack.id, modpack_version_id: version.id, memory: 5120, ..config };
        } else {
            config.set_mod_loader(LOADERS.iter().find(|loader| loader.name == name).unwrap().loader);
            config.mc_version = version.into();
        }
        let chosen = HashMap::from([
            ("eula".into(), "true".into()),
            ("levelType".into(), "flat".into()),
            ("viewDistance".into(), "3".into()),
            ("onlineMode".into(), "false".into()),
        ]);
        let id = servers.create(config, chosen).unwrap().config.id;
        servers.start(&id).unwrap();
        let reached = async |wanted: Status| {
            for _ in 0..600 {
                let now = servers.status(&id);
                if now == wanted || now == Status::Error {
                    return now == wanted;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            false
        };
        let started = reached(Status::Running).await;
        let mut done = started;
        if started {
            tokio::time::sleep(Duration::from_secs(12)).await;
            let shown = servers.show(&servers.find(&id).unwrap());
            println!(
                "{one}: {:?}, Java {}, {} MB, {:.0} %, ping {} {}, {} TPS of {} ms, heap {:.0} MB",
                began.elapsed(),
                shown.java_version,
                shown.memory_usage,
                shown.cpu_percent,
                shown.slp_available,
                shown.server_version,
                shown.tps,
                shown.mspt,
                shown.heap_used_mb
            );
            let next: Vec<_> = servers.complete(&id, "time s").await.into_iter().map(|one| one.text).collect();
            println!("time s: {next:?}");
            if one == "vanilla:1.16.5" {
                let player = enter(25999).await;
                tokio::time::sleep(Duration::from_secs(5)).await;
                let post = async |method: &str, token: &str, body: serde_json::Value| {
                    let request = reqwest::Client::new().post(format!("{url}/cubel.v1.{method}"));
                    let answer = request.bearer_auth(token).json(&body).send().await.unwrap();
                    answer.json::<serde_json::Value>().await.unwrap()
                };
                let code = accounts.new_setup_code().unwrap().unwrap();
                let own = serde_json::json!({ "username": "joel", "password": "correct horse", "inviteCode": code });
                post("AuthService/Register", "", own.clone()).await;
                let token = post("AuthService/Login", "", own).await["token"].as_str().unwrap().to_owned();
                let ask = serde_json::json!({ "serverId": id });
                let list = post("PlayerService/ListPlayers", &token, ask.clone()).await;
                println!("{list:#}");
                assert!(list["players"][0]["stats"]["maxHealth"] == 20.0 && list["players"][0]["online"] == true);
                let kick = serde_json::json!({ "serverId": id, "name": "joel", "action": "PLAYER_ACTION_KICK" });
                println!("{}", post("PlayerService/RunPlayerAction", &token, kick).await);
                tokio::time::timeout(Duration::from_secs(5), player).await.unwrap().unwrap();
                tokio::time::sleep(Duration::from_secs(1)).await;
                let list = post("PlayerService/ListPlayers", &token, ask).await;
                assert!(
                    list["players"][0]["online"] != true && list["players"][0]["stats"]["health"] == 20.0,
                    "{list}"
                );
            }
            servers.command(&id, "list").await.unwrap();
            tokio::time::sleep(Duration::from_secs(2)).await;
            let order = Order { scope: BackupScope::World, ..Default::default() };
            let backup = servers.back_up(&id, order).await.unwrap();
            println!("{} {} KB, {:?}", backup.name, backup.size >> 10, backup.paths);
            std::fs::write(servers.home(&id).join("a.sh"), "echo \"$1 $(id -u) $(ls / | wc -l)\"; touch /etc/x")
                .unwrap();
            let script = ScheduledTask {
                name: "a".into(),
                server_id: id.clone(),
                task_type: TaskType::Script as i32,
                schedule: ScheduleType::Interval as i32,
                interval_secs: 9999,
                script_config: Some(ScriptTaskConfig { script_path: "a.sh".into(), args: vec!["hi".into()] }),
                ..Default::default()
            };
            let run = tasks.run(tasks.keep(script).unwrap(), TaskTrigger::Manual, None).unwrap();
            while tasks.running() > 0 {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let ended = accounts.db.with(|tx| cubel::tasks::execution(tx, &run.id)).unwrap();
            println!("script: {:?} {}{}", ended.status(), ended.output, ended.error);
            servers.stop(&id).unwrap();
            // The older ones do not list what comes after a word
            let old = ["vanilla:1.8.9", "forge:1.12.2"].contains(&one);
            done = reached(Status::Stopped).await
                && shown.slp_available
                && shown.agent_connected
                && (old || !next.is_empty());
        }
        let (lines, _) = servers.console(&id, 0);
        let text: Vec<_> = lines.iter().map(|line| line.message.as_str()).collect();
        done = done
            && text.iter().any(|line| line.contains("players online"))
            && (name == "folia" || text.iter().any(|line| line.contains("Saved the ")))
            && !text.iter().any(|line| line.contains("it did not stop when asked"));
        if !done {
            println!("{one} FAILED:\n{}", text[text.len().saturating_sub(40)..].join("\n"));
            failed.push(one.to_owned());
        }
        if servers.status(&id) != Status::Stopped {
            let _ = servers.stop(&id);
            reached(Status::Stopped).await;
        }
        servers.delete(&id).await.unwrap();
    }
    assert!(failed.is_empty(), "{failed:?}");
}

/// The programs that others publish may change: this says whether they still
/// work as the recipes think.
#[tokio::test]
#[ignore = "it needs Podman, Internet and some minutes"]
async fn the_modules_of_cubel_run() {
    let folder = tempfile::tempdir_in(std::env::var("HOME").unwrap()).unwrap();
    let (accounts, servers, tasks) = panel(folder.path()).await;
    let (_, proxy, modules) = whole(folder.path(), &accounts, &servers, &tasks);
    modules.begin().await.unwrap();
    let mut config =
        Server { name: "Casa".into(), port: 25999, memory: 3072, mc_version: "1.21.11".into(), ..Default::default() };
    config.set_mod_loader(cubel::proto::ModLoader::Paper);
    let chosen = [("eula", "true"), ("viewDistance", "3")].map(|(a, b)| (a.to_owned(), b.to_owned()));
    let server = servers.create(config, chosen.into()).unwrap().config.id;
    let new = |template: &str, env: &[(&str, &str)]| {
        let from = accounts.db.with(|tx| cubel::modules::template(tx, template)).unwrap();
        let module = cubel::proto::Module {
            name: from.name,
            server_id: server.clone(),
            template_id: from.id,
            ports: from.ports,
            env_overrides: env.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect(),
            ..Default::default()
        };
        modules.keep(module).unwrap().id
    };
    let says = async |id: &str, what: &str| {
        for _ in 0..240 {
            if modules.console(id, 0).iter().any(|line| line.message.contains(what)) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let lines: Vec<_> = modules.console(id, 60).into_iter().map(|line| line.message).collect();
        println!("it never said {what}:\n{}", lines.join("\n"));
        false
    };
    // Before the server has ever started: it installs what it needs.
    let geyser = new("builtin-geyser", &[]);
    modules.start(&geyser).unwrap();
    let mut good = says(&geyser, "Done (").await;
    servers.start(&server).unwrap();
    servers.reach(&server, &[Status::Running, Status::Error]).await;
    let (lines, _) = servers.console(&server, 0);
    let has = |what: &str| lines.iter().any(|line| line.message.to_lowercase().contains(what));
    println!("floodgate {}, via {}", has("enabling floodgate"), has("enabling viaversion"));
    good &= has("enabling floodgate") && has("enabling viaversion") && !has("floodgate has been disabled");
    let key = |path: std::path::PathBuf| std::fs::read(path).unwrap();
    let shared = key(servers.home(&server).join("plugins/floodgate/key.pem"));
    good &= shared == key(folder.path().join("modules").join(&geyser).join("key.pem"));
    tokio::time::sleep(Duration::from_secs(10)).await;
    let pings = proxy.count(&server).pings.load(std::sync::atomic::Ordering::Relaxed);
    println!(
        "Geyser asked the server {pings} times; {:?}",
        modules.show(&modules.find(&geyser).unwrap()).unwrap().problem
    );
    good &= pings > 0;

    let map = new("builtin-bluemap", &[]);
    modules.start(&map).unwrap();
    good &= says(&map, "WebServer started").await || says(&map, "WebServer bound").await;
    good &= says(&map, "Start updating 3 maps").await;
    let port = modules.find(&map).unwrap().ports[0].host_port;
    let page = reqwest::get(format!("http://127.0.0.1:{port}/settings.json")).await.unwrap().text().await.unwrap();
    println!("{}", page.chars().take(300).collect::<String>());
    good &= page.contains("the_nether");

    let tunnel = new("builtin-playit", &[("SECRET_KEY", "aabbcc")]);
    modules.start(&tunnel).unwrap();
    good &= says(&tunnel, "secret is no longer valid").await;
    for id in [&geyser, &map, &tunnel] {
        println!("{:?}", modules.show(&modules.find(id).unwrap()).unwrap().status());
        modules.delete(id).await.unwrap();
    }
    servers.stop(&server).unwrap();
    servers.reach(&server, &[Status::Stopped, Status::Error]).await;
    servers.delete(&server).await.unwrap();
    assert!(good);
}

fn jar(files: &[(&str, &str)]) -> Vec<u8> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, content) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// It breaks servers and looks at how they are repaired. What the loaders say
/// may change with their versions. `CUBEL_TEST=quilt` tries only that one.
#[tokio::test]
#[ignore = "it needs Podman, Internet and some minutes"]
async fn the_doctor_repairs() {
    use cubel::{doctor, proto::ModLoader as Loader};
    let folder = tempfile::tempdir_in(std::env::var("HOME").unwrap()).unwrap();
    let (accounts, servers, _) = panel(folder.path()).await;
    let mut wrong = Vec::new();
    for (loader, version) in [
        (Loader::Fabric, "1.21.11"),
        (Loader::Quilt, "1.21.1"),
        (Loader::Neoforge, "1.21.1"),
        (Loader::Forge, "1.20.1"),
    ] {
        if std::env::var("CUBEL_TEST").is_ok_and(|only| !loader.as_str_name().to_lowercase().ends_with(&only)) {
            continue;
        }
        let toml = |id: &str, language: &str, needed: &str, mark: &str| {
            let needs = match needed {
                "" => String::new(),
                other => format!(
                    "[[dependencies.{id}]]\nmodId=\"{other}\"\n{mark}\nversionRange=\"[1,)\"\nordering=\"NONE\"\nside=\"BOTH\"\n"
                ),
            };
            format!(
                "modLoader=\"{language}\"\nloaderVersion=\"[1,)\"\nlicense=\"x\"\n[[mods]]\nmodId=\"{id}\"\nversion=\"1\"\n{needs}"
            )
        };
        // One that needs another, and one that promises a class that it lacks.
        let (needs, fails) = match loader {
            Loader::Fabric | Loader::Quilt => (
                jar(&[(
                    "fabric.mod.json",
                    r#"{"schemaVersion":1,"id":"needer","version":"1.0.0","depends":{"cloth-config":"*"}}"#,
                )]),
                jar(&[(
                    "fabric.mod.json",
                    r#"{"schemaVersion":1,"id":"badmod","version":"1.0.0","entrypoints":{"main":["bad.Mod"]}}"#,
                )]),
            ),
            own => {
                let (file, mark) = if own == Loader::Forge {
                    ("META-INF/mods.toml", "mandatory=true")
                } else {
                    ("META-INF/neoforge.mods.toml", "type=\"required\"")
                };
                let needs = jar(&[(file, &toml("needer", "lowcodefml", "cloth_config", mark))]);
                (needs, jar(&[(file, &toml("badmod", "javafml", "not_published_anywhere", mark))]))
            }
        };
        let mut config =
            Server { name: "a".into(), port: 25999, memory: 3072, mc_version: version.into(), ..Default::default() };
        config.set_mod_loader(loader);
        let chosen = [("eula", "true"), ("levelType", "flat"), ("viewDistance", "3")];
        let id = servers.create(config, chosen.map(|(a, b)| (a.into(), b.into())).into()).unwrap().config.id;
        let mods = servers.home(&id).join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        // Until it works, or the Doctor says that it cannot.
        let settle = async |what: &str, good: bool| {
            servers.start(&id).unwrap();
            for _ in 0..300 {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let gave_up =
                    doctor::state(&accounts.db, &id).incident.is_some_and(|own| own.outcome == doctor::Outcome::GaveUp);
                if servers.status(&id) == Status::Running || (gave_up && servers.status(&id) == Status::Error) {
                    break;
                }
            }
            let mut said: Vec<_> = servers.console(&id, 0).0.into_iter().map(|line| line.message).collect();
            let files: Vec<_> = std::fs::read_dir(&mods).unwrap().flatten().map(|file| file.file_name()).collect();
            println!("{} {version}, {what}: {:?} {files:?}", loader.as_str_name(), servers.status(&id));
            said.iter().filter(|line| line.starts_with("Doctor")).for_each(|line| println!("    {line}"));
            let works = servers.status(&id) == Status::Running;
            if works != good {
                println!("{}", said.split_off(said.len().saturating_sub(60)).join("\n"));
            }
            servers.clear_console(&id);
            if works {
                servers.stop(&id).unwrap();
                servers.reach(&id, &[Status::Stopped, Status::Error]).await;
            }
            works == good
        };
        std::fs::write(mods.join("needer.jar"), needs).unwrap();
        let mut good = settle("needs another", true).await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        std::fs::write(mods.join("badmod.jar"), &fails).unwrap();
        good &= settle("a new one fails", true).await && mods.join("badmod.jar.disabled").exists();
        let undone = doctor::undo(&servers, &id).await.unwrap();
        good &= undone == ["badmod.jar is on"];
        good &= settle("the owner wants it", false).await;
        // Now it may have things in the world.
        accounts.db.with(|tx| tx.execute("DELETE FROM doctor", [])).unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(86_400);
        std::fs::File::options().write(true).open(mods.join("badmod.jar")).unwrap().set_modified(old).unwrap();
        good &= settle("an old one fails", false).await && mods.join("badmod.jar").exists();
        if !good {
            wrong.push(loader.as_str_name());
        }
        servers.delete(&id).await.unwrap();
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}
