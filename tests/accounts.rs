//! Accounts and permissions, through the API.

mod common;

use common::{PASSWORD, Panel};
use cubel::rpc::{RULES, Rule};
use serde_json::{Value, json};

fn permission(resource: &str, action: &str, object: &str) -> Value {
    let (resource, action) = (format!("RESOURCE_TYPE_{resource}"), format!("ACTION_TYPE_{action}"));
    json!({ "resource": resource, "action": action, "objectId": object })
}

#[tokio::test]
async fn strangers_only_reach_what_is_public() {
    let panel = Panel::start().await;
    let public: Vec<&str> = RULES
        .iter()
        .filter(|(_, rule)| *rule == Rule::Public)
        .map(|(path, _)| path.rsplit('/').next().unwrap())
        .collect();
    assert_eq!(public, ["GetAuthStatus", "Login", "Register", "GetOIDCLoginURL", "ValidateInvite", "UseRecoveryKey"]);
    for (path, rule) in RULES {
        let method = path.trim_start_matches("/cubel.v1.");
        for token in ["", "made-up", "cb_made-up"] {
            let (status, answer) = panel.call(token, method, json!({})).await;
            if *rule != Rule::Public {
                // Or it does not exist yet.
                assert!([401, 501].contains(&status), "{method}: {status} {answer}");
            }
        }
    }
}

#[tokio::test]
async fn the_first_account_rules_and_then_the_door_closes() {
    let panel = Panel::start().await;
    assert_eq!(panel.ok("", "AuthService/GetAuthStatus", json!({})).await["firstUserSetup"], true);
    // Whoever finds the panel first does not own it.
    let code = panel.accounts.new_setup_code().unwrap().unwrap();
    for (password, code, error) in [
        (PASSWORD, "", "permission_denied"),
        (PASSWORD, "AAAA", "permission_denied"),
        ("short", &code, "invalid_argument"),
    ] {
        let body = json!({ "username": "joel", "password": password, "inviteCode": code });
        assert_eq!(panel.no("", "AuthService/Register", body).await, error);
    }
    let admin = panel.admin().await;
    let me = panel.ok(&admin, "AuthService/GetCurrentUser", json!({})).await;
    assert_eq!(me["user"]["roles"], json!(["admin"]));
    assert_eq!(me["permissions"], json!([{ "objectId": "*" }]));
    assert!(panel.ok("", "AuthService/GetAuthStatus", json!({})).await["firstUserSetup"].is_null());

    let other = json!({ "username": "other", "password": PASSWORD });
    assert_eq!(panel.no("", "AuthService/Register", other.clone()).await, "permission_denied");
    panel.ok(&admin, "AuthService/UpdateAuthSettings", json!({ "allowRegistration": true })).await;
    let new = panel.ok("", "AuthService/Register", other.clone()).await;
    assert_eq!(new["user"]["roles"], json!(["user"]));
    assert_eq!(panel.no("", "AuthService/Register", other).await, "already_exists");

    // Turning passwords off would open the panel or close it for good.
    let off = json!({ "localAuthEnabled": false });
    assert_eq!(panel.no(&admin, "AuthService/UpdateAuthSettings", off).await, "failed_precondition");
}

#[tokio::test]
async fn sessions_end() {
    let panel = Panel::start().await;
    let first = panel.admin().await;
    let second = panel.login("JOEL").await;
    let change = |old: &str| json!({ "oldPassword": old, "newPassword": "battery staple" });
    assert_eq!(panel.no(&first, "AuthService/ChangePassword", change("wrong password")).await, "permission_denied");
    panel.ok(&first, "AuthService/ChangePassword", change(PASSWORD)).await;
    assert_eq!(panel.no(&second, "AuthService/GetCurrentUser", json!({})).await, "unauthenticated");
    panel.ok(&first, "AuthService/Logout", json!({})).await;
    assert_eq!(panel.no(&first, "AuthService/GetCurrentUser", json!({})).await, "unauthenticated");
    let old = json!({ "username": "joel", "password": PASSWORD });
    assert_eq!(panel.no("", "AuthService/Login", old).await, "unauthenticated");
}

#[tokio::test]
async fn guessing_is_slowed_down() {
    let panel = Panel::start().await;
    panel.admin().await;
    let guess = json!({ "username": "joel", "password": "wrong password" });
    for _ in 0..10 {
        assert_eq!(panel.call_from("10.0.0.9", "", "AuthService/Login", guess.clone()).await.0, 401);
    }
    assert_eq!(panel.call_from("10.0.0.9", "", "AuthService/Login", guess.clone()).await.0, 429);
    // What the visitor adds to the header does not make them another one.
    assert_eq!(panel.call_from("1.2.3.4, 10.0.0.9", "", "AuthService/Login", guess).await.0, 429);
    panel.login("joel").await;
}

#[tokio::test]
async fn nobody_gives_what_they_do_not_have() {
    let panel = Panel::start().await;
    let admin = panel.admin().await;
    let all = |resource: &str| ["READ", "CREATE", "UPDATE", "DELETE"].map(|action| permission(resource, action, ""));
    let powers = [all("USERS"), all("ROLES")].concat();
    panel.ok(&admin, "RoleService/CreateRole", json!({ "name": "helper", "permissions": powers })).await;
    let (helper, id) = panel.user(&admin, "helper", &["helper"]).await;
    let me = panel.ok(&admin, "AuthService/GetCurrentUser", json!({})).await["user"]["id"].clone();
    let role = panel.ok(&helper, "RoleService/ListRoles", json!({})).await["roles"].clone();
    let user_role = role.as_array().unwrap().iter().find(|role| role["name"] == "user").unwrap()["id"].clone();

    let everything = json!([permission("UNSPECIFIED", "UNSPECIFIED", "*")]);
    for (method, body) in [
        ("UserService/UpdateUser", json!({ "id": id, "roles": ["admin"] })),
        ("UserService/CreateUser", json!({ "username": "puppet", "password": PASSWORD, "roles": ["admin"] })),
        ("AuthService/CreateInvite", json!({ "roles": ["admin"] })),
        ("RoleService/CreateRole", json!({ "name": "boss", "permissions": everything })),
        ("RoleService/UpdatePermissions", json!({ "roleName": "helper", "permissions": everything })),
        // Nor do they touch somebody above them.
        ("UserService/UpdateUser", json!({ "id": me, "isActive": false })),
        ("UserService/DeleteUser", json!({ "id": me })),
        ("RoleService/UpdatePermissions", json!({ "roleName": "user", "permissions": [] })),
        ("RoleService/DeleteRole", json!({ "id": user_role })),
        ("AuthService/UpdateAuthSettings", json!({ "allowRegistration": true })),
    ] {
        assert_eq!(panel.no(&helper, method, body.clone()).await, "permission_denied", "{method} {body}");
    }
    // What failed left nothing behind.
    let users = panel.ok(&admin, "UserService/ListUsers", json!({})).await;
    assert_eq!(users["users"].as_array().unwrap().len(), 2);
    assert!(panel.ok(&admin, "AuthService/ListInvites", json!({})).await["invites"].is_null());
    // Their own are theirs to share.
    let body = json!({ "username": "another", "password": PASSWORD, "roles": ["helper"] });
    panel.ok(&helper, "UserService/CreateUser", body).await;
}

#[tokio::test]
async fn an_administrator_always_remains() {
    let panel = Panel::start().await;
    let admin = panel.admin().await;
    let me = panel.ok(&admin, "AuthService/GetCurrentUser", json!({})).await["user"]["id"].clone();
    for change in [json!({ "id": me, "isActive": false }), json!({ "id": me, "roles": ["user"] })] {
        assert_eq!(panel.no(&admin, "UserService/UpdateUser", change).await, "failed_precondition");
    }
    let nothing = json!({ "roleName": "ADMIN", "permissions": [] });
    assert_eq!(panel.no(&admin, "RoleService/UpdatePermissions", nothing).await, "permission_denied");

    let (second, id) = panel.user(&admin, "second", &["admin"]).await;
    panel.ok(&second, "UserService/UpdateUser", json!({ "id": me, "isActive": false })).await;
    assert_eq!(panel.no(&admin, "AuthService/GetCurrentUser", json!({})).await, "unauthenticated");
    assert_eq!(panel.no(&second, "UserService/DeleteUser", json!({ "id": id })).await, "failed_precondition");
    panel.ok(&second, "UserService/DeleteUser", json!({ "id": me })).await;
}

#[tokio::test]
async fn invitations_need_their_pin_and_run_out() {
    let panel = Panel::start().await;
    let admin = panel.admin().await;
    panel.ok(&admin, "RoleService/CreateRole", json!({ "name": "friend" })).await;
    let body = json!({ "description": "for friends", "roles": ["friend"], "pin": "2468", "maxUses": 1 });
    let invite = panel.ok(&admin, "AuthService/CreateInvite", body).await["invite"].clone();
    assert_eq!((&invite["hasPin"], &invite["roles"]), (&json!(true), &json!(["friend"])));
    let code = &invite["code"];
    let valid = panel.ok("", "AuthService/ValidateInvite", json!({ "code": code })).await;
    assert_eq!(valid, json!({ "valid": true, "requiresPin": true, "description": "for friends" }));

    let join = |name: &str, pin: Value| json!({ "username": name, "password": PASSWORD, "inviteCode": code, "invitePin": pin });
    assert_eq!(panel.no("", "AuthService/Register", join("ana", Value::Null)).await, "invalid_argument");
    assert_eq!(panel.no("", "AuthService/Register", join("ana", json!("1111"))).await, "permission_denied");
    // A name that is taken does not spend the invitation.
    assert_eq!(panel.no("", "AuthService/Register", join("joel", json!("2468"))).await, "already_exists");
    let (one, two) = tokio::join!(
        panel.call("", "AuthService/Register", join("ana", json!("2468"))),
        panel.call("", "AuthService/Register", join("eva", json!("2468"))),
    );
    let (joined, refused) = if one.0 == 200 { (one, two) } else { (two, one) };
    assert_eq!((joined.0, refused.0), (200, 404), "{refused:?}");
    assert_eq!(joined.1["user"]["roles"], json!(["friend"]));
    assert_eq!(panel.ok("", "AuthService/ValidateInvite", json!({ "code": code })).await, json!({}));
}

#[tokio::test]
async fn tokens_act_for_their_owner_but_make_no_others() {
    let panel = Panel::start().await;
    let admin = panel.admin().await;
    let made = panel.ok(&admin, "AuthService/CreateAPIToken", json!({ "name": "backups" })).await;
    let token = made["plaintextToken"].as_str().unwrap();
    assert!(token.starts_with("cb_"));
    panel.ok(token, "UserService/ListUsers", json!({})).await;
    let listed = panel.ok(&admin, "AuthService/ListAPITokens", json!({})).await;
    assert!(listed["apiTokens"][0]["lastUsedAt"].is_string());
    assert!(!listed.to_string().contains(token));

    for method in ["CreateAPIToken", "ListAPITokens", "DeleteAPIToken", "ChangePassword"] {
        assert_eq!(panel.no(token, &format!("AuthService/{method}"), json!({})).await, "permission_denied");
    }
    let (other, _) = panel.user(&admin, "other", &["admin"]).await;
    let gone = json!({ "id": made["apiToken"]["id"] });
    assert_eq!(panel.no(&other, "AuthService/DeleteAPIToken", gone.clone()).await, "not_found");
    panel.ok(&admin, "AuthService/DeleteAPIToken", gone).await;
    assert_eq!(panel.no(token, "UserService/ListUsers", json!({})).await, "unauthenticated");
}

#[tokio::test]
async fn visitors_only_look_and_only_when_allowed() {
    let panel = Panel::start().await;
    let admin = panel.admin().await;
    assert_eq!(panel.no("", "AuthService/GetCurrentUser", json!({})).await, "unauthenticated");
    panel.ok(&admin, "AuthService/UpdateAuthSettings", json!({ "anonymousAccess": true })).await;
    let visitor = panel.ok("", "AuthService/GetCurrentUser", json!({})).await;
    assert_eq!(visitor["user"]["roles"], json!(["anonymous"]));
    assert!(!visitor["permissions"].to_string().contains("FILES"));
    // Somebody whose session ended is not a visitor.
    assert_eq!(panel.no("made-up", "AuthService/GetCurrentUser", json!({})).await, "unauthenticated");
    assert_eq!(panel.no("", "UserService/ListUsers", json!({})).await, "permission_denied");
    assert_eq!(panel.no("", "AuthService/CreateAPIToken", json!({ "name": "x" })).await, "permission_denied");
    let more = json!({ "roleName": "anonymous", "permissions": [permission("SERVERS", "COMMAND", "")] });
    assert_eq!(panel.no(&admin, "RoleService/UpdatePermissions", more).await, "permission_denied");
}

#[tokio::test]
async fn the_recovery_key_works_once() {
    use std::os::unix::fs::PermissionsExt;
    let panel = Panel::start().await;
    let admin = panel.admin().await;
    let invite = panel.ok(&admin, "AuthService/CreateInvite", json!({})).await["invite"]["code"].clone();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recovery.key");
    std::fs::write(&path, "old").unwrap();
    panel.accounts.write_recovery_key(&path).unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    let key = json!({ "recoveryKey": std::fs::read_to_string(&path).unwrap() });
    assert_eq!(panel.no("", "AuthService/UseRecoveryKey", json!({ "recoveryKey": "old" })).await, "permission_denied");
    panel.ok("", "AuthService/UseRecoveryKey", key.clone()).await;
    assert_eq!(panel.no(&admin, "AuthService/GetCurrentUser", json!({})).await, "unauthenticated");
    // An invitation from before does not make an administrator.
    let old = json!({ "username": "guest", "password": PASSWORD, "inviteCode": invite });
    assert_eq!(panel.no("", "AuthService/Register", old).await, "permission_denied");
    panel.admin().await;
    assert_eq!(panel.no("", "AuthService/UseRecoveryKey", key).await, "permission_denied");
}

#[tokio::test]
async fn roles_can_be_renamed_and_keep_their_people() {
    let panel = Panel::start().await;
    let admin = panel.admin().await;
    let body = json!({ "name": "builder", "permissions": [permission("SERVERS", "READ", "abc")] });
    let role = panel.ok(&admin, "RoleService/CreateRole", body).await["role"].clone();
    let (builder, _) = panel.user(&admin, "builder", &["builder"]).await;
    let rename = |name: &str| json!({ "id": role["id"], "name": name });
    assert_eq!(panel.no(&admin, "RoleService/UpdateRole", rename("User")).await, "already_exists");
    panel.ok(&admin, "RoleService/UpdateRole", rename("mason")).await;
    let me = panel.ok(&builder, "AuthService/GetCurrentUser", json!({})).await;
    assert_eq!(me["user"]["roles"], json!(["mason"]));
    assert_eq!(me["permissions"], json!([permission("SERVERS", "READ", "abc")]));
    let matrix = panel.ok(&admin, "RoleService/GetPermissionMatrix", json!({})).await;
    assert_eq!(matrix["rolePermissions"]["mason"]["permissions"], me["permissions"]);
    panel.ok(&admin, "RoleService/DeleteRole", json!({ "id": role["id"] })).await;
    let me = panel.ok(&builder, "AuthService/GetCurrentUser", json!({})).await;
    assert!(me["user"]["roles"].is_null() && me["permissions"].is_null());
}
