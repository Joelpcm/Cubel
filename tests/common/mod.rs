//! A whole panel to talk to as the web does.
#![allow(dead_code)]

use axum::Router;
use cubel::{accounts::Accounts, api, config, db::Db, versions::Versions};
use serde_json::{Value, json};
use std::{net::SocketAddr, sync::Arc};

pub async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let service = router.into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });
    address
}

pub struct Panel {
    pub url: String,
    pub accounts: Arc<Accounts>,
}

pub const PASSWORD: &str = "correct horse";

impl Panel {
    pub async fn start() -> Self {
        Self::with(config::Accounts::default(), "http://127.0.0.1:1").await
    }

    pub async fn with(settings: config::Accounts, mojang: &str) -> Self {
        // Tests act as many visitors, each with the address they write.
        Self::build(settings, None, mojang).await
    }

    pub async fn build(settings: config::Accounts, oidc: Option<config::Oidc>, mojang: &str) -> Self {
        let accounts = Accounts::new(Db::in_memory().unwrap(), settings, oidc, true).unwrap();
        let url = serve(api::router(&accounts, Versions::at(mojang).unwrap())).await;
        Self { url, accounts }
    }

    pub async fn call_from(&self, address: &str, token: &str, method: &str, body: Value) -> (u16, Value) {
        let request = reqwest::Client::new()
            .post(format!("{}/cubel.v1.{method}", self.url))
            .header("connect-protocol-version", "1")
            .header("x-forwarded-for", address)
            .json(&body);
        let request = if token.is_empty() { request } else { request.bearer_auth(token) };
        let answer = request.send().await.unwrap();
        (answer.status().as_u16(), answer.json().await.unwrap())
    }

    pub async fn call(&self, token: &str, method: &str, body: Value) -> (u16, Value) {
        self.call_from("192.168.1.2", token, method, body).await
    }

    pub async fn ok(&self, token: &str, method: &str, body: Value) -> Value {
        let (status, answer) = self.call(token, method, body).await;
        assert_eq!(status, 200, "{method}: {answer}");
        answer
    }

    /// The code of the error.
    pub async fn no(&self, token: &str, method: &str, body: Value) -> String {
        let (status, answer) = self.call(token, method, body).await;
        assert_ne!(status, 200, "{method}: {answer}");
        answer["code"].as_str().unwrap().to_owned()
    }

    pub async fn login(&self, name: &str) -> String {
        let answer = self.ok("", "AuthService/Login", json!({ "username": name, "password": PASSWORD })).await;
        answer["token"].as_str().unwrap().to_owned()
    }

    /// Create the first account and sign in.
    pub async fn admin(&self) -> String {
        let code = self.accounts.new_setup_code().unwrap().unwrap();
        let body = json!({ "username": "joel", "password": PASSWORD, "inviteCode": code.to_lowercase() });
        self.ok("", "AuthService/Register", body).await;
        self.login("joel").await
    }

    /// Create an account with these roles and sign in. Also its id.
    pub async fn user(&self, admin: &str, name: &str, roles: &[&str]) -> (String, String) {
        let body = json!({ "username": name, "password": PASSWORD, "roles": roles });
        let answer = self.ok(admin, "UserService/CreateUser", body).await;
        (self.login(name).await, answer["user"]["id"].as_str().unwrap().to_owned())
    }
}
