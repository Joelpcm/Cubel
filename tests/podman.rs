//! Real servers in the Podman of this user. They download hundreds of
//! megabytes, so they only run when asked:
//!
//!     cargo test --test podman -- --ignored --nocapture
//!
//! `CUBEL_TEST` chooses some, such as `paper:1.21.11,modrinth:cobblemon-fabric`.

use cubel::{
    accounts::Accounts,
    backups::Order,
    catalog::Catalog,
    config,
    db::Db,
    engine::{self, Engine, Podman},
    install::Installer,
    meta::LOADERS,
    packs::Packs,
    proto::{
        BackupScope, ScheduleType, ScheduledTask, ScriptTaskConfig, Server, ServerStatus as Status, TaskTrigger,
        TaskType,
    },
    servers::Servers,
    tasks::Tasks,
    versions::Versions,
};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

const ALL: &str = "vanilla:1.21.11,vanilla:1.8.9,paper:1.21.11,folia:1.21.11,purpur:1.21.11,fabric:1.21.11,\
                   quilt:1.21.1,neoforge:1.21.1,neoforge:1.20.1,forge:1.21.1,forge:1.20.1,forge:1.12.2";

#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads and runs real servers"]
async fn real_servers_start_obey_and_stop() {
    let podman = Podman::connect(&engine::default_socket()).await.unwrap();
    let podman: Arc<dyn Engine> = Arc::new(podman);
    let folder = tempfile::tempdir_in(std::env::var("HOME").unwrap()).unwrap();
    let accounts = Accounts::new(Db::in_memory().unwrap(), config::Accounts::default(), None, false).unwrap();
    let installer = Installer::new(podman.clone(), Arc::new(Versions::new().unwrap())).unwrap();
    let packs = Packs::new(accounts.clone(), Catalog::new().unwrap(), folder.path().join("modpacks")).unwrap();
    let servers = Servers::new(accounts.clone(), podman, installer, packs, folder.path());
    let tasks = Tasks::new(accounts.clone(), servers.clone()).unwrap();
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
            tokio::time::sleep(Duration::from_secs(8)).await;
            let shown = servers.show(&servers.find(&id).unwrap());
            println!(
                "{one}: {:?}, Java {}, {} MB, {:.0} %, ping {} {}",
                began.elapsed(),
                shown.java_version,
                shown.memory_usage >> 20,
                shown.cpu_percent,
                shown.slp_available,
                shown.server_version
            );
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
            done = reached(Status::Stopped).await && shown.slp_available;
        }
        let (lines, _) = servers.console(&id, 0);
        let text: Vec<_> = lines.iter().map(|line| line.message.as_str()).collect();
        done = done
            && text.iter().any(|line| line.contains("players online"))
            && text.iter().any(|line| line.contains("Saved the "))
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
