//! A whole panel to talk to as the web does.
#![allow(dead_code)]

use axum::Router;
use cubel::{
    accounts::Accounts,
    api, config,
    db::Db,
    engine::{Engine, Lines, Spec, State, Usage},
    install::Installer,
    servers::Servers,
    transfers::Transfers,
    versions::Versions,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::watch;

pub async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let service = router.into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });
    address
}

/// An engine that runs nothing: each container obeys the tests.
#[derive(Default)]
pub struct Fake(Mutex<HashMap<String, Container>>);

#[derive(Clone)]
struct Container {
    spec: Spec,
    lines: watch::Sender<(Vec<String>, Option<i64>)>,
}

impl Fake {
    fn get(&self, name: &str) -> anyhow::Result<Container> {
        self.0.lock().unwrap().get(name).cloned().ok_or_else(|| anyhow::anyhow!("there is no {name}"))
    }

    pub fn spec(&self, name: &str) -> Spec {
        self.get(name).unwrap().spec
    }

    pub fn says(&self, name: &str, line: &str) {
        self.get(name).unwrap().lines.send_modify(|state| state.0.push(line.into()));
    }

    pub fn ends(&self, name: &str, code: i64) {
        self.get(name).unwrap().lines.send_modify(|state| state.1 = Some(code));
    }
}

#[async_trait::async_trait]
impl Engine for Fake {
    async fn pull(&self, _: &str, _: &(dyn Fn(String) + Send + Sync)) -> anyhow::Result<()> {
        Ok(())
    }

    async fn run(&self, spec: &Spec) -> anyhow::Result<()> {
        let container = Container { spec: spec.clone(), lines: watch::Sender::default() };
        self.0.lock().unwrap().insert(spec.name.clone(), container);
        Ok(())
    }

    async fn state(&self, name: &str) -> anyhow::Result<Option<State>> {
        Ok(self.get(name).ok().map(|container| {
            let code = container.lines.borrow().1;
            State {
                running: code.is_none(),
                exit_code: code.unwrap_or_default(),
                out_of_memory: false,
                fingerprint: container.spec.fingerprint,
            }
        }))
    }

    async fn input(&self, name: &str, line: &str) -> anyhow::Result<()> {
        self.says(name, &format!("> {line}"));
        if line == "stop" {
            self.ends(name, 0);
        }
        Ok(())
    }

    async fn stop(&self, name: &str, _: Duration) -> anyhow::Result<()> {
        self.ends(name, 137);
        Ok(())
    }

    async fn remove(&self, name: &str) -> anyhow::Result<()> {
        self.0.lock().unwrap().remove(name);
        Ok(())
    }

    fn lines(&self, name: &str, _: u32) -> Lines {
        let Ok(container) = self.get(name) else { return futures_util::stream::empty().boxed() };
        let state = (container.lines.subscribe(), 0);
        let lines = futures_util::stream::unfold(state, async |(mut lines, mut next)| {
            let now = lines.wait_for(|(all, end)| all.len() > next || end.is_some()).await.ok()?;
            let line = now.0.get(next)?.clone();
            drop(now);
            next += 1;
            Some(((next as i64, line), (lines, next)))
        });
        lines.boxed()
    }

    async fn usage(&self, _: &str) -> anyhow::Result<Usage> {
        Ok(Usage { cpu_percent: 50.0, memory: 1 << 30 })
    }
}

pub struct Panel {
    pub url: String,
    pub accounts: Arc<Accounts>,
    pub engine: Arc<Fake>,
    pub servers: Arc<Servers>,
    pub folder: tempfile::TempDir,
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
        let engine = Arc::new(Fake::default());
        let folder = tempfile::tempdir().unwrap();
        let installer = Installer::new(engine.clone(), Arc::new(Versions::at(mojang).unwrap())).unwrap();
        let servers = Servers::new(accounts.clone(), engine.clone(), installer, folder.path().join("servers"));
        let transfers = Transfers::new(accounts.clone(), folder.path().join("transfers")).unwrap();
        let url = serve(api::router(&accounts, &servers, &transfers)).await;
        Self { url, accounts, engine, servers, folder }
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
