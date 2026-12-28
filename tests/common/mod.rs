//! A whole panel to talk to as the web does.
#![allow(dead_code)]

use axum::{Json, Router, routing::get};
use cubel::{
    accounts::Accounts,
    api::{self, Parts},
    catalog::Catalog,
    config,
    db::Db,
    discord::Discord,
    engine::{Engine, Lines, Spec, State, Usage},
    faces::Faces,
    install::Installer,
    modules::Modules,
    packs::Packs,
    proxy::Proxy,
    servers::Servers,
    support::{Journal, Support},
    tasks::Tasks,
    tls::Tls,
    transfers::Transfers,
    versions::Versions,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU16, Ordering::Relaxed},
    },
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

/// An engine that runs nothing: each container obeys the tests. Also the port
/// of the remote console, or 0.
#[derive(Default)]
pub struct Fake(Mutex<HashMap<String, Container>>, pub AtomicU16);

#[derive(Clone)]
struct Container {
    spec: Spec,
    lines: watch::Sender<(Vec<String>, Option<i64>)>,
    paused: Arc<AtomicBool>,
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
    async fn version(&self) -> anyhow::Result<String> {
        Ok("5.4.2".into())
    }

    async fn pull(&self, _: &str, _: &(dyn Fn(String) + Send + Sync)) -> anyhow::Result<()> {
        Ok(())
    }

    async fn run(&self, spec: &Spec) -> anyhow::Result<()> {
        let container = Container { spec: spec.clone(), lines: watch::Sender::default(), paused: Arc::default() };
        self.0.lock().unwrap().insert(spec.name.clone(), container);
        Ok(())
    }

    async fn state(&self, name: &str) -> anyhow::Result<Option<State>> {
        Ok(self.get(name).ok().map(|container| {
            let code = container.lines.borrow().1;
            State {
                running: code.is_none(),
                paused: container.paused.load(Relaxed),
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

    async fn exec(&self, name: &str, command: &[&str]) -> anyhow::Result<(i64, String)> {
        self.says(name, &format!("$ {}", command.last().unwrap()));
        Ok((0, "done".into()))
    }

    async fn stop(&self, name: &str, _: Duration) -> anyhow::Result<()> {
        // Slower than the servers.
        if name.starts_with("cubel-module-") {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        self.ends(name, 137);
        Ok(())
    }

    async fn pause(&self, name: &str) -> anyhow::Result<()> {
        anyhow::ensure!(!self.get(name)?.paused.swap(true, Relaxed), "it was frozen");
        Ok(())
    }

    async fn resume(&self, name: &str) -> anyhow::Result<()> {
        anyhow::ensure!(self.get(name)?.paused.swap(false, Relaxed), "it was not frozen");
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
            Some(((chrono::Utc::now().timestamp_millis(), line), (lines, next)))
        });
        lines.boxed()
    }

    async fn usage(&self, _: &str) -> anyhow::Result<Usage> {
        Ok(Usage { cpu_percent: 50.0, memory: 1 << 30, throttled_percent: 0.0 })
    }

    async fn port(&self, _: &str, _: u16) -> anyhow::Result<Option<u16>> {
        Ok(match self.1.load(Relaxed) {
            0 => None,
            port => Some(port),
        })
    }
}

pub struct Panel {
    pub url: String,
    pub accounts: Arc<Accounts>,
    pub engine: Arc<Fake>,
    pub servers: Arc<Servers>,
    pub folder: tempfile::TempDir,
    pub proxy: Arc<Proxy>,
    pub modules: Arc<Modules>,
    pub bot: Arc<Discord>,
}

pub const PASSWORD: &str = "correct horse";

impl Panel {
    pub async fn start() -> Self {
        Self::with(config::Accounts::default(), "http://127.0.0.1:1").await
    }

    pub async fn with(settings: config::Accounts, mojang: &str) -> Self {
        // Tests act as many visitors, each with the address they write.
        Self::build(settings, None, mojang, "http://127.0.0.1:1").await
    }

    pub async fn build(settings: config::Accounts, oidc: Option<config::Oidc>, mojang: &str, catalog: &str) -> Self {
        let accounts = Accounts::new(Db::in_memory().unwrap(), settings, oidc, true).unwrap();
        let engine = Arc::new(Fake::default());
        let folder = tempfile::tempdir().unwrap();
        let installer = Installer::new(engine.clone(), Arc::new(Versions::at(mojang).unwrap())).unwrap();
        let base = catalog;
        let catalog = Catalog::at(&format!("{catalog}/modrinth"), &format!("{catalog}/curseforge")).unwrap();
        let packs = Packs::new(accounts.clone(), catalog, folder.path().join("modpacks")).unwrap();
        let servers = Servers::new(accounts.clone(), engine.clone(), installer, packs, folder.path()).unwrap();
        let transfers = Transfers::new(accounts.clone(), folder.path().join("transfers")).unwrap();
        let tasks = Tasks::new(accounts.clone(), servers.clone()).unwrap();
        tasks.begin();
        let modules = Modules::new(&servers, folder.path()).unwrap();
        let bot = Discord::new(&servers, &format!("{base}/discord")).unwrap();
        let faces = Faces::new().unwrap();
        let journal = Journal::open(folder.path()).unwrap();
        let (sources, releases) = ([("Somebody", base)], format!("{base}/releases"));
        let support = Support::new(&servers, &transfers, journal, folder.path(), &sources, &releases).unwrap();
        let parts = Parts {
            accounts: accounts.clone(),
            servers: servers.clone(),
            tasks,
            transfers,
            modules: modules.clone(),
            faces,
            bot: bot.clone(),
            support,
            tls: Some(Tls::open(folder.path()).unwrap()),
        };
        let (web, proxy) = api::router(&parts, 8080);
        bot.begin();
        proxy.begin().await;
        modules.begin().await.unwrap();
        let url = serve(web).await;
        Self { url, accounts, engine, servers, folder, proxy, modules, bot }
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

/// A Mojang with one version, whose server is the word `game`.
pub async fn mojang() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let version = |id: &str| json!({ "id": id, "type": "release", "releaseTime": "", "url": format!("{url}/{id}") });
    let manifest = json!({ "latest": { "release": "1.21.4" }, "versions": [version("1.21.4"), version("1.0")] });
    let sha1 = "cda051c901386f0e24914b0eeb92ef4e380c159d";
    let detail = |sha1: &str| {
        json!({ "javaVersion": { "majorVersion": 16 },
            "downloads": { "server": { "url": format!("{url}/jar"), "sha1": sha1 } } })
    };
    let (good, bad) = (detail(sha1), detail("00"));
    let router = Router::new()
        .route("/", get(|| async { Json(manifest) }))
        .route("/1.21.4", get(|| async { Json(good) }))
        .route("/1.0", get(|| async { Json(bad) }))
        .route("/jar", get(|| async { "game" }));
    listener.set_nonblocking(true).unwrap();
    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    url
}

pub async fn create(panel: &Panel, token: &str, more: Value) -> String {
    let mut body = json!({ "name": "Survival", "mcVersion": "1.21.4", "acceptEula": true });
    body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    let answer = panel.ok(token, "ServerService/CreateServer", body).await;
    answer["server"]["id"].as_str().unwrap().to_owned()
}

pub async fn wait(panel: &Panel, token: &str, id: &str, status: &str) -> Value {
    let status = format!("SERVER_STATUS_{status}");
    for _ in 0..200 {
        let server = panel.ok(token, "ServerService/GetServer", json!({ "id": id })).await["server"].clone();
        if server["status"] == status {
            return server;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let logs = panel.ok(token, "ServerService/GetServerLogs", json!({ "id": id })).await;
    panic!("it never was {status}: {logs:#}");
}

pub async fn put(panel: &Panel, token: &str, id: &str, offset: usize, body: Vec<u8>) -> u16 {
    let request = reqwest::Client::new().put(format!("{}/api/v1/upload/{id}", panel.url)).bearer_auth(token);
    request.header("x-upload-offset", offset).body(body).send().await.unwrap().status().as_u16()
}

pub async fn upload(panel: &Panel, token: &str, name: &str, content: &[u8]) -> String {
    let body = json!({ "filename": name, "totalSize": content.len() });
    let id = panel.ok(token, "UploadService/InitUpload", body).await["sessionId"].as_str().unwrap().to_owned();
    assert_eq!(put(panel, token, &id, 0, content.to_vec()).await, 200);
    id
}
