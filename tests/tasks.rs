//! Backups, tasks and what the panel does by itself.

mod common;

use axum::{Router, extract::State, http::HeaderMap, routing::post};
use common::{Panel, create, mojang, wait};
use cubel::proto::{TaskTrigger, TriggeredEventType as Kind};
use serde_json::{Value, json};
use std::time::Duration;

async fn panel() -> (Panel, String, String) {
    let panel = Panel::with(Default::default(), &mojang().await).await;
    let admin = panel.admin().await;
    let id = create(&panel, &admin, json!({})).await;
    (panel, admin, id)
}

/// Wait until nothing is being copied.
async fn copied(panel: &Panel, token: &str, id: &str) -> Value {
    for _ in 0..300 {
        let all = panel.ok(token, "BackupService/ListBackups", json!({ "serverId": id })).await;
        if all["operation"]["running"] != true {
            return all;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the backup does not end");
}

async fn ended(panel: &Panel, token: &str, task: &str) -> Value {
    for _ in 0..300 {
        let all = panel.ok(token, "TaskService/ListTaskExecutions", json!({ "taskId": task })).await;
        if let Some(last) = all["executions"].get(0).filter(|last| last["status"] != "EXECUTION_STATUS_RUNNING") {
            return last.clone();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the task does not end");
}

async fn task(panel: &Panel, token: &str, server: &str, more: Value) -> String {
    let mut body =
        json!({ "serverId": server, "name": "a", "schedule": "SCHEDULE_TYPE_CRON", "cronExpr": "0 5 * * *" });
    body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    panel.ok(token, "TaskService/CreateTask", body).await["task"]["id"].as_str().unwrap().to_owned()
}

/// Start a server and answer as the game does when it saves.
async fn run(panel: &Panel, token: &str, id: &str) -> String {
    panel.ok(token, "ServerService/StartServer", json!({ "id": id })).await;
    wait(panel, token, id, "STARTING").await;
    let name = format!("cubel-{id}");
    panel.engine.says(&name, "[10:00:00] [Server thread/INFO]: Done (5.1s)! For help, type \"help\"");
    wait(panel, token, id, "RUNNING").await;
    name
}

#[tokio::test(flavor = "multi_thread")]
async fn a_world_is_copied_while_it_runs_and_put_back() {
    let (panel, admin, id) = panel().await;
    let body = json!({ "serverId": id });
    let world = panel.servers.home(&id).join("world");
    panel.ok(&admin, "BackupService/CreateBackup", body.clone()).await;
    let all = copied(&panel, &admin, &id).await;
    assert_eq!(all["operation"]["error"], "there is no world yet");

    std::fs::create_dir_all(world.join("region")).unwrap();
    std::fs::write(world.join("level.dat"), "one").unwrap();
    std::fs::write(world.join("region/r.0.0.mca"), "one").unwrap();
    let name = run(&panel, &admin, &id).await;
    panel.ok(&admin, "BackupService/CreateBackup", body.clone()).await;
    assert_eq!(
        panel.no(&admin, "BackupService/CreateBackup", body.clone()).await,
        "failed_precondition",
        "one at a time"
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    panel.engine.says(&name, "[10:00:01] [Server thread/INFO]: Saved the game");
    let all = copied(&panel, &admin, &id).await;
    let first = all["backups"][0]["name"].as_str().unwrap().to_owned();
    assert_eq!(all["backups"][0]["scope"], "BACKUP_SCOPE_WORLD");
    tokio::time::sleep(Duration::from_millis(50)).await;
    let logs = panel.ok(&admin, "ServerService/GetServerLogs", json!({ "id": id })).await.to_string();
    let places = ["> save-off", "> save-all flush", "> save-on"].map(|line| logs.find(line).unwrap());
    assert!(places.is_sorted(), "it saves by itself again");

    let restore = json!({ "serverId": id, "name": first });
    assert_eq!(panel.no(&admin, "BackupService/RestoreBackup", restore.clone()).await, "failed_precondition");
    panel.ok(&admin, "ServerService/StopServer", json!({ "id": id })).await;
    wait(&panel, &admin, &id, "STOPPED").await;
    std::fs::write(world.join("level.dat"), "two").unwrap();
    std::fs::write(world.join("new"), "two").unwrap();
    panel.ok(&admin, "BackupService/RestoreBackup", restore).await;
    let all = copied(&panel, &admin, &id).await;
    assert_eq!(all["operation"]["error"], Value::Null, "{all}");
    assert_eq!(std::fs::read_to_string(world.join("level.dat")).unwrap(), "one");
    assert!(!world.join("new").exists(), "what was not in the copy goes away");
    assert_eq!(all["backups"][0]["reason"], "BACKUP_REASON_BEFORE_RESTORE");

    let download = json!({ "serverId": id, "name": all["backups"][0]["name"] });
    let offered = panel.ok(&admin, "BackupService/InitBackupDownload", download.clone()).await;
    let url = format!("{}/api/v1/download/{}", panel.url, offered["sessionId"].as_str().unwrap());
    let raw = reqwest::get(url).await.unwrap().bytes().await.unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(raw)).unwrap();
    assert!(zip.by_name("world/new").is_ok());
    let wrong = json!({ "serverId": id, "name": "../servers" });
    assert_eq!(panel.no(&admin, "BackupService/InitBackupDownload", wrong.clone()).await, "not_found");
    assert_eq!(panel.no(&admin, "BackupService/DeleteBackup", wrong).await, "not_found");
    panel.ok(&admin, "BackupService/DeleteBackup", download).await;
    assert_eq!(std::fs::read_dir(panel.servers.backups_of(&id)).unwrap().count(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_whole_server_goes_back_with_its_settings() {
    let (panel, admin, id) = panel().await;
    let home = panel.servers.home(&id);
    std::fs::write(home.join("a.txt"), "one").unwrap();
    let set = |value: &str| json!({ "serverId": id, "updates": { "motd": value } });
    panel.ok(&admin, "PropertiesService/UpdateServerProperties", set("old")).await;
    panel.ok(&admin, "BackupService/CreateBackup", json!({ "serverId": id, "scope": "BACKUP_SCOPE_FULL" })).await;
    let name = copied(&panel, &admin, &id).await["backups"][0]["name"].clone();
    panel.ok(&admin, "PropertiesService/UpdateServerProperties", set("new")).await;
    std::fs::write(home.join("a.txt"), "two").unwrap();
    std::fs::write(home.join("b.txt"), "two").unwrap();
    let restore = json!({ "serverId": id, "name": name, "skipSafetyBackup": true });
    panel.ok(&admin, "BackupService/RestoreBackup", restore).await;
    let all = copied(&panel, &admin, &id).await;
    assert_eq!(all["backups"].as_array().unwrap().len(), 1);
    assert_eq!(std::fs::read_to_string(home.join("a.txt")).unwrap(), "one");
    assert!(!home.join("b.txt").exists());
    assert_eq!(panel.servers.find(&id).unwrap().settings["motd"], "old");
}

#[tokio::test(flavor = "multi_thread")]
async fn tasks_run_and_keep_the_copies_that_they_should() {
    let (panel, admin, id) = panel().await;
    let home = panel.servers.home(&id);
    std::fs::create_dir_all(home.join("config")).unwrap();
    std::fs::write(home.join("config/a"), "a").unwrap();
    let copy = json!({ "taskType": "TASK_TYPE_BACKUP", "backupConfig": { "paths": ["config"], "maxBackups": 2 } });
    let copy = task(&panel, &admin, &id, copy).await;
    for _ in 0..3 {
        panel.ok(&admin, "TaskService/TriggerTask", json!({ "id": copy })).await;
        let last = ended(&panel, &admin, &copy).await;
        assert_eq!(last["status"], "EXECUTION_STATUS_COMPLETED", "{last}");
    }
    let all = copied(&panel, &admin, &id).await;
    assert_eq!(all["backups"].as_array().unwrap().len(), 2);
    assert_eq!(all["backups"][0]["taskId"], copy.as_str());

    let online =
        json!({ "taskType": "TASK_TYPE_COMMAND", "commandConfig": { "command": "say hi" }, "requireOnline": true });
    let online = task(&panel, &admin, &id, online).await;
    panel.ok(&admin, "TaskService/TriggerTask", json!({ "id": online })).await;
    assert_eq!(ended(&panel, &admin, &online).await["status"], "EXECUTION_STATUS_SKIPPED");

    std::fs::write(home.join("a.sh"), "echo hi").unwrap();
    let script = json!({ "taskType": "TASK_TYPE_SCRIPT", "scriptConfig": { "scriptPath": "a.sh", "args": ["x"] } });
    let script = task(&panel, &admin, &id, script).await;
    let begun = panel.ok(&admin, "TaskService/TriggerTask", json!({ "id": script })).await;
    let run = begun["execution"]["id"].clone();
    panel.ok(&admin, "TaskService/CancelExecution", json!({ "id": run })).await;
    let last = panel.ok(&admin, "TaskService/GetTaskExecution", json!({ "id": run })).await;
    assert_eq!(last["execution"]["status"], "EXECUTION_STATUS_CANCELLED");

    for wrong in [
        json!({ "name": "" }),
        json!({ "cronExpr": "never" }),
        json!({ "timezone": "Mars/Base" }),
        json!({ "schedule": "SCHEDULE_TYPE_INTERVAL", "intervalSecs": 1 }),
        json!({ "schedule": "SCHEDULE_TYPE_EVENT" }),
        json!({ "taskType": "TASK_TYPE_COMMAND", "commandConfig": {} }),
    ] {
        let mut body = json!({ "serverId": id, "name": "a", "schedule": "SCHEDULE_TYPE_CRON", "cronExpr": "0 5 * * *",
            "taskType": "TASK_TYPE_STOP" });
        body.as_object_mut().unwrap().extend(wrong.as_object().unwrap().clone());
        assert_eq!(panel.no(&admin, "TaskService/CreateTask", body).await, "invalid_argument", "{wrong}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_is_not_a_way_around_the_permissions() {
    let (panel, admin, id) = panel().await;
    let role = json!({ "name": "planner", "permissions": [{ "resource": "RESOURCE_TYPE_TASKS", "objectId": id }] });
    panel.ok(&admin, "RoleService/CreateRole", role).await;
    let (ana, _) = panel.user(&admin, "ana", &["planner"]).await;
    let command = json!({ "taskType": "TASK_TYPE_COMMAND", "commandConfig": { "command": "op ana" } });
    let own = task(&panel, &admin, &id, command.clone()).await;
    let mut body = json!({ "serverId": id, "name": "a", "schedule": "SCHEDULE_TYPE_CRON", "cronExpr": "0 5 * * *" });
    body.as_object_mut().unwrap().extend(command.as_object().unwrap().clone());
    assert_eq!(panel.no(&ana, "TaskService/CreateTask", body).await, "permission_denied");
    assert_eq!(panel.no(&ana, "TaskService/TriggerTask", json!({ "id": own })).await, "permission_denied");
    let other = create(&panel, &admin, json!({})).await;
    let far = task(&panel, &admin, &other, command).await;
    assert_eq!(panel.no(&ana, "TaskService/GetTask", json!({ "id": far })).await, "permission_denied");
    panel.ok(&ana, "TaskService/GetTask", json!({ "id": own })).await;
    assert_eq!(panel.no(&ana, "TaskService/GetTask", json!({ "id": "x" })).await, "not_found");
}

#[tokio::test(flavor = "multi_thread")]
async fn players_and_events_set_things_off() {
    let (panel, admin, id) = panel().await;
    let updates = json!({ "serverId": id, "updates": {
        "rconCmdsStartup": "say ready", "rconCmdsOnConnect": "say hi {{.player}}", "ops": "joel, ana" } });
    panel.ok(&admin, "PropertiesService/UpdateServerProperties", updates).await;
    std::fs::write(panel.servers.home(&id).join("ops.json"), "[{\"name\":\"Ana\"}]").unwrap();
    let warn = json!({ "taskType": "TASK_TYPE_COMMAND", "schedule": "SCHEDULE_TYPE_EVENT",
        "eventTriggers": [Kind::PlayerDeath as i32], "commandConfig": { "command": "say {{.detail}}" } });
    let warn = task(&panel, &admin, &id, warn).await;
    let name = run(&panel, &admin, &id).await;
    let game = "[10:00:00] [Server thread/INFO]: ";
    for line in ["bob joined the game", "bob fell from a high place", "zed fell from a high place", "<bob> joel died"] {
        panel.engine.says(&name, &format!("{game}{line}"));
    }
    let last = ended(&panel, &admin, &warn).await;
    assert_eq!(
        (&last["status"], &last["trigger"]),
        (&json!("EXECUTION_STATUS_COMPLETED"), &json!(TaskTrigger::Event.as_str_name()))
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    let logs = panel.ok(&admin, "ServerService/GetServerLogs", json!({ "id": id })).await.to_string();
    for wanted in ["> say ready", "> op joel", "> say hi bob", "> say bob fell from a high place"] {
        assert_eq!(logs.matches(wanted).count(), 1, "{wanted}: {logs}");
    }
    assert!(!logs.contains("> op ana") && !logs.contains("> say zed") && !logs.contains("> say joel"));
    let actions = panel.ok(&admin, "ServerService/GetServerActions", json!({ "id": id })).await;
    assert!(actions["actions"].as_array().unwrap().iter().any(|own| own["source"] == "task a"), "{actions}");
}

#[tokio::test(flavor = "multi_thread")]
async fn webhooks_never_reach_this_machine_nor_show_their_secrets() {
    let (panel, admin, id) = panel().await;
    let (seen, mut heard) = tokio::sync::mpsc::unbounded_channel::<HeaderMap>();
    let router = Router::new().route(
        "/",
        post(|State(seen): State<tokio::sync::mpsc::UnboundedSender<HeaderMap>>, headers: HeaderMap| async move {
            seen.send(headers).unwrap();
        }),
    );
    let url = common::serve(router.with_state(seen)).await;
    let hook = json!({ "taskType": "TASK_TYPE_WEBHOOK", "webhookConfig": { "url": url, "secret": "xyzzy42" } });
    let hook = task(&panel, &admin, &id, hook).await;
    panel.ok(&admin, "TaskService/TriggerTask", json!({ "id": hook })).await;
    let last = ended(&panel, &admin, &hook).await;
    assert_eq!(last["status"], "EXECUTION_STATUS_FAILED");
    assert!(last["error"].as_str().unwrap().contains("belongs to this machine"), "{last}");
    assert!(heard.try_recv().is_err());
    let role = json!({ "name": "reader", "permissions": [{ "resource": "RESOURCE_TYPE_TASKS", "action": "ACTION_TYPE_READ" }] });
    panel.ok(&admin, "RoleService/CreateRole", role).await;
    let (ana, _) = panel.user(&admin, "ana", &["reader"]).await;
    let shown = panel.ok(&ana, "TaskService/ListTasks", json!({ "serverId": id })).await.to_string();
    assert!(!shown.contains("xyzzy42") && !shown.contains(&url));
}
