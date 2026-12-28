//! Modules: programs that go along with a server.

mod common;

use common::{Panel, create, mojang, wait};
use cubel::config;
use serde_json::{Value, json};
use std::time::Duration;

async fn become_status(panel: &Panel, token: &str, id: &str, status: &str) -> Value {
    for _ in 0..300 {
        let module = panel.ok(token, "ModuleService/GetModule", json!({ "id": id })).await["module"].clone();
        if module["status"] == format!("MODULE_STATUS_{status}") {
            return module;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let logs = panel.ok(token, "ModuleService/GetModuleLogs", json!({ "id": id })).await;
    panic!("it never was {status}: {logs:#}");
}

fn template() -> Value {
    json!({
        "name": "Voice", "dockerImage": "docker.io/me/voice:1", "requiresServer": true,
        "configFields": [
            { "env": "KEY", "type": "MODULE_CONFIG_FIELD_TYPE_PASSWORD", "required": true },
            { "env": "SIZE", "type": "MODULE_CONFIG_FIELD_TYPE_INT", "min": 1, "max": 9, "defaultValue": "3" }
        ],
        "defaultEnv": { "TARGET": "{{server.address}}:{{server.port}}", "NAME": "{{server.name}}" },
        "defaultVolumes": [{ "source": "{{server.data_path}}/voice", "target": "/data", "createDir": true }],
        "ports": [{ "name": "Voice", "containerPort": 9000, "protocol": "MODULE_PROTOCOL_UDP" }],
        "defaultAccessUrls": ["udp://{{module.ports.Voice.host_port}}"]
    })
}

#[tokio::test]
async fn a_module_goes_along_with_its_server() {
    let panel = Panel::with(config::Accounts::default(), &mojang().await).await;
    let admin = panel.admin().await;
    let server = create(&panel, &admin, json!({ "port": 25999 })).await;
    let made = panel.ok(&admin, "ModuleService/CreateModuleTemplate", template()).await["template"].clone();

    let new = |more: Value| {
        let mut body = json!({ "serverId": server, "templateId": made["id"], "autoStart": true,
            "followServerLifecycle": true, "envOverrides": { "KEY": "secret" } });
        body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        body
    };
    let bad = new(json!({ "envOverrides": { "SIZE": "10" } }));
    assert_eq!(panel.no(&admin, "ModuleService/CreateModule", bad).await, "invalid_argument");
    let port =
        json!([{ "name": "Voice", "containerPort": 9000, "hostPort": 25999, "protocol": "MODULE_PROTOCOL_TCP" }]);
    assert_eq!(panel.no(&admin, "ModuleService/CreateModule", new(json!({ "ports": port }))).await, "already_exists");
    let module = panel
        .ok(
            &admin,
            "ModuleService/CreateModule",
            new(json!({
                "eventHooks": [
                    { "event": "TRIGGERED_EVENT_TYPE_PLAYER_JOIN", "action": "MODULE_EVENT_ACTION_RCON",
                      "command": "tell {{.player}} hello from {{module.name}}" },
                    { "event": "TRIGGERED_EVENT_TYPE_PLAYER_JOIN", "action": "MODULE_EVENT_ACTION_EXEC",
                      "command": "never", "condition": "{{server.name}} == Other" }
                ]
            })),
        )
        .await["module"]
        .clone();
    let id = module["id"].as_str().unwrap().to_owned();
    assert_eq!(module["envOverrides"], json!({ "KEY": "••••••••", "SIZE": "3" }));
    let voice = module["ports"][0]["hostPort"].as_i64().unwrap();
    assert_eq!(module["addresses"], json!([format!("udp://{voice}")]));
    // Neither can a server take that port, nor one that looks for a free one.
    let more = json!({ "name": "B", "mcVersion": "1.21.4", "acceptEula": true, "port": voice,
        "additionalPorts": [{ "name": "a", "hostPort": voice, "containerPort": 1, "protocol": "MODULE_PROTOCOL_UDP" }] });
    assert!(
        ["already_exists", "invalid_argument"].contains(&&*panel.no(&admin, "ServerService/CreateServer", more).await)
    );

    // It starts and stops with the server.
    panel.ok(&admin, "ServerService/StartServer", json!({ "id": server })).await;
    become_status(&panel, &admin, &id, "RUNNING").await;
    let (name, own) = (format!("cubel-module-{id}"), format!("cubel-{server}"));
    let spec = panel.engine.spec(&name);
    assert!(spec.foreign && spec.environment.contains(&"TARGET=127.0.0.1:25565".to_owned()), "{spec:?}");
    assert!(
        spec.environment.contains(&"KEY=secret".to_owned()) && spec.environment.contains(&"NAME=Survival".to_owned())
    );
    assert!(spec.mounts[0].source.ends_with(format!("servers/{server}/voice")) && spec.mounts.len() == 1);
    assert!(spec.sees.iter().any(|port| port.container == 25565 && port.host != 25999), "it goes through the proxy");
    panel.engine.says(&own, "[10:00:00] [Server thread/INFO]: ana joined the game");
    let said = async |what: &str| {
        for _ in 0..100 {
            let logs = panel.ok(&admin, "ServerService/GetServerLogs", json!({ "id": server })).await;
            if logs.to_string().contains(what) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    };
    assert!(said("tell ana hello from Voice").await);
    let logs = panel.ok(&admin, "ModuleService/GetModuleLogs", json!({ "id": id })).await;
    assert!(!logs.to_string().contains("never"), "{logs}");

    // The password stays when the web sends what it shows.
    let change = json!({ "id": id, "name": "Voice 2", "envOverrides": { "KEY": "••••••••", "SIZE": "4" },
        "volumeOverrides": module["volumeOverrides"] });
    let changed = panel.ok(&admin, "ModuleService/UpdateModule", change).await["module"].clone();
    assert!(changed["restartNeeded"] == true && changed["envOverrides"]["SIZE"] == "4");
    assert_eq!(panel.modules.find(&id).unwrap().env_overrides["KEY"], "secret");

    wait(&panel, &admin, &server, "STARTING").await;
    panel.ok(&admin, "ServerService/StopServer", json!({ "id": server })).await;
    wait(&panel, &admin, &server, "STOPPED").await;
    become_status(&panel, &admin, &id, "STOPPED").await;
    let template = json!({ "id": made["id"] });
    assert_eq!(panel.no(&admin, "ModuleService/DeleteModuleTemplate", template.clone()).await, "failed_precondition");
    panel.ok(&admin, "ServerService/DeleteServer", json!({ "id": server })).await;
    for _ in 0..100 {
        if panel.modules.list().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panel.ok(&admin, "ModuleService/DeleteModuleTemplate", template).await;
}

#[tokio::test]
async fn a_module_comes_back_when_its_server_restarts() {
    let panel = Panel::with(config::Accounts::default(), &mojang().await).await;
    let admin = panel.admin().await;
    let server = create(&panel, &admin, json!({})).await;
    let made = panel.ok(&admin, "ModuleService/CreateModuleTemplate", template()).await["template"].clone();
    // It does not start by itself: somebody started it.
    let body = json!({ "serverId": server, "templateId": made["id"], "followServerLifecycle": true,
        "envOverrides": { "KEY": "secret" } });
    let module = panel.ok(&admin, "ModuleService/CreateModule", body).await["module"].clone();
    let id = module["id"].as_str().unwrap();
    panel.ok(&admin, "ServerService/StartServer", json!({ "id": server })).await;
    wait(&panel, &admin, &server, "STARTING").await;
    panel.ok(&admin, "ModuleService/StartModule", json!({ "id": id })).await;
    become_status(&panel, &admin, id, "RUNNING").await;
    panel.ok(&admin, "ServerService/RestartServer", json!({ "id": server })).await;
    // The server is back before the module has ended.
    become_status(&panel, &admin, id, "STOPPING").await;
    become_status(&panel, &admin, id, "RUNNING").await;
    // One that was off stays so.
    panel.ok(&admin, "ModuleService/StopModule", json!({ "id": id })).await;
    become_status(&panel, &admin, id, "STOPPED").await;
    panel.ok(&admin, "ServerService/RestartServer", json!({ "id": server })).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    become_status(&panel, &admin, id, "STOPPED").await;
}

#[tokio::test]
async fn a_module_does_not_give_more_permissions() {
    let panel = Panel::with(config::Accounts::default(), &mojang().await).await;
    let admin = panel.admin().await;
    let server = create(&panel, &admin, json!({})).await;
    let role = |name: &str, resources: &[&str]| {
        let permissions: Vec<_> = resources
            .iter()
            .map(|resource| json!({ "resource": format!("RESOURCE_TYPE_{resource}"), "action": "ACTION_TYPE_UNSPECIFIED", "objectId": "" }))
            .collect();
        json!({ "name": name, "permissions": permissions })
    };
    panel.ok(&admin, "RoleService/CreateRole", role("modules", &["MODULES", "MODULE_TEMPLATES"])).await;
    let (ana, _) = panel.user(&admin, "ana", &["modules"]).await;

    let mut outside = template();
    outside["defaultVolumes"] = json!([{ "source": "/etc", "target": "/data" }]);
    assert_eq!(panel.no(&ana, "ModuleService/CreateModuleTemplate", outside.clone()).await, "permission_denied");
    panel.ok(&admin, "ModuleService/CreateModuleTemplate", outside).await;
    let mut made = template();
    let id = panel.ok(&ana, "ModuleService/CreateModuleTemplate", made.clone()).await["template"]["id"].clone();
    let with = |more: Value| {
        let mut body = json!({ "serverId": server, "templateId": id });
        body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        body
    };
    // Files of the server, folders of the machine, and commands.
    let volume = |source: &str| json!({ "volumeOverrides": [{ "source": source, "target": "/data" }] });
    for more in [json!({}), volume("/etc"), volume("{{server.data_path}}")] {
        assert_eq!(panel.no(&ana, "ModuleService/CreateModule", with(more)).await, "permission_denied");
    }
    let mut commands = volume("{{module.data_path}}");
    commands["eventHooks"] = json!([{ "event": "TRIGGERED_EVENT_TYPE_PLAYER_JOIN",
        "action": "MODULE_EVENT_ACTION_RCON", "command": "op ana" }]);
    assert_eq!(panel.no(&ana, "ModuleService/CreateModule", with(commands)).await, "permission_denied");
    let own = panel.ok(&ana, "ModuleService/CreateModule", with(volume("{{module.data_path}}"))).await;
    // Without its key it does not start.
    let start = json!({ "id": own["module"]["id"] });
    assert_eq!(panel.no(&ana, "ModuleService/StartModule", start.clone()).await, "failed_precondition");

    let (bea, _) = panel.user(&admin, "bea", &[]).await;
    assert_eq!(panel.no(&bea, "ModuleService/StartModule", start).await, "permission_denied");
    made["dockerImage"] = json!("--privileged");
    assert_eq!(panel.no(&admin, "ModuleService/CreateModuleTemplate", made).await, "invalid_argument");
    let ours = json!({ "id": "builtin-geyser", "name": "Mine" });
    assert_eq!(panel.no(&admin, "ModuleService/UpdateModuleTemplate", ours).await, "failed_precondition");
}
