//! Signing in through a made-up provider.

mod common;

use axum::{
    Form, Json, Router,
    http::HeaderMap,
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use common::{Panel, serve};
use cubel::config::{self, Oidc};
use openidconnect::{
    PrivateSigningKey,
    core::{CoreEdDsaPrivateSigningKey, CoreJwsSigningAlgorithm},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

/// What the provider says of the next person, and what it saw.
#[derive(Default)]
struct Provider {
    url: String,
    claims: Value,
    challenge: String,
}

type Shared = Arc<Mutex<Provider>>;

fn sign(claims: &Value) -> (String, Value) {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD as URL;
    // A new Ed25519 key each time, in the shape that the library reads.
    static KEY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let pem = KEY.get_or_init(|| {
        let mut der = hex::decode("302e020100300506032b657004220420").unwrap();
        der.extend(rand::random::<[u8; 32]>());
        format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", STANDARD.encode(der))
    });
    let key = CoreEdDsaPrivateSigningKey::from_ed25519_pem(pem, None).unwrap();
    let text = format!("{}.{}", URL.encode(br#"{"alg":"EdDSA"}"#), URL.encode(claims.to_string()));
    let signature = key.sign(&CoreJwsSigningAlgorithm::EdDsa, text.as_bytes()).unwrap();
    (format!("{text}.{}", URL.encode(signature)), serde_json::to_value(key.as_verification_key()).unwrap())
}

async fn provider() -> (String, Shared) {
    let shared = Shared::default();
    let (discovery, token, info) = (shared.clone(), shared.clone(), shared.clone());
    let router = Router::new()
        .route(
            "/.well-known/openid-configuration",
            get(async move || {
                let url = discovery.lock().unwrap().url.clone();
                Json(json!({
                    "issuer": url, "authorization_endpoint": format!("{url}/authorize"),
                    "token_endpoint": format!("{url}/token"), "jwks_uri": format!("{url}/keys"),
                    "userinfo_endpoint": format!("{url}/me"), "response_types_supported": ["code"],
                    "subject_types_supported": ["public"], "id_token_signing_alg_values_supported": ["EdDSA"],
                }))
            }),
        )
        .route("/keys", get(async || Json(json!({ "keys": [sign(&json!({})).1] }))))
        .route(
            "/token",
            post(async move |Form(form): Form<HashMap<String, String>>| {
                let provider = token.lock().unwrap();
                let verifier = cubel::crypto::sha256_hex(&form["code_verifier"]);
                let verifier = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(hex::decode(verifier).unwrap());
                assert_eq!(verifier, provider.challenge);
                Json(json!({ "access_token": "access", "token_type": "Bearer", "id_token": sign(&provider.claims).0 }))
            }),
        )
        .route(
            "/me",
            get(async move |headers: HeaderMap| {
                assert_eq!(headers["authorization"], "Bearer access");
                Json(json!({ "sub": info.lock().unwrap().claims["sub"], "groups": ["Bosses", "others"] }))
            }),
        );
    let url = serve(router).await;
    shared.lock().unwrap().url = url.clone();
    (url, shared)
}

fn param(url: &str, name: &str) -> String {
    let url = reqwest::Url::parse(url).unwrap();
    url.query_pairs().find(|(key, _)| key == name).unwrap().1.into_owned()
}

/// Sign in as the provider says, and where the browser ends.
async fn sign_in(panel: &Panel, provider: &Shared, change: Value) -> (u16, String) {
    let browser = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let left = browser.get(format!("{}/api/v1/auth/oidc/login", panel.url)).send().await.unwrap();
    let to = left.headers()["location"].to_str().unwrap().to_owned();
    let cookie = left.headers()["set-cookie"].to_str().unwrap().to_owned();
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Lax"));
    {
        let mut provider = provider.lock().unwrap();
        provider.challenge = param(&to, "code_challenge");
        let mut claims = json!({ "iss": provider.url, "aud": "cubel", "sub": "42", "nonce": param(&to, "nonce"),
            "iat": 1, "exp": 4102444800i64, "preferred_username": "ana", "email": "ana@example.com" });
        for (name, value) in change.as_object().unwrap() {
            claims[name] = value.clone();
        }
        provider.claims = claims;
    }
    let back = format!("{}/api/v1/auth/oidc/callback?code=x&state={}", panel.url, param(&to, "state"));
    let cookie = if change["other_browser"] == true { "" } else { cookie.split(';').next().unwrap() };
    let back = browser.get(back).header("cookie", cookie).send().await.unwrap();
    let to = back.headers().get("location").map(|to| to.to_str().unwrap().to_owned());
    (back.status().as_u16(), to.unwrap_or_default())
}

#[tokio::test]
async fn groups_of_the_provider_give_roles() {
    let (issuer, provider) = provider().await;
    let oidc = Oidc {
        issuer,
        client_id: "cubel".into(),
        client_secret: Some("secret".into()),
        redirect_url: "http://panel/api/v1/auth/oidc/callback".into(),
        role_claim: "groups".into(),
        role_mapping: HashMap::from([("bosses".into(), "admin".into())]),
        required: Some(("email".into(), vec!["ana@example.com".into()])),
        ..Default::default()
    };
    let panel = Panel::build(config::Accounts::default(), Some(oidc), "http://127.0.0.1:1", "http://127.0.0.1:1").await;
    let admin = panel.admin().await;
    let passwords_off = json!({ "localAuthEnabled": false });
    assert_eq!(panel.no(&admin, "AuthService/UpdateAuthSettings", passwords_off.clone()).await, "failed_precondition");

    let (_, to) = sign_in(&panel, &provider, json!({})).await;
    let token = to.strip_prefix("/login#token=").expect(&to);
    let me = panel.ok(token, "AuthService/GetCurrentUser", json!({})).await["user"].clone();
    assert_eq!((&me["username"], &me["roles"]), (&json!("ana"), &json!(["admin", "user"])));
    // The same person is the same account, whatever their name is now.
    sign_in(&panel, &provider, json!({ "preferred_username": "anna" })).await;
    assert_eq!(panel.ok(&admin, "UserService/ListUsers", json!({})).await["users"].as_array().unwrap().len(), 2);

    // Tokens for others, of others, old, or taken to another browser.
    for change in [
        json!({ "aud": "another" }),
        json!({ "iss": "http://another" }),
        json!({ "nonce": "another" }),
        json!({ "exp": 2 }),
    ] {
        assert_eq!(sign_in(&panel, &provider, change).await.1, "/login?error=sso_failed");
    }
    assert_eq!(sign_in(&panel, &provider, json!({ "other_browser": true })).await.0, 400);
    assert_eq!(sign_in(&panel, &provider, json!({ "email": "eva@example.com" })).await.1, "/login?error=access_denied");

    // Now somebody can get in without a password.
    panel.ok(&admin, "AuthService/UpdateAuthSettings", passwords_off).await;
    let old = json!({ "username": "joel", "password": common::PASSWORD });
    assert_eq!(panel.no("", "AuthService/Login", old).await, "failed_precondition");
    panel.ok(token, "UserService/UpdateUser", json!({ "id": me["id"], "isActive": false })).await;
    assert_eq!(sign_in(&panel, &provider, json!({})).await.1, "/login?error=access_denied");
}
