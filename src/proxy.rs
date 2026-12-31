//! The proxy: one port for many servers, told apart by the address that each
//! player wrote. It wakes those that sleep and serves web pages by name.

use crate::{
    connect::{Code, Error, Result},
    db::now,
    modules::Modules,
    proto::{NetworkPort, ProxyListener, Server, ServerActionKind, ServerStatus as Status},
    routing::{self, Routing, is_page, page_names, tidy},
    servers::{self, DOWN, Record, Servers},
    settings::{Settings, flag, text},
    tls::{self, Stream, Tls},
    way::{Door, Way},
    wire::{self, Client, Hello, Kind, Reader},
};
use anyhow::{Context, ensure};
use axum::{Router, extract::ConnectInfo, serve::IncomingStream};
use base64::Engine as _;
use ipnet::IpNet;
use parking_lot::Mutex;
use rusqlite::Transaction;
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::{BTreeMap, HashMap},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        Arc, OnceLock, Weak,
        atomic::{
            AtomicI32, AtomicI64,
            Ordering::{Relaxed, SeqCst},
        },
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{Semaphore, mpsc},
    task::JoinHandle,
    time::timeout,
};

/// To say what it wants.
const PATIENCE: Duration = Duration::from_secs(10);
/// For a server to start.
const WAIT: Duration = Duration::from_secs(900);
/// Games before 1.13 leave by themselves after 30 seconds without news.
const WAIT_OLD: Duration = Duration::from_secs(22);
const BEAT: Duration = Duration::from_secs(8);
const ASKS_WHILE_JOINING: i32 = 393;
const MOST_CONNECTIONS: usize = 4096;
const MOST_FROM_ONE: usize = 128;
const MOST_WAITING: i64 = 200;
const MOST_ICON: u64 = 256 << 10;
const TRY_AGAIN: Duration = Duration::from_secs(30);
const PUBLIC: &str = "https://checkip.amazonaws.com";
const LOOK_PUBLIC: Duration = Duration::from_secs(3600);

/// What went through the proxy to a server since the panel started.
#[derive(Default)]
pub struct Count {
    pub active: AtomicI64,
    pub total: AtomicI64,
    pub to_server: AtomicI64,
    pub to_client: AtomicI64,
    pub protocol: AtomicI32,
    pub logins: AtomicI64,
    pub pings: AtomicI64,
    pub wakes: AtomicI64,
    pub waiting: AtomicI64,
}

/// Adds one while it exists.
struct Held<'a>(&'a AtomicI64);

impl<'a> Held<'a> {
    fn new(count: &'a AtomicI64) -> Self {
        count.fetch_add(1, SeqCst);
        Self(count)
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
    }
}

struct Open {
    port: i32,
    task: JoinHandle<()>,
}

/// Where the connections to a port go.
#[derive(Clone)]
enum To {
    /// To the server whose address the player wrote.
    Listener(String),
    Server(String),
}

/// A connection for the web of the panel.
type Visit = (Guest, SocketAddr);
/// Somebody who wants a web page.
type Guest = Client<Stream<Client>>;

pub struct Proxy {
    servers: Arc<Servers>,
    /// The port of the web of the panel.
    pub panel: u16,
    visits: mpsc::Sender<Visit>,
    tls: Option<Arc<Tls>>,
    open: Mutex<HashMap<String, Open>>,
    failed: Mutex<HashMap<String, String>>,
    gates: tokio::sync::Mutex<HashMap<String, u16>>,
    modules: OnceLock<Weak<Modules>>,
    from: Arc<Mutex<HashMap<IpAddr, usize>>>,
    changing: tokio::sync::Mutex<()>,
    public: tokio::sync::Mutex<Option<(Instant, String)>>,
    way: Way,
}

fn wrong(what: impl Into<String>) -> Error {
    Error::new(Code::InvalidArgument, what)
}

async fn bind(port: i32) -> Result<TcpListener> {
    let port = u16::try_from(port).map_err(|_| wrong("the ports go from 1 to 65535"))?;
    let both = TcpListener::bind((Ipv6Addr::UNSPECIFIED, port)).await;
    let opened = match both {
        // Some machines have no IPv6.
        Err(error) if error.kind() != std::io::ErrorKind::AddrInUse => {
            TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await
        }
        other => other,
    };
    opened.map_err(|error| {
        let why = match error.kind() {
            std::io::ErrorKind::AddrInUse => "another program uses it".to_owned(),
            std::io::ErrorKind::PermissionDenied => format!(
                "the system keeps the ports below 1024 for root. To allow it: \
                 sysctl net.ipv4.ip_unprivileged_port_start={port}"
            ),
            _ => error.to_string(),
        };
        Error::new(Code::FailedPrecondition, format!("could not open the port {port}: {why}"))
    })
}

impl Proxy {
    /// Also serves the web of the panel in the names that it has.
    pub fn new(servers: Arc<Servers>, panel: u16, web: Router, tls: Option<Arc<Tls>>) -> Arc<Self> {
        let (visits, arrivals) = mpsc::channel(64);
        let web = web.layer(axum::middleware::map_request(from_proxy));
        let web = web.into_make_service_with_connect_info::<Visitor>();
        tokio::spawn(async move {
            let _ = axum::serve(Arrivals(arrivals), web).await;
        });
        Arc::new(Self {
            servers,
            panel,
            visits,
            tls,
            open: Mutex::default(),
            failed: Mutex::default(),
            gates: Default::default(),
            modules: OnceLock::new(),
            from: Arc::default(),
            changing: Default::default(),
            public: Default::default(),
            way: Way::default(),
        })
    }

    /// To serve also the web pages of the modules.
    pub fn meet(&self, modules: &Arc<Modules>) {
        let _ = self.modules.set(Arc::downgrade(modules));
    }

    /// Open the ports, and keep trying those that could not be.
    pub async fn begin(self: &Arc<Self>) {
        self.open_all(true).await;
        let proxy = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(TRY_AGAIN).await;
                let Some(proxy) = proxy.upgrade() else { return };
                if !proxy.failed.lock().is_empty() {
                    proxy.open_all(false).await;
                }
            }
        });
    }

    async fn open_all(self: &Arc<Self>, say: bool) {
        let _changing = self.changing.lock().await;
        let routing = self.servers.routing();
        self.failed.lock().clear();
        for listener in wanted(&routing) {
            if self.open.lock().contains_key(&listener.id) {
                continue;
            }
            match bind(listener.port).await {
                Ok(socket) => self.listen(listener, socket),
                Err(error) => {
                    if say {
                        tracing::warn!("proxy: {}", error.message);
                    }
                    self.failed.lock().insert(listener.id.clone(), error.message);
                }
            }
        }
    }

    fn listen(self: &Arc<Self>, listener: &ProxyListener, socket: TcpListener) {
        tracing::info!("the proxy listens on the port {}", listener.port);
        let task = tokio::spawn(self.clone().accept(To::Listener(listener.id.clone()), socket));
        self.open.lock().insert(listener.id.clone(), Open { port: listener.port, task });
    }

    /// A port that only this machine can reach and always leads to one server,
    /// waking it, whatever address the player wrote. For its modules.
    pub async fn gate(self: &Arc<Self>, server: &str) -> Result<u16> {
        let mut gates = self.gates.lock().await;
        if let Some(port) = gates.get(server) {
            return Ok(*port);
        }
        // The same as before: a module may have gone on without the panel.
        let key = format!("gate.{server}");
        let db = &self.servers.accounts.db;
        let before = db.with(|tx| crate::db::setting(tx, &key))?.and_then(|port| port.parse().ok()).unwrap_or(0);
        let socket = match TcpListener::bind((Ipv4Addr::LOCALHOST, before)).await {
            Err(_) if before != 0 => TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await,
            opened => opened,
        };
        let socket = socket.map_err(Error::internal)?;
        let port = socket.local_addr().map_err(Error::internal)?.port();
        db.with(|tx| crate::db::set_setting(tx, &key, &port.to_string()))?;
        gates.insert(server.to_owned(), port);
        tokio::spawn(self.clone().accept(To::Server(server.to_owned()), socket));
        Ok(port)
    }

    pub fn is_open(&self, listener: &str) -> bool {
        self.open.lock().contains_key(listener)
    }

    pub fn failure(&self, listener: &str) -> String {
        self.failed.lock().get(listener).cloned().unwrap_or_default()
    }

    pub fn count(&self, server: &str) -> Arc<Count> {
        self.servers.live(server).count.clone()
    }

    pub fn waiting(&self) -> HashMap<String, i32> {
        let all = self.servers.list().unwrap_or_default().into_iter().map(|record| record.config.id);
        let waiting = all.map(|id| (self.count(&id).waiting.load(Relaxed) as i32, id));
        waiting.filter(|(count, _)| *count > 0).map(|(count, id)| (id, count)).collect()
    }

    /// The same if it was already asked for.
    pub fn known_public_ip(&self) -> String {
        self.public.try_lock().ok().and_then(|known| known.clone()).map(|(_, ip)| ip).unwrap_or_default()
    }

    /// The address of the house seen from the Internet. Only its router knows
    /// it, so it asks a service that repeats the address of who asks.
    pub async fn public_ip(&self) -> String {
        let mut known = self.public.lock().await;
        if known.as_ref().is_none_or(|(at, _)| at.elapsed() > LOOK_PUBLIC) {
            let asked = async {
                let client = reqwest::Client::builder().timeout(Duration::from_secs(4)).build()?;
                let answer = client.get(PUBLIC).send().await?.error_for_status()?.text().await?;
                anyhow::Ok(answer.trim().parse::<IpAddr>()?.to_string())
            };
            let found = asked.await.unwrap_or_else(|error| {
                tracing::debug!("the public address: {error:#}");
                String::new()
            });
            *known = Some((Instant::now(), found));
        }
        known.as_ref().map(|(_, ip)| ip.clone()).unwrap_or_default()
    }

    /// Where players come in now. Only what answers can be tried.
    fn doors(&self) -> Vec<Door> {
        let routing = self.servers.routing();
        let open: Vec<Door> =
            self.open.lock().values().filter_map(|open| open.port.try_into().ok()).map(Door::Proxy).collect();
        let own = self.servers.list().unwrap_or_default().into_iter().map(|record| record.config).filter(|config| {
            let on = matches!(self.servers.status(&config.id), Status::Running | Status::Unhealthy);
            on && !routing.serves(config)
        });
        open.into_iter().chain(own.filter_map(|config| config.port.try_into().ok()).map(Door::Server)).collect()
    }

    /// The ports that the router lets through, and those that it does not.
    pub async fn look(&self) -> (Vec<u16>, Vec<u16>) {
        let (house, doors) = (self.public_ip().await, self.doors());
        self.way.look(&house, &doors).await;
        self.way.known(&doors)
    }

    /// The same as far as it is known; what is missing will be soon.
    pub fn glance(self: &Arc<Self>) -> (Vec<u16>, Vec<u16>) {
        let proxy = self.clone();
        tokio::spawn(async move { proxy.look().await });
        self.way.known(&self.doors())
    }

    /// Where the house is, without asking.
    pub async fn lives_at(&self, address: &str) {
        *self.public.lock().await = Some((Instant::now(), address.to_owned()));
    }

    /// Change what the proxy does. If a port cannot be opened, nothing changes.
    pub async fn change<T>(self: &Arc<Self>, change: impl FnOnce(&mut Routing) -> Result<T>) -> Result<T> {
        let _changing = self.changing.lock().await;
        let mut new = (*self.servers.routing()).clone();
        let done = change(&mut new)?;
        check(&mut new, self.panel)?;
        // To say what is wrong before touching anything.
        self.servers.accounts.db.with(|tx| self.make_room(tx, &new, false))?;
        let mut sockets = Vec::new();
        for listener in wanted(&new) {
            let same = self.open.lock().get(&listener.id).is_some_and(|open| open.port == listener.port);
            if !same {
                sockets.push((listener, bind(listener.port).await?));
            }
        }
        self.servers.accounts.db.with(|tx| {
            self.make_room(tx, &new, true)?;
            new.save(tx)
        })?;
        self.servers.set_routing(new.clone());
        let old: Vec<Open> = {
            let mut open = self.open.lock();
            let gone: Vec<String> = open
                .iter()
                .filter(|(id, open)| !wanted(&new).any(|own| own.id == **id && own.port == open.port))
                .map(|(id, _)| id.clone())
                .collect();
            gone.iter().filter_map(|id| open.remove(id)).collect()
        };
        for open in old {
            open.task.abort();
            let _ = open.task.await;
        }
        self.failed.lock().clear();
        for (listener, socket) in sockets {
            self.listen(listener, socket);
        }
        Ok(done)
    }

    /// The first server usually has the port that the proxy wants. It takes
    /// another, and those who join as before still arrive to it.
    fn make_room(&self, tx: &Transaction, new: &Routing, keep: bool) -> Result<()> {
        let mut all = servers::list(tx)?;
        for listener in wanted(new) {
            let Some(at) = all.iter().position(|record| record.config.port == listener.port) else { continue };
            let status = self.servers.status(&all[at].config.id);
            if !DOWN.contains(&status) {
                let message =
                    format!("stop the server {} first: it uses the port {}", all[at].config.name, listener.port);
                return Err(Error::new(Code::FailedPrecondition, message));
            }
            let port = servers::free_port(&all, new, &crate::modules::used_ports(tx)?)
                .ok_or_else(|| Error::new(Code::ResourceExhausted, "there are no free ports"))?;
            let place = |server: &Server| new.listener(&server.proxy_listener_id).map(|own| own.id.as_str());
            let lonely = !all
                .iter()
                .any(|other| other.config.proxy_catch_all && place(&other.config) == Some(listener.id.as_str()));
            let config = &mut all[at].config;
            config.port = port.into();
            if lonely && config.proxy_hostnames.is_empty() && !config.proxy_catch_all {
                config.proxy_catch_all = true;
                config.proxy_listener_id = if listener.is_default { String::new() } else { listener.id.clone() };
            }
            if keep {
                servers::save(tx, &all[at])?;
            }
        }
        for at in 0..all.len() {
            new.check(&mut all[at].config.clone(), &all)?;
        }
        Ok(())
    }

    async fn accept(self: Arc<Self>, to: To, socket: TcpListener) {
        let places = Arc::new(Semaphore::new(MOST_CONNECTIONS));
        loop {
            let Ok(place) = places.clone().acquire_owned().await else { return };
            let (stream, address) = match socket.accept().await {
                Ok(new) => new,
                Err(error) => {
                    // Such as too many open files.
                    tracing::warn!("proxy: {error}");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    continue;
                }
            };
            let address = SocketAddr::new(address.ip().to_canonical(), address.port());
            let Some(one) = self.one_more(address.ip()) else { continue };
            let (proxy, to) = (self.clone(), to.clone());
            tokio::spawn(async move {
                let served = match &to {
                    To::Listener(listener) => proxy.serve(listener, stream, address).await,
                    To::Server(server) => proxy.let_in(server, stream, address).await,
                };
                if let Err(error) = served {
                    tracing::debug!("proxy: {address}: {error:#}");
                }
                drop((place, one));
            });
        }
    }

    /// Count a connection of somebody, unless they have too many.
    fn one_more(&self, address: IpAddr) -> Option<impl Drop + Send + use<>> {
        struct One(Arc<Mutex<HashMap<IpAddr, usize>>>, IpAddr);
        impl Drop for One {
            fn drop(&mut self) {
                let mut all = self.0.lock();
                if let Some(count) = all.get_mut(&self.1) {
                    *count -= 1;
                    if *count == 0 {
                        all.remove(&self.1);
                    }
                }
            }
        }
        let mut all = self.from.lock();
        let count = all.entry(address).or_default();
        // A tunnel in this machine brings many people.
        if *count >= MOST_FROM_ONE && !address.is_loopback() && !self.is_trusted(address) {
            return None;
        }
        *count += 1;
        Some(One(self.from.clone(), address))
    }

    fn is_trusted(&self, address: IpAddr) -> bool {
        self.servers.routing().listeners.iter().any(|listener| trusts(listener, address))
    }

    async fn serve(&self, listener: &str, stream: TcpStream, mut address: SocketAddr) -> anyhow::Result<()> {
        stream.set_nodelay(true)?;
        let routing = self.servers.routing();
        let listener = routing.listener(listener).context("that listener is gone")?;
        let mut client = Client::new(stream);
        let address_of_peer = address.ip();
        let started = async {
            if trusts(listener, address.ip()) {
                address = client.origin().await?.unwrap_or(address);
            }
            client.kind().await
        };
        match timeout(PATIENCE, started).await?? {
            Kind::Game => self.game(&routing, listener, client, address).await,
            Kind::Page => {
                // Whoever says who is behind may also have taken the encryption off.
                let force = !trusts(listener, address_of_peer);
                self.page(&routing, Client::new(Stream::Plain(client)), address, force).await
            }
            Kind::Secure => {
                let acceptor = self.tls.as_ref().context("HTTPS is off")?.acceptor();
                let stream = Stream::Secure(Box::new(timeout(PATIENCE, acceptor.accept(client)).await??));
                self.page(&routing, Client::new(stream), address, false).await
            }
        }
    }

    async fn let_in(&self, server: &str, stream: TcpStream, address: SocketAddr) -> anyhow::Result<()> {
        stream.set_nodelay(true)?;
        let mut client = Client::new(stream);
        let kind = timeout(PATIENCE, client.kind()).await??;
        ensure!(kind == Kind::Game, "that is not a game");
        let hello = timeout(PATIENCE, client.hello()).await??;
        self.visit(&self.servers.find(server)?, client, hello, address).await
    }

    async fn game(
        &self,
        routing: &Routing,
        listener: &ProxyListener,
        mut client: Client,
        address: SocketAddr,
    ) -> anyhow::Result<()> {
        let hello = timeout(PATIENCE, client.hello()).await??;
        if let Some(word) = self.way.answer(&hello) {
            client.write_all(&wire::text_packet(0, word)).await?;
            return client.shutdown().await.map_err(Into::into);
        }
        let all = self.servers.list()?;
        let name = tidy(hello.name());
        let here = |record: &&Record| {
            routing.serves(&record.config)
                && routing.listener(&record.config.proxy_listener_id).is_some_and(|own| own.id == listener.id)
        };
        let named = all.iter().filter(here).find(|record| record.config.proxy_hostnames.contains(&name));
        let record = named.or_else(|| all.iter().filter(here).find(|record| record.config.proxy_catch_all));
        let Some(record) = record else {
            ensure!(hello.next != 1, "nobody answers at {name:?}");
            return refuse(&mut client, "There is no server at this address").await;
        };
        self.visit(record, client, hello, address).await
    }

    /// Bring somebody to a server.
    async fn visit(
        &self,
        record: &Record,
        mut client: Client,
        mut hello: Hello,
        address: SocketAddr,
    ) -> anyhow::Result<()> {
        let count = self.count(&record.config.id);
        count.protocol.store(hello.protocol, Relaxed);
        if !flag(&record.settings, "proxyPreserveHostname") {
            hello.rename("localhost");
        }
        if hello.next == 1 {
            count.pings.fetch_add(1, Relaxed);
            return self.ping(record, client, &hello, address, &count).await;
        }

        let login = timeout(PATIENCE, client.packet()).await??;
        let mut reader = Reader(&login);
        ensure!(reader.number()? == 0, "that is not how to join");
        let player = reader.text(64)?;
        let known = |c: char| c.is_ascii_alphanumeric() || "_.-*".contains(c);
        ensure!(!player.is_empty() && player.len() <= 32 && player.chars().all(known), "that name is not valid");
        count.logins.fetch_add(1, Relaxed);
        // From now on it is not frozen.
        let live = self.servers.live(&record.config.id);
        let _guest = Held::new(&live.guests);
        if let Err(why) = self.until_ready(record, &mut client, hello.protocol, player, &count).await? {
            return refuse(&mut client, &why).await;
        }
        // The game only sees the proxy, unless it is told.
        live.came_from(player, address);
        let mut first = hello.write();
        wire::write_number(&mut first, login.len() as i32);
        first.extend(&login);
        self.pass(record, client, first, address, &count).await
    }

    /// Hold a player until the server can receive them, starting it if it may.
    /// The game keeps on its screen of joining meanwhile.
    async fn until_ready(
        &self,
        record: &Record,
        client: &mut Client,
        protocol: i32,
        player: &str,
        count: &Count,
    ) -> anyhow::Result<std::result::Result<(), String>> {
        let id = &record.config.id;
        let wakes = flag(&record.settings, "enableWakeOnConnect");
        let mut status = self.servers.watch_status(id);
        let mut waiting = None;
        let (mut started, mut asked, mut answered) = (false, 0, 0);
        let long = protocol >= ASKS_WHILE_JOINING;
        let end = tokio::time::Instant::now() + if long { WAIT } else { WAIT_OLD };
        let mut beat = tokio::time::interval_at(tokio::time::Instant::now() + BEAT, BEAT);
        let no = |why: &str| Ok(Err(why.to_owned()));
        loop {
            let now = *status.borrow_and_update();
            match now {
                Status::Running | Status::Unhealthy => break,
                Status::Paused => {
                    self.servers.rouse(id).await?;
                    count.wakes.fetch_add(1, Relaxed);
                    break;
                }
                Status::Stopped if started => return no("The server stopped while it was starting"),
                Status::Error => return no("The server has a problem: whoever runs it has to look at its console"),
                Status::Stopped | Status::Stopping if !wakes => return no("The server is stopped"),
                Status::Stopped => {
                    if !self.may_wake(record, player) {
                        return no("The server is stopped, and only those in its white list can start it");
                    }
                    started = true;
                    match self.servers.start(id) {
                        Ok(()) => {
                            count.wakes.fetch_add(1, Relaxed);
                            self.servers.act(id, player, ServerActionKind::ServerWake, "");
                        }
                        // Somebody else may have just done it.
                        Err(_) if self.servers.status(id) != Status::Stopped => {}
                        Err(error) => {
                            tracing::warn!("{id} was not woken: {}", error.message);
                            return no("The server could not start");
                        }
                    }
                    continue;
                }
                _ => {}
            }
            if waiting.is_none() {
                if count.waiting.load(Relaxed) >= MOST_WAITING {
                    return no("The server is starting: join again in a moment");
                }
                waiting = Some(Held::new(&count.waiting));
            }
            tokio::select! {
                changed = status.changed() => changed?,
                _ = beat.tick(), if long => {
                    // A question that the game does not know. It says so, and
                    // both know that the other is still there.
                    let mut question = Vec::new();
                    wire::write_number(&mut question, asked);
                    wire::write_text(&mut question, "cubel:waiting");
                    client.write_all(&wire::packet(4, &question)).await?;
                    asked += 1;
                }
                answer = client.packet() => {
                    answer?;
                    answered += 1;
                }
                _ = tokio::time::sleep_until(end) => {
                    return no("The server is starting: join again in a moment");
                }
            }
        }
        // The server must not hear answers to questions that it did not ask.
        while answered < asked {
            timeout(PATIENCE, client.packet()).await??;
            answered += 1;
        }
        Ok(Ok(()))
    }

    /// Names are not proved yet, but this keeps out who only tries addresses.
    fn may_wake(&self, record: &Record, player: &str) -> bool {
        #[derive(Deserialize)]
        struct Known {
            name: String,
        }
        if !flag(&record.settings, "enableWhitelist") {
            return true;
        }
        let same = |name: &str| name.trim().eq_ignore_ascii_case(player);
        let files = self.servers.files(&record.config.id);
        let listed = |file: &str| {
            let raw = files.as_ref().ok().and_then(|files| files.read(file, 4 << 20).ok()).unwrap_or_default();
            serde_json::from_slice::<Vec<Known>>(&raw).unwrap_or_default().iter().any(|known| same(&known.name))
        };
        let written = |key: &str| text(&record.settings, key).split([',', '\n']).any(same);
        written("whitelist") || written("ops") || listed("whitelist.json") || listed("ops.json")
    }

    /// Answer the list of servers of the game.
    async fn ping(
        &self,
        record: &Record,
        mut client: Client,
        hello: &Hello,
        address: SocketAddr,
        count: &Count,
    ) -> anyhow::Result<()> {
        let status = self.servers.status(&record.config.id);
        if matches!(status, Status::Running | Status::Unhealthy) {
            return self.pass(record, client, hello.write(), address, count).await;
        }
        let settings = &record.settings;
        let wakes = flag(settings, "enableWakeOnConnect");
        let line = match status {
            Status::Provisioning | Status::Starting => "§eStarting: join and wait",
            Status::Paused => "§7Sleeping: join to wake it up",
            _ if wakes => "§7Sleeping: join to start it",
            _ if flag(settings, "enableOfflineStatus") => "§cStopped",
            _ => return Ok(()),
        };
        let offline = text(settings, "offlineMotd");
        let motd = if offline.is_empty() { text(settings, "motd") } else { offline };
        let mut answer = json!({
            "version": { "name": record.config.mc_version, "protocol": hello.protocol },
            "players": { "max": record.config.max_players, "online": 0 },
            "description": { "text": format!("{motd}\n{line}") },
        });
        if let Some(icon) = self.icon(&record.config.id) {
            answer["favicon"] = icon.into();
        }
        let asked = async {
            loop {
                let body = client.packet().await?;
                match body.first() {
                    Some(0) => client.write_all(&wire::text_packet(0, &answer.to_string())).await?,
                    Some(1) if body.len() == 9 => {
                        client.write_all(&wire::packet(1, &body[1..])).await?;
                        return client.shutdown().await.map_err(Into::into);
                    }
                    _ => anyhow::bail!("that is not a question"),
                }
            }
        };
        timeout(PATIENCE, asked).await?
    }

    fn icon(&self, id: &str) -> Option<String> {
        let raw = self.servers.files(id).ok()?.read("server-icon.png", MOST_ICON).ok()?;
        raw.starts_with(b"\x89PNG")
            .then(|| format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(raw)))
    }

    /// Join a player and a server, beginning with what the player already said.
    async fn pass(
        &self,
        record: &Record,
        client: Client,
        first: Vec<u8>,
        address: SocketAddr,
        count: &Count,
    ) -> anyhow::Result<()> {
        let to = SocketAddr::from((Ipv4Addr::LOCALHOST, record.config.port as u16));
        let mut server = timeout(PATIENCE, TcpStream::connect(to)).await??;
        server.set_nodelay(true)?;
        if self.servers.expects_header(&record.config.id) {
            server.write_all(&wire::proxy_header(Some(address), to)).await?;
        }
        server.write_all(&first).await?;
        relay(client, server, count).await
    }

    /// `force` sends to HTTPS who asks for the panel without it.
    async fn page(&self, routing: &Routing, mut client: Guest, address: SocketAddr, force: bool) -> anyhow::Result<()> {
        let head = timeout(PATIENCE, client.head()).await??;
        let head = Head::read(&head)?;
        let all = self.servers.list()?;
        let pages = || {
            let ports =
                all.iter().flat_map(|record| record.config.additional_ports.iter().map(move |port| (record, port)));
            ports.filter(|(_, port)| is_page(port))
        };
        let exact = pages().find(|(record, port)| page_names(&record.config, port).contains(&head.host));
        let of_module = self.modules.get().and_then(Weak::upgrade).and_then(|modules| modules.page(&head.host));
        if let (None, Some(port)) = (&exact, of_module) {
            return page_at(client, &head, port, address, &Count::default()).await;
        }
        let panel = routing.config.hostnames.contains(&head.host) || (exact.is_none() && routing.config.catch_all);
        let found: Option<(&Record, &NetworkPort)> = match exact {
            Some(page) => Some(page),
            None if panel && force && !head.passed_on && self.tls.is_some() => {
                if let Some(tls) = &self.tls {
                    tls.learn(&head.host);
                }
                let answer = head.redirect().context("that address is not valid")?;
                client.write_all(answer.as_bytes()).await?;
                return Ok(client.shutdown().await?);
            }
            None if panel => {
                client.untake(head.raw);
                return self.visits.send((client, address)).await.map_err(|_| anyhow::anyhow!("the web is closed"));
            }
            None => pages().find(|(_, port)| port.catch_all),
        };
        let Some((record, port)) = found else {
            return say(&mut client, "404 Not Found", "There is no web page at this address").await;
        };
        if DOWN.contains(&self.servers.status(&record.config.id)) {
            return say(&mut client, "503 Service Unavailable", "The server is stopped").await;
        }
        let count = self.count(&record.config.id);
        page_at(client, &head, port.host_port as u16, address, &count).await
    }
}

/// Check what somebody wrote about the proxy, completing it.
fn check(routing: &mut Routing, panel: u16) -> Result<()> {
    let config = &mut routing.config;
    config.hostnames = routing::names(&config.hostnames)?;
    config.base_url = routing::names(std::slice::from_ref(&config.base_url))?.pop().unwrap_or_default();
    if config.enabled && routing.listeners.is_empty() {
        routing.listeners.push(ProxyListener {
            id: crate::crypto::new_id(),
            name: "Minecraft".into(),
            port: crate::settings::GAME_PORT.into(),
            enabled: true,
            is_default: true,
            created_at: Some(crate::accounts::time(now())),
            updated_at: Some(crate::accounts::time(now())),
            ..Default::default()
        });
    }
    let mut ports = Vec::new();
    for listener in &mut routing.listeners {
        listener.name = listener.name.trim().to_owned();
        if !(1..=64).contains(&listener.name.chars().count()) || listener.name.chars().any(char::is_control) {
            return Err(wrong("the listener needs a name of up to 64 characters"));
        }
        if !(1..=65535).contains(&listener.port) {
            return Err(wrong("the ports go from 1 to 65535"));
        }
        if listener.port == i32::from(panel) {
            return Err(wrong(format!("the port {panel} belongs to the panel")));
        }
        if ports.contains(&listener.port) {
            return Err(Error::new(Code::AlreadyExists, format!("another listener has the port {}", listener.port)));
        }
        ports.push(listener.port);
        for range in &mut listener.trusted_proxies {
            let parsed = range.trim().parse::<IpNet>().or_else(|_| range.trim().parse::<IpAddr>().map(IpNet::from));
            let parsed = parsed.map_err(|_| wrong(format!("{range} is not an address, nor a range as 10.0.0.0/8")))?;
            *range = parsed.to_string();
        }
        // Otherwise anybody could say that they are somebody else.
        if listener.ingress_proxy_protocol && listener.trusted_proxies.is_empty() {
            return Err(wrong("write the addresses of the proxies that may say who is behind them"));
        }
    }
    Ok(())
}

/// Join who asks for a web page and the program that has it.
async fn page_at(mut client: Guest, head: &Head, port: u16, address: SocketAddr, count: &Count) -> anyhow::Result<()> {
    let to = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let Ok(Ok(mut server)) = timeout(PATIENCE, TcpStream::connect(to)).await else {
        return say(&mut client, "502 Bad Gateway", "The page does not answer").await;
    };
    server.set_nodelay(true)?;
    server.write_all(&head.forward(address.ip(), client.stream().is_secure())).await?;
    relay(client, server, count).await
}

fn wanted(routing: &Routing) -> impl Iterator<Item = &ProxyListener> {
    routing.listeners.iter().filter(|listener| routing.config.enabled && listener.enabled)
}

fn trusts(listener: &ProxyListener, address: IpAddr) -> bool {
    listener.ingress_proxy_protocol
        && listener.trusted_proxies.iter().any(|range| range.parse().is_ok_and(|range: IpNet| range.contains(&address)))
}

async fn refuse(client: &mut Client, why: &str) -> anyhow::Result<()> {
    client.write_all(&wire::text_packet(0, &json!({ "text": why }).to_string())).await?;
    Ok(client.shutdown().await?)
}

async fn say(client: &mut Guest, status: &str, text: &str) -> anyhow::Result<()> {
    let answer = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
    client.write_all(answer.as_bytes()).await?;
    Ok(client.shutdown().await?)
}

async fn relay(client: impl AsyncRead + AsyncWrite, mut server: TcpStream, count: &Count) -> anyhow::Result<()> {
    count.total.fetch_add(1, Relaxed);
    let _active = Held::new(&count.active);
    let (mut from_client, mut to_client) = tokio::io::split(client);
    let (mut from_server, mut to_server) = server.split();
    tokio::try_join!(
        pipe(&mut from_client, &mut to_server, &count.to_server),
        pipe(&mut from_server, &mut to_client, &count.to_client)
    )?;
    Ok(())
}

async fn pipe(
    from: &mut (impl AsyncRead + Unpin),
    to: &mut (impl AsyncWrite + Unpin),
    count: &AtomicI64,
) -> std::io::Result<()> {
    let mut buffer = vec![0; 16 << 10];
    loop {
        let size = from.read(&mut buffer).await?;
        if size == 0 {
            return to.shutdown().await;
        }
        to.write_all(&buffer[..size]).await?;
        count.fetch_add(size as i64, Relaxed);
    }
}

/// The head of a request for a web page.
struct Head {
    raw: Vec<u8>,
    host: String,
    /// The host as it was written, with its port.
    written: String,
    /// It came through another proxy.
    passed_on: bool,
}

impl Head {
    fn lines(raw: &[u8]) -> impl Iterator<Item = &[u8]> {
        raw.split(|byte| *byte == b'\n').map(|line| line.strip_suffix(b"\r").unwrap_or(line))
    }

    fn header(line: &[u8]) -> Option<(String, &[u8])> {
        let at = line.iter().position(|byte| *byte == b':')?;
        Some((String::from_utf8_lossy(&line[..at]).to_ascii_lowercase(), line[at + 1..].trim_ascii()))
    }

    fn read(raw: &[u8]) -> anyhow::Result<Self> {
        let mut hosts = Vec::new();
        let mut passed_on = false;
        for line in Self::lines(raw).skip(1).filter(|line| !line.is_empty()) {
            let (name, value) = Self::header(line).context("that header is not valid")?;
            // Ways to say something different to each one who reads it.
            ensure!(name.bytes().all(|byte| byte.is_ascii_graphic()), "that header is not valid");
            passed_on |= tls::passed_on(&name);
            if name == "host" {
                hosts.push(std::str::from_utf8(value)?);
            }
        }
        ensure!(hosts.len() <= 1, "it has several hosts");
        let written = (*hosts.first().unwrap_or(&"")).to_owned();
        Ok(Self { host: tidy(&written), written, passed_on, raw: raw.to_vec() })
    }

    /// Send to the same page through HTTPS.
    fn redirect(&self) -> Option<String> {
        let first = std::str::from_utf8(Self::lines(&self.raw).next()?).ok()?;
        let path = first.split(' ').nth(1).filter(|path| path.starts_with('/'))?;
        let to = format!("https://{}{path}", self.written);
        // Nothing else could be written after it.
        to.bytes().all(|byte| byte.is_ascii_graphic()).then(|| {
            format!(
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: {to}\r\nCache-Control: no-store\r\n\
                 Content-Length: 0\r\nConnection: close\r\n\r\n"
            )
        })
    }

    /// The same request, saying who asks. Each connection only has one: the
    /// next could be made up, or for another page.
    fn forward(&self, address: IpAddr, secure: bool) -> Vec<u8> {
        let scheme = if secure { "https" } else { "http" };
        let mut lines = Self::lines(&self.raw).filter(|line| !line.is_empty());
        let mut out = lines.next().unwrap_or_default().to_vec();
        out.extend(b"\r\n");
        let headers: BTreeMap<usize, (String, &[u8])> = lines.filter_map(Self::header).enumerate().collect();
        let upgrades = headers.values().any(|(name, _)| name == "upgrade");
        for (name, value) in headers.values() {
            let own = name == "forwarded" || name.starts_with("x-forwarded-") || name == "x-real-ip";
            if !own && (upgrades || !["connection", "keep-alive"].contains(&name.as_str())) {
                out.extend(name.as_bytes());
                out.extend(b": ");
                out.extend(*value);
                out.extend(b"\r\n");
            }
        }
        out.extend(format!("x-forwarded-for: {address}\r\nx-forwarded-proto: {scheme}\r\n").bytes());
        if !upgrades {
            out.extend(b"connection: close\r\n");
        }
        out.extend(b"\r\n");
        out
    }
}

/// Connections for the web of the panel that came through the proxy.
struct Arrivals(mpsc::Receiver<Visit>);

impl axum::serve::Listener for Arrivals {
    type Io = Guest;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> Visit {
        match self.0.recv().await {
            Some(visit) => visit,
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        Ok((Ipv4Addr::LOCALHOST, 0).into())
    }
}

#[derive(Clone)]
struct Visitor(SocketAddr);

impl axum::extract::connect_info::Connected<IncomingStream<'_, Arrivals>> for Visitor {
    fn connect_info(stream: IncomingStream<'_, Arrivals>) -> Self {
        Self(*stream.remote_addr())
    }
}

/// The proxy knows who visits: nobody else says it.
async fn from_proxy(mut request: axum::extract::Request) -> axum::extract::Request {
    request.headers_mut().remove("x-forwarded-for");
    if let Some(ConnectInfo(Visitor(address))) = request.extensions().get().cloned() {
        request.extensions_mut().insert(ConnectInfo(address));
    }
    request
}

/// Prepare Paper to hear who is behind the proxy, or it takes nobody in.
pub fn tell_paper(files: &crate::rooted::Rooted, settings: &Settings, served: bool) -> anyhow::Result<()> {
    use crate::leaves::{Format, set};
    const FILE: &str = "config/paper-global.yml";
    const KEY: &str = "proxies.proxy-protocol";
    let wanted = served && flag(settings, "enableProxyProtocol");
    match files.read(FILE, 4 << 20) {
        Ok(raw) => {
            let old = String::from_utf8(raw)?;
            // Without the proxy of the panel, there may be another one.
            if served || flag(settings, "enableProxyProtocol") {
                let (new, failed) = set(Format::Yaml, &old, &[(KEY.into(), wanted.to_string())])?;
                ensure!(failed.is_empty() || !wanted, "{KEY} is not in {FILE}");
                if new != old {
                    files.write(FILE, new.as_bytes())?;
                }
            }
        }
        // Paper completes it.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && wanted => {
            files.create_folder("config")?;
            files.write(FILE, b"proxies:\n  proxy-protocol: true\n")?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_says_who_asks_and_only_once() {
        let raw = b"GET /map HTTP/1.1\r\nHost: Map.lan:25565\r\nX-Forwarded-For: 1.1.1.1\r\nConnection: keep-alive\r\nCookie: a=b\r\n\r\n";
        let head = Head::read(raw).unwrap();
        assert_eq!(head.host, "map.lan");
        let new = String::from_utf8(head.forward("192.168.1.5".parse().unwrap(), true)).unwrap();
        assert!(new.starts_with("GET /map HTTP/1.1\r\nhost: Map.lan:25565\r\ncookie: a=b\r\n"), "{new}");
        assert!(new.contains("x-forwarded-proto: https\r\n"));
        assert!(head.redirect().unwrap().contains("Location: https://Map.lan:25565/map\r\n"));
        assert!(new.contains("x-forwarded-for: 192.168.1.5\r\n") && !new.contains("1.1.1.1"));
        assert!(new.ends_with("connection: close\r\n\r\n"));
        let raw = b"GET /live HTTP/1.1\r\nHost: map.lan\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n";
        let new = String::from_utf8(Head::read(raw).unwrap().forward("::1".parse().unwrap(), false)).unwrap();
        assert!(new.contains("connection: Upgrade\r\n") && !new.contains("close"));
        for bad in ["GET / HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n", "GET / HTTP/1.1\r\nHost: a\r\n folded: b\r\n\r\n"] {
            assert!(Head::read(bad.as_bytes()).is_err());
        }
    }
}
