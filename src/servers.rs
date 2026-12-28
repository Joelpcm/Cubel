//! The servers: what each one is, and its life from installing to stopping.

use crate::{
    Timestamp,
    accounts::{Accounts, time},
    backups::{Operation, Order},
    catalog::Version,
    completion,
    connect::{Code, Error, Result},
    crypto,
    db::{self, now},
    doctor::{self, Verdict},
    engine::{Engine, HOME, Line, Mount, Port, Spec, Usage},
    events::{self, Event},
    health::{self, Inside},
    imports::Imports,
    install::{Installed, Installer, Launch, Progress, Wanted, java_image, job_name},
    kept,
    metrics::{Metrics, STEP},
    mods, modules,
    packs::{self, Packs},
    ping, players,
    proto::{
        BackupReason, BackupScope, CommandToken, LogEntry, MetricsSample, ModLoader, ModuleProtocol,
        PerformanceFinding, Server, ServerAction, ServerActionKind, ServerStatus as Status, TriggeredEventType as Kind,
    },
    proxy::{self, Count},
    rcon::{self, Rcon},
    rooted::Rooted,
    routing::{Routing, is_page},
    settings::{self, GAME_PORT, Settings, flag, number, text},
};
use futures_util::StreamExt;
use parking_lot::{Mutex, RwLock};
use rusqlite::{OptionalExtension, Transaction, params};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{
            AtomicI64,
            Ordering::{Relaxed, SeqCst},
        },
    },
    time::{Duration, Instant},
};
use tokio::sync::{broadcast, watch};

/// Lines of the console that are kept.
const KEPT: usize = 2000;
const LOOK: Duration = Duration::from_secs(5);
const LOOK_DISK: Duration = Duration::from_secs(120);
/// A server that keeps failing is not started for ever.
const RESTARTS: usize = 3;
const RESTARTS_WITHIN: Duration = Duration::from_secs(600);
const MOST_COMMAND: usize = 32_500;
const KEPT_ACTIONS: i64 = 2000;
/// Added to the settings that a container started with when it expects to be
/// told who is behind the proxy.
const TOLD: &str = "+told";
/// It measures the game from inside. Its source is in the folder `agent`.
const AGENT: &[u8] = include_bytes!("../agent/agent.jar");
/// Where a container sees the agent and the folder where it writes.
const AGENT_THERE: &str = "/cubel/agent.jar";
const RUN_THERE: &str = "/cubel/run";
/// What the panel says just before the game does.
const BEGINS: &str = "starting with Java ";
const DEFAULTS: &str = "servers.defaults";

/// What is kept of a server.
#[derive(Clone, Debug)]
pub struct Record {
    pub config: Server,
    pub settings: Settings,
    pub installed: Option<Installed>,
    pub pack: Option<packs::Installed>,
}

/// What happens in a server while the panel runs.
pub(crate) struct Live {
    status: watch::Sender<Status>,
    console: Mutex<VecDeque<LogEntry>>,
    news: broadcast::Sender<LogEntry>,
    seen: Mutex<Seen>,
    /// Installing, which can be left halfway.
    work: Mutex<Option<tokio::task::AbortHandle>>,
    /// Who holds it copies, replaces or installs all the files.
    pub(crate) files: Arc<tokio::sync::Mutex<()>>,
    pub(crate) operation: Arc<Operation>,
    /// Players that the proxy is bringing or keeps inside.
    pub(crate) guests: AtomicI64,
    pub(crate) count: Arc<Count>,
    /// To ask things to the game.
    rcon: tokio::sync::Mutex<Option<Rcon>>,
    /// Held while it freezes or wakes.
    freezing: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct Seen {
    ping: Option<ping::Answer>,
    usage: Usage,
    disk: Disk,
    disk_at: Option<Instant>,
    /// Identifies the settings that it is running with.
    fingerprint: String,
    failures: VecDeque<Instant>,
    inside: Option<Inside>,
    /// Who is inside and since when, by what the console says.
    players: BTreeMap<String, i64>,
    /// Where each one joined from, and through the proxy.
    addresses: HashMap<String, SocketAddr>,
    behind: HashMap<String, SocketAddr>,
    /// What went through the proxy when it was last looked at.
    passed: [i64; 3],
    /// Since when nobody is, and whether somebody was.
    empty: Option<(Instant, bool)>,
}

#[derive(Clone, Copy, Default)]
struct Disk {
    folder: u64,
    world: u64,
    used: u64,
    total: u64,
}

pub struct Servers {
    pub(crate) accounts: Arc<Accounts>,
    pub(crate) engine: Arc<dyn Engine>,
    pub installer: Installer,
    pub packs: Arc<Packs>,
    pub imports: Imports,
    folder: PathBuf,
    pub(crate) backups: PathBuf,
    /// What the games write for the panel while they run.
    run: PathBuf,
    agent: PathBuf,
    pub metrics: Metrics,
    pub(crate) mods: Arc<Mutex<mods::Known>>,
    live: Mutex<HashMap<String, Arc<Live>>>,
    events: broadcast::Sender<Event>,
    routing: RwLock<Arc<Routing>>,
}

pub(crate) fn container(id: &str) -> String {
    format!("cubel-{id}")
}

fn wrong(what: impl Into<String>) -> Error {
    Error::new(Code::InvalidArgument, what)
}

fn not_now(what: impl Into<String>) -> Error {
    Error::new(Code::FailedPrecondition, what)
}

type Row = (String, String, Option<String>, Option<String>);

fn read(row: &rusqlite::Row) -> rusqlite::Result<Row> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
}

fn parse((config, settings, installed, pack): Row) -> Result<Record> {
    let failed = |error: serde_json::Error| Error::internal(format!("a server cannot be read: {error}"));
    Ok(Record {
        config: serde_json::from_str(&config).map_err(failed)?,
        settings: serde_json::from_str(&settings).map_err(failed)?,
        installed: installed.map(|raw| serde_json::from_str(&raw)).transpose().map_err(failed)?,
        pack: pack.map(|raw| serde_json::from_str(&raw)).transpose().map_err(failed)?,
    })
}

pub fn list(tx: &Transaction) -> Result<Vec<Record>> {
    let rows: Vec<_> = tx
        .prepare("SELECT config, settings, installed, pack FROM servers ORDER BY rowid")?
        .query_map([], read)?
        .collect::<rusqlite::Result<_>>()?;
    rows.into_iter().map(parse).collect()
}

pub fn find(tx: &Transaction, id: &str) -> Result<Record> {
    let row =
        tx.query_row("SELECT config, settings, installed, pack FROM servers WHERE id = ?1", [id], read).optional()?;
    row.map(parse).transpose()?.ok_or_else(|| Error::new(Code::NotFound, "there is no such server"))
}

pub fn save(tx: &Transaction, record: &Record) -> Result<()> {
    let json = |raw: serde_json::Result<String>| raw.map_err(Error::internal);
    tx.execute(
        "INSERT INTO servers (id, config, settings, installed, pack) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (id) DO UPDATE SET config = excluded.config, settings = excluded.settings,
         installed = excluded.installed, pack = excluded.pack",
        params![
            record.config.id,
            json(serde_json::to_string(&record.config))?,
            json(serde_json::to_string(&record.settings))?,
            record.installed.as_ref().map(|installed| json(serde_json::to_string(installed))).transpose()?,
            record.pack.as_ref().map(|pack| json(serde_json::to_string(pack))).transpose()?,
        ],
    )?;
    Ok(())
}

/// The settings that new servers begin with.
pub fn defaults(tx: &Transaction) -> Result<Settings> {
    let saved = db::setting(tx, DEFAULTS)?;
    Ok(saved.map(|raw| serde_json::from_str(&raw)).transpose().map_err(Error::internal)?.unwrap_or_default())
}

pub fn save_defaults(tx: &Transaction, settings: &Settings) -> Result<()> {
    Ok(db::set_setting(tx, DEFAULTS, &serde_json::to_string(settings).map_err(Error::internal)?)?)
}

/// Check what somebody wrote about a server, completing what they left empty.
pub fn check(config: &mut Server, others: &[Record]) -> Result<()> {
    config.name = config.name.trim().to_owned();
    if !(1..=64).contains(&config.name.chars().count()) || config.name.chars().any(char::is_control) {
        return Err(wrong("the server needs a name of up to 64 characters"));
    }
    if config.max_players == 0 {
        config.max_players = 20;
    }
    if config.memory == 0 {
        config.memory = 4096;
    }
    if !(1024..=1 << 20).contains(&config.memory) {
        return Err(wrong("the server needs at least 1024 MB of memory"));
    }
    if config.memory_max <= 0 {
        config.memory_max = config.memory / 4 * 3;
    }
    if config.memory_min <= 0 {
        config.memory_min = (config.memory / 2).min(config.memory_max);
    }
    if config.memory_min > config.memory_max || config.memory - config.memory_max < 256 {
        return Err(wrong("the memory of Java must leave at least 256 MB of that of the server"));
    }
    if !config.docker_image.is_empty() && java_of(&config.docker_image).is_none() {
        return Err(wrong("there is no such version of Java"));
    }

    let mut own = Vec::new();
    for (port, udp) in ports(config) {
        // Only root opens the ones below, and nothing here is root.
        let port = u16::try_from(port).ok().filter(|port| *port >= 1024);
        let port = port.ok_or_else(|| wrong("the ports go from 1024 to 65535"))?;
        if own.contains(&(port, udp)) {
            return Err(wrong(format!("the port {port} is twice")));
        }
        own.push((port, udp));
    }
    for port in &mut config.additional_ports {
        if !(1..=65535).contains(&port.container_port) {
            return Err(wrong("the ports inside the server go from 1 to 65535"));
        }
        if port.protocol == ModuleProtocol::Unspecified as i32 {
            port.protocol = ModuleProtocol::Tcp as i32;
        }
    }
    for other in others.iter().filter(|other| other.config.id != config.id) {
        let taken =
            ports(&other.config).find(|(port, udp)| own.iter().any(|own| (i32::from(own.0), own.1) == (*port, *udp)));
        if let Some((port, _)) = taken {
            let message = format!("the port {port} belongs to the server {}", other.config.name);
            return Err(Error::new(Code::AlreadyExists, message));
        }
    }
    if let Some(overrides) = &config.docker_overrides {
        let plain = |name: &str| {
            !name.is_empty()
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && !name.starts_with(char::is_numeric)
        };
        if !overrides.environment.keys().all(|name| plain(name)) {
            return Err(wrong("the names of the variables only have letters, digits and underscores"));
        }
        if !(0.0..=1024.0).contains(&overrides.cpu_limit) {
            return Err(wrong("that limit of processor is not valid"));
        }
        for volume in &overrides.volumes {
            let safe = |path: &str| {
                path.starts_with('/')
                    && path.len() > 1
                    && !path.contains(':')
                    && !path.split('/').any(|part| part == "..")
            };
            if !safe(&volume.source) || !safe(&volume.target) || Path::new(HOME).starts_with(&volume.target) {
                return Err(wrong("the additional folders need whole paths, and not that of the server"));
            }
        }
    }
    Ok(())
}

/// The ports of the machine that a server uses, and whether they are UDP.
pub(crate) fn ports(config: &Server) -> impl Iterator<Item = (i32, bool)> {
    let more = config.additional_ports.iter().map(|port| (port.host_port, port.protocol == ModuleProtocol::Udp as i32));
    std::iter::once((config.port, false)).chain(more)
}

/// The version of Java that somebody chose, such as `java21`.
pub fn java_of(tag: &str) -> Option<u32> {
    let java = tag.strip_prefix("java")?.parse().ok()?;
    crate::versions::JAVAS.contains(&java).then_some(java)
}

/// The first port that nobody uses.
pub fn free_port(used: &[Record], routing: &Routing, more: &[i32]) -> Option<u16> {
    let taken = used_ports(used, routing);
    (GAME_PORT..=65535)
        .filter(|port| !taken.contains(&i32::from(*port)) && !more.contains(&i32::from(*port)))
        .find(|port| std::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, *port)).is_ok())
}

pub fn used_ports(used: &[Record], routing: &Routing) -> Vec<i32> {
    let servers = used.iter().flat_map(|record| ports(&record.config).map(|(port, _)| port));
    servers.chain(routing.listeners.iter().map(|listener| listener.port)).collect()
}

fn fingerprint(record: &Record, routing: &Routing) -> String {
    let mut config = record.config.clone();
    // What does not reach the container.
    config.name.clear();
    config.description.clear();
    config.auto_start = false;
    config.detached = false;
    config.public_status = false;
    config.last_started = None;
    config.updated_at = None;
    config.modpack_update_version_id.clear();
    config.modpack_update_version_name.clear();
    config.modpack_update_file_date = None;
    config.modpack_update_dismissed_id.clear();
    let served = routing.serves(&config);
    config.proxy_hostnames.clear();
    config.proxy_listener_id.clear();
    config.proxy_catch_all = false;
    let pages = routing.config.enabled;
    for port in &mut config.additional_ports {
        port.hostnames.clear();
        port.catch_all = false;
    }
    let told = if served && flag(&record.settings, "enableProxyProtocol") { TOLD } else { "" };
    let settings: Vec<_> = record.settings.iter().collect();
    // Variables come in no order.
    let mut variables: Vec<_> = config.docker_overrides.iter_mut().flat_map(|own| own.environment.drain()).collect();
    variables.sort();
    format!("{}{told}", crypto::sha256_hex(format!("{config:?}{settings:?}{variables:?}{served}{pages}")))
}

/// The newest version of a pack that somebody with this one would want.
fn newer<'a>(all: &'a [Version], current: &str) -> Option<&'a Version> {
    let own = all.iter().find(|version| version.id == current)?;
    let mut wanted = all.iter().filter(|version| {
        // Who uses a finished one does not want a beta, nor to change the loader.
        version.kind as i32 <= own.kind as i32
            && (own.loaders.is_empty() || version.loaders.iter().any(|loader| own.loaders.contains(loader)))
    });
    wanted.next().filter(|new| new.date.map(|at| at.seconds) > own.date.map(|at| at.seconds))
}

pub(crate) fn level(line: &str) -> &'static str {
    // `[12:00:00] [Server thread/WARN]: ...`
    let head = line.get(..120.min(line.len())).unwrap_or(line);
    let known = [("ERROR", "error"), ("FATAL", "fatal"), ("WARN", "warn"), ("DEBUG", "debug"), ("TRACE", "trace")];
    let found = known
        .iter()
        .find(|(name, _)| head.split(name).skip(1).any(|rest| rest.starts_with(']')) && head.contains(['/', '[']));
    found.map_or("info", |(_, level)| level)
}

/// From milliseconds since 1970.
fn moment(at: i64) -> Timestamp {
    Timestamp { seconds: at.div_euclid(1000), nanos: at.rem_euclid(1000) as i32 * 1_000_000 }
}

pub(crate) fn entry(at: i64, source: &str, level: &str, message: String) -> LogEntry {
    LogEntry {
        timestamp: Some(moment(at)),
        message,
        level: level.into(),
        source: source.into(),
        is_command: source == "command",
        is_error: matches!(level, "error" | "fatal"),
    }
}

impl Live {
    fn new() -> Self {
        Self {
            status: watch::Sender::new(Status::Stopped),
            console: Mutex::default(),
            news: broadcast::Sender::new(1024),
            seen: Mutex::default(),
            work: Mutex::default(),
            files: Arc::default(),
            operation: Arc::default(),
            guests: AtomicI64::new(0),
            freezing: Default::default(),
            count: Arc::default(),
            rcon: Default::default(),
        }
    }

    fn write(&self, entry: LogEntry) {
        let mut console = self.console.lock();
        if console.len() == KEPT {
            console.pop_front();
        }
        console.push_back(entry.clone());
        // Under the lock, so that nobody who subscribes misses or repeats it.
        let _ = self.news.send(entry);
    }

    /// Something that the panel says.
    pub(crate) fn say(&self, level: &str, message: impl Into<String>) {
        self.write(entry(chrono::Utc::now().timestamp_millis(), "panel", level, message.into()));
    }

    /// Remember where a player comes from through the proxy.
    pub(crate) fn came_from(&self, player: &str, address: SocketAddr) {
        self.seen.lock().behind.insert(player.to_owned(), address);
    }

    pub(crate) fn status(&self) -> Status {
        *self.status.borrow()
    }

    /// Change the state only from one of these.
    fn turn(&self, from: &[Status], to: Status) -> bool {
        self.status.send_if_modified(|status| {
            let allowed = from.contains(status);
            if allowed {
                *status = to;
            }
            allowed
        })
    }

    async fn ended(&self) {
        let _ = self.status.subscribe().wait_for(|status| matches!(status, Status::Stopped | Status::Error)).await;
    }
}

const UP: &[Status] = &[Status::Starting, Status::Running, Status::Unhealthy, Status::Paused];
pub(crate) const DOWN: &[Status] = &[Status::Stopped, Status::Error];

impl Servers {
    pub fn new(
        accounts: Arc<Accounts>,
        engine: Arc<dyn Engine>,
        installer: Installer,
        packs: Arc<Packs>,
        data: &Path,
    ) -> Result<Arc<Self>> {
        let (folder, backups) = (data.join("servers"), data.join("backups"));
        let imports = Imports::new(folder.join(".imports"));
        let events = broadcast::Sender::new(4096);
        let routing = RwLock::new(Arc::new(accounts.db.with(Routing::load)?));
        let live = Mutex::default();
        let (run, agent) = (data.join("run"), data.join("agent.jar"));
        Ok(Arc::new(Self {
            accounts,
            engine,
            installer,
            packs,
            imports,
            folder,
            backups,
            run,
            agent,
            metrics: Metrics::default(),
            mods: Arc::default(),
            live,
            events,
            routing,
        }))
    }

    pub fn routing(&self) -> Arc<Routing> {
        self.routing.read().clone()
    }

    pub(crate) fn set_routing(&self, new: Routing) {
        *self.routing.write() = Arc::new(new);
    }

    /// The first port that no server, module or listener uses.
    pub fn free_port(&self, all: &[Record]) -> Result<Option<u16>> {
        Ok(free_port(all, &self.routing(), &self.accounts.db.with(modules::used_ports)?))
    }

    pub fn used_ports(&self, all: &[Record]) -> Result<Vec<i32>> {
        let mut used = used_ports(all, &self.routing());
        used.extend(self.accounts.db.with(modules::used_ports)?);
        Ok(used)
    }

    pub fn home(&self, id: &str) -> PathBuf {
        self.folder.join(id)
    }

    /// The files of a server.
    pub fn files(&self, id: &str) -> Result<Rooted> {
        Rooted::open(&self.home(id)).map_err(Error::internal)
    }

    pub fn find(&self, id: &str) -> Result<Record> {
        self.accounts.db.with(|tx| find(tx, id))
    }

    pub fn list(&self) -> Result<Vec<Record>> {
        self.accounts.db.with(list)
    }

    /// Change a server, checking it before keeping it.
    pub fn edit<T>(&self, id: &str, change: impl FnOnce(&mut Record) -> Result<T>) -> Result<(Record, T)> {
        self.accounts.db.with(|tx| {
            let mut record = find(tx, id)?;
            let done = change(&mut record)?;
            let others = list(tx)?;
            check(&mut record.config, &others)?;
            self.routing().check(&mut record.config, &others)?;
            modules::leaves_free(tx, &record.config)?;
            record.config.updated_at = Some(time(now()));
            save(tx, &record)?;
            Ok((record, done))
        })
    }

    /// Keep a new server and make its folder.
    pub fn create(&self, mut config: Server, updates: HashMap<String, String>) -> Result<Record> {
        config.id = crypto::new_id();
        config.created_at = Some(time(now()));
        config.updated_at = config.created_at;
        std::fs::create_dir_all(self.home(&config.id)).map_err(Error::internal)?;
        let id = config.id.clone();
        let kept = self.accounts.db.with(|tx| {
            let others = list(tx)?;
            check(&mut config, &others)?;
            self.routing().check(&mut config, &others)?;
            modules::leaves_free(tx, &config)?;
            let mut settings = defaults(tx)?;
            settings.remove(settings::KEY);
            settings::update(&mut settings, updates)?;
            let record = Record { config, settings, installed: None, pack: None };
            save(tx, &record)?;
            Ok(record)
        });
        if kept.is_err() {
            let _ = std::fs::remove_dir(self.home(&id));
        }
        kept
    }

    pub(crate) fn live(&self, id: &str) -> Arc<Live> {
        self.live.lock().entry(id.to_owned()).or_insert_with(|| Arc::new(Live::new())).clone()
    }

    pub fn status(&self, id: &str) -> Status {
        self.live(id).status()
    }

    pub(crate) fn watch_status(&self, id: &str) -> watch::Receiver<Status> {
        self.live(id).status.subscribe()
    }

    /// Whether the game that runs now waits to be told who is behind the proxy.
    pub(crate) fn expects_header(&self, id: &str) -> bool {
        self.live(id).seen.lock().fingerprint.ends_with(TOLD)
    }

    /// Let a frozen server go on.
    pub async fn rouse(&self, id: &str) -> Result<()> {
        let live = self.live(id);
        let _freezing = live.freezing.lock().await;
        if !live.turn(&[Status::Paused], Status::Running) {
            return Ok(());
        }
        {
            let mut seen = live.seen.lock();
            seen.empty = Some((Instant::now(), true));
        }
        if let Err(error) = self.engine.resume(&container(id)).await {
            live.turn(&[Status::Running], Status::Paused);
            return Err(error.into());
        }
        live.say("info", "the server goes on");
        self.act(id, "Cubel", ServerActionKind::ServerWake, "");
        Ok(())
    }

    /// Freeze a server where nobody plays.
    async fn pause(&self, id: &str, live: &Live) -> anyhow::Result<()> {
        let _freezing = live.freezing.lock().await;
        // Who joins looks at the state after saying that they come.
        if !live.turn(&[Status::Running], Status::Paused) {
            return Ok(());
        }
        let done = match live.guests.load(SeqCst) {
            0 => self.engine.pause(&container(id)).await,
            _ => Err(anyhow::anyhow!("somebody is joining")),
        };
        if let Err(error) = done {
            live.turn(&[Status::Paused], Status::Running);
            live.seen.lock().empty = None;
            return Err(error);
        }
        live.say("info", "nobody is playing: the server is frozen until somebody joins");
        self.act(id, "Cubel", ServerActionKind::ServerPause, "nobody was playing");
        Ok(())
    }

    /// Wait until a server is in one of these states.
    pub async fn reach(&self, id: &str, wanted: &[Status]) {
        let _ = self.live(id).status.subscribe().wait_for(|status| wanted.contains(status)).await;
    }

    pub fn events(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    fn tell(&self, id: &str, kind: Kind, data: BTreeMap<String, String>) {
        // Nobody may be listening.
        let _ = self.events.send(Event { server: id.to_owned(), kind, data });
    }

    /// Write down what happened in a server and because of whom.
    pub fn act(&self, id: &str, who: &str, kind: ServerActionKind, message: impl Into<String>) {
        let done = self.accounts.db.with(|tx| {
            tx.execute(
                "INSERT INTO actions (server_id, at, source, kind, message) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, chrono::Utc::now().timestamp_millis(), who, kind as i32, message.into()],
            )?;
            tx.execute(
                "DELETE FROM actions WHERE server_id = ?1 AND id <= (SELECT id FROM actions WHERE server_id = ?1
                 ORDER BY id DESC LIMIT 1 OFFSET ?2)",
                params![id, KEPT_ACTIONS],
            )
        });
        if let Err(error) = done {
            tracing::warn!("what happened in {id} was not written down: {error}");
        }
    }

    /// The last things that happened in a server, from the oldest.
    pub fn actions(&self, id: &str, most: usize) -> Result<Vec<ServerAction>> {
        let mut all: Vec<ServerAction> = self.accounts.db.with(|tx| {
            tx.prepare(
                "SELECT id, at, source, kind, message FROM actions WHERE server_id = ?1 ORDER BY id DESC LIMIT ?2",
            )?
            .query_map(params![id, most as i64], |row| {
                let at: i64 = row.get(1)?;
                Ok(ServerAction {
                    id: row.get(0)?,
                    timestamp: Some(moment(at)),
                    source: row.get(2)?,
                    kind: row.get(3)?,
                    message: row.get(4)?,
                    server_id: id.to_owned(),
                    ..Default::default()
                })
            })?
            .collect::<rusqlite::Result<_>>()
        })?;
        all.reverse();
        Ok(all)
    }

    /// A server as the web shows it.
    pub fn show(&self, record: &Record) -> Server {
        let live = self.live(&record.config.id);
        let status = live.status();
        let seen = live.seen.lock();
        let mut server = record.config.clone();
        let routing = self.routing();
        if routing.serves(&server) {
            server.proxy_port = routing.listener(&server.proxy_listener_id).map_or(0, |listener| listener.port);
        }
        server.status = status as i32;
        server.data_path = self.home(&server.id).display().to_string();
        server.container_port = GAME_PORT.into();
        server.java_version = record.installed.as_ref().map_or(0, |installed| installed.java as i32);
        server.disk_usage = seen.disk.folder as i64;
        server.world_size = seen.disk.world as i64;
        server.disk_used = seen.disk.used as i64;
        server.disk_total = seen.disk.total as i64;
        if UP.contains(&status) {
            server.container_id = container(&server.id);
            server.cpu_cores = std::thread::available_parallelism().map_or(1, |cores| cores.get() as i32);
            server.cpu_percent = seen.usage.cpu_percent;
            server.memory_usage = (seen.usage.memory >> 20) as i64;
            server.cpu_throttle_percent = seen.usage.throttled_percent;
            if let Some(inside) = &seen.inside {
                let mega = f64::from(1 << 20);
                server.agent_connected = true;
                server.tps = inside.tps.min(20.0);
                server.mspt = inside.mspt;
                server.heap_used_mb = inside.heap as f64 / mega;
                server.heap_max_mb = inside.heap_most as f64 / mega;
                server.class_count = inside.classes;
            }
            server.restart_needed = !seen.fingerprint.is_empty() && seen.fingerprint != fingerprint(record, &routing);
            if let Some(ping) = &seen.ping {
                server.slp_available = true;
                server.slp_latency_ms = ping.milliseconds;
                server.players_online = ping.online;
                server.player_sample = ping.names.clone();
                server.max_players_slp = ping.most;
                server.motd = ping.motd.clone();
                server.server_version = ping.version.clone();
                server.protocol_version = ping.protocol;
                server.favicon = ping.favicon.clone();
            }
        }
        server
    }

    /// The last lines of the console, and those to come.
    pub fn console(&self, id: &str, tail: usize) -> (Vec<LogEntry>, broadcast::Receiver<LogEntry>) {
        let live = self.live(id);
        let console = live.console.lock();
        let first = console.len().saturating_sub(if tail == 0 { KEPT } else { tail });
        (console.iter().skip(first).cloned().collect(), live.news.subscribe())
    }

    pub fn clear_console(&self, id: &str) {
        self.live(id).console.lock().clear();
    }

    /// Ask something to the game, outside of its console.
    pub async fn ask(&self, id: &str, questions: &[&str]) -> anyhow::Result<Vec<String>> {
        use anyhow::Context;
        let live = self.live(id);
        anyhow::ensure!(matches!(live.status(), Status::Running | Status::Unhealthy), "the server is not running");
        let mut rcon = live.rcon.lock().await;
        let old = rcon.is_some();
        for again in [true, false] {
            if rcon.is_none() {
                let properties = self.files(id)?.read("server.properties", 1 << 20)?;
                let password = settings::in_file(&String::from_utf8_lossy(&properties), "rcon.password");
                let port = self.engine.port(&container(id), rcon::PORT).await?.context("there is no remote console")?;
                *rcon = Some(Rcon::connect(port, &password.unwrap_or_default()).await?);
            }
            let own = rcon.as_mut().context("there is no remote console")?;
            let mut answers = Vec::new();
            let done = async {
                for question in questions {
                    answers.push(own.ask(question).await?);
                }
                anyhow::Ok(())
            };
            match done.await {
                Ok(()) => return Ok(answers),
                Err(error) => {
                    *rcon = None;
                    // The connection of a server that was restarted is useless.
                    if !(old && again && answers.is_empty()) {
                        return Err(error);
                    }
                }
            }
        }
        anyhow::bail!("the game does not answer")
    }

    /// What can come next in a command.
    pub async fn complete(&self, id: &str, command: &str) -> Vec<CommandToken> {
        let Ok(record) = self.find(id) else { return Vec::new() };
        if command.len() > 256 || command.chars().any(char::is_control) {
            return Vec::new();
        }
        let question = format!("{}{}", players::prefix(record.config.mod_loader()), completion::question(command).0);
        let help = self.ask(id, &[&question]).await.unwrap_or_default().pop().unwrap_or_default();
        let inside: Vec<String> = self.inside(id).into_keys().collect();
        completion::tokens(&help, command, &inside)
    }

    /// Who is inside and since when in milliseconds, and where they join from.
    pub fn inside(&self, id: &str) -> BTreeMap<String, (i64, Option<SocketAddr>)> {
        let live = self.live(id);
        let seen = live.seen.lock();
        let from = |name: &str| seen.behind.get(name).or_else(|| seen.addresses.get(name)).copied();
        seen.players.iter().map(|(name, since)| (name.clone(), (*since, from(name)))).collect()
    }

    /// Advice about a server.
    pub fn findings(&self, id: &str) -> Result<Vec<PerformanceFinding>> {
        let record = self.find(id)?;
        let mut crashes = self.actions(id, 500)?;
        let kinds = [ServerActionKind::ServerCrash, ServerActionKind::ServerOom];
        let since = now() - 24 * 3600;
        crashes
            .retain(|one| kinds.contains(&one.kind()) && one.timestamp.as_ref().is_some_and(|at| at.seconds > since));
        let report = self.report(id, since);
        let backup = self.accounts.db.with(|tx| {
            tx.query_row("SELECT max(created_at) FROM backups WHERE server_id = ?1", [id], |row| row.get(0))
        })?;
        let mut found = health::look(&health::View {
            server: &self.show(&record),
            settings: &record.settings,
            samples: &self.metrics.recent(id, 600),
            crashes: &crashes,
            report: report.as_deref(),
            doctor: doctor::state(&self.accounts.db, id).incident.as_ref(),
            backup,
            now: now(),
        });
        let hidden: HashMap<String, String> = self.accounts.db.with(|tx| {
            tx.prepare("SELECT finding, epoch FROM dismissed WHERE server_id = ?1")?
                .query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<rusqlite::Result<_>>()
        })?;
        found.iter_mut().for_each(|one| one.dismissed = hidden.get(&one.id) == Some(&one.epoch));
        Ok(found)
    }

    /// Read what the agent wrote.
    fn read_agent(&self, id: &str) -> Option<Inside> {
        let raw = Rooted::open(&self.run.join(id)).ok()?.read("live.json", 4096).ok()?;
        let inside: Inside = serde_json::from_slice(&raw).ok()?;
        let age = chrono::Utc::now().timestamp_millis() - inside.at;
        (age.abs() < 3 * STEP * 1000).then_some(inside)
    }

    /// Take note of how a running server is.
    fn sample(&self, id: &str, live: &Live) {
        let count = &live.count;
        let sample = {
            let mut seen = live.seen.lock();
            seen.inside = self.read_agent(id);
            let inside = seen.inside.clone().unwrap_or_default();
            let passed = [&count.to_server, &count.to_client, &count.logins].map(|own| own.load(Relaxed));
            let before = std::mem::replace(&mut seen.passed, passed);
            let mega = f64::from(1 << 20);
            MetricsSample {
                timestamp: Some(time(now())),
                server_id: id.to_owned(),
                tps: inside.tps.min(20.0),
                mspt: inside.mspt,
                players: seen.ping.as_ref().map_or(seen.players.len() as i32, |ping| ping.online),
                cpu_percent: seen.usage.cpu_percent,
                memory_mb: seen.usage.memory as f64 / mega,
                disk_bytes: seen.disk.folder as i64,
                heap_used_mb: inside.heap as f64 / mega,
                proxy_active_conns: count.active.load(Relaxed),
                proxy_bytes_in: passed[0] - before[0],
                proxy_bytes_out: passed[1] - before[1],
                proxy_logins: passed[2] - before[2],
                gc_pause_count: inside.gc_count,
                gc_pause_total_ms: inside.gc_total,
                gc_pause_max_ms: inside.gc_most,
                resolution: STEP as i32,
                ..Default::default()
            }
        };
        if let Err(error) = self.metrics.add(&self.accounts.db, sample) {
            tracing::warn!("server {id}: {}", error.message);
        }
    }

    /// Write a command in the console.
    pub async fn command(self: &Arc<Self>, id: &str, command: &str) -> Result<()> {
        let command = command.trim();
        let command = command.strip_prefix('/').unwrap_or(command);
        if command.is_empty() || command.len() > MOST_COMMAND || command.chars().any(char::is_control) {
            return Err(wrong("the command must be one line"));
        }
        let live = self.live(id);
        if !UP.contains(&live.status()) {
            return Err(not_now("the server is not running"));
        }
        live.write(entry(chrono::Utc::now().timestamp_millis(), "command", "info", command.to_owned()));
        if command == "stop" {
            // So that nobody takes it for a failure.
            return self.stop(id);
        }
        self.rouse(id).await?;
        self.engine.input(&container(id), command).await.map_err(|error| {
            tracing::warn!("command for {id}: {error:#}");
            Error::new(Code::Unavailable, "the console of the server does not answer")
        })
    }

    /// Begin to start a server. What follows is told in its console.
    pub fn start(self: &Arc<Self>, id: &str) -> Result<()> {
        let record = self.find(id)?;
        if !flag(&record.settings, "eula") {
            return Err(not_now("accept the Minecraft EULA in the settings of the server first"));
        }
        let live = self.live(id);
        if !live.turn(DOWN, Status::Provisioning) {
            return Err(not_now("the server is already running"));
        }
        let (servers, id) = (self.clone(), id.to_owned());
        // Holding the lock, the task cannot end before it is written down.
        let mut work = live.work.lock();
        let task = tokio::spawn({
            let live = live.clone();
            async move {
                if let Err(error) = servers.prepare(&id, &live).await {
                    tracing::warn!("server {id} did not start: {error:#}");
                    live.say("error", format!("the server did not start: {error:#}"));
                    live.turn(&[Status::Provisioning], Status::Error);
                    return;
                }
                // From here on it is stopped, not left halfway.
                live.work.lock().take();
                servers.follow(id, live).await;
            }
        });
        *work = Some(task.abort_handle());
        Ok(())
    }

    /// Everything before the game itself runs.
    async fn prepare(&self, id: &str, live: &Live) -> anyhow::Result<()> {
        use anyhow::Context;
        let _files = match live.files.clone().try_lock_owned() {
            Ok(files) => files,
            Err(_) => {
                live.say("info", "waiting for what is being done with its files");
                live.files.clone().lock_owned().await
            }
        };
        let mut record = self.find(id)?;
        let home = self.home(id);
        std::fs::create_dir_all(&home)?;
        let folder = Rooted::open(&home)?;
        let progress = |line: String| live.say("info", line);
        self.prepare_pack(&mut record, live, &home, &progress).await?;
        let wanted = Wanted {
            id: id.into(),
            loader: record.config.mod_loader(),
            mc_version: record.config.mc_version.clone(),
            java: java_of(&record.config.docker_image),
        };
        let ready = |had: &Installed| self.installer.is_ready(&folder, had, &wanted, &record.settings);
        let installed = match record.installed.clone().filter(ready) {
            Some(installed) if !flag(&record.settings, "forceProvision") => installed,
            _ => self.installer.install(&home, &wanted, &record.settings, &progress).await?,
        };
        record.installed = Some(installed.clone());

        let old = match folder.read("server.properties", 1 << 20) {
            Ok(raw) => String::from_utf8_lossy(&raw).into_owned(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error).context("server.properties"),
        };
        let password = match text(&record.settings, "rconPassword") {
            "" => crypto::new_secret(),
            own => own.to_owned(),
        };
        let new = settings::server_properties(&old, &record.config, &record.settings, &password);
        folder.write("server.properties", new.as_bytes()).context("server.properties")?;
        let routing = self.routing();
        if matches!(record.config.mod_loader(), ModLoader::Paper | ModLoader::Folia | ModLoader::Purpur) {
            proxy::tell_paper(&folder, &record.settings, routing.serves(&record.config))?;
            if flag(&record.settings, "enableAutopause") {
                forget_time(&folder)?;
            }
        }
        folder.write("eula.txt", b"eula=true\n").context("eula.txt")?;

        let run = self.run.join(id);
        let _ = std::fs::remove_dir_all(&run);
        std::fs::create_dir_all(&run)?;
        if std::fs::read(&self.agent).ok().as_deref() != Some(AGENT) {
            // In one step: other servers may be reading it.
            let half = self.agent.with_extension("new");
            std::fs::write(&half, AGENT)?;
            std::fs::rename(&half, &self.agent)?;
        }
        let spec = self.spec(&record, &installed, &routing);
        let started = Some(time(now()));
        self.accounts.db.with(|tx| {
            let mut kept = find(tx, id)?;
            kept.installed = record.installed.clone();
            kept.config.last_started = started;
            settings::forget_ephemeral(&mut kept.settings);
            save(tx, &kept)
        })?;
        self.engine.pull(&spec.image, &progress).await?;
        live.say("info", format!("{BEGINS}{}", installed.java));
        self.engine.run(&spec).await?;
        {
            let mut seen = live.seen.lock();
            seen.ping = None;
            seen.inside = None;
            seen.fingerprint = spec.fingerprint;
        }
        if live.turn(&[Status::Provisioning], Status::Starting) {
            self.tell(id, Kind::ServerStart, BTreeMap::new());
            Ok(())
        } else {
            // Somebody stopped it meanwhile.
            self.engine.remove(&container(id)).await
        }
    }

    /// Install the modpack that somebody chose, unless it is there already.
    async fn prepare_pack(
        &self,
        record: &mut Record,
        live: &Live,
        home: &Path,
        progress: Progress<'_>,
    ) -> anyhow::Result<()> {
        let (id, version) = (record.config.modpack_id.clone(), record.config.modpack_version_id.clone());
        let there = record.pack.as_ref().is_some_and(|had| had.id == id && had.version == version);
        if id.is_empty() || (there && !flag(&record.settings, "forceProvision")) {
            return Ok(());
        }
        if record.pack.as_ref().is_some_and(|had| had.version != version || had.id != id) {
            use anyhow::Context;
            progress("copying the whole server before the update".into());
            let order = Order { scope: BackupScope::Full, reason: BackupReason::BeforeUpdate, ..Default::default() };
            self.back_up_held(&record.config.id, live, order).await.context("the backup before the update")?;
        }
        let kept = self.accounts.db.with(|tx| kept::list(tx, &record.config.id))?;
        let job = packs::Job {
            installer: &self.installer,
            home,
            settings: &record.settings,
            id: &id,
            version: &version,
            had: record.pack.as_ref(),
            kept: &kept,
            progress,
        };
        let (contents, pack) = self.packs.install(job).await?;
        *record = self.accounts.db.with(|tx| {
            let mut kept = find(tx, &record.config.id)?;
            kept.config.set_mod_loader(contents.loader);
            kept.config.mc_version = contents.mc_version;
            match contents.loader_version {
                version if version.is_empty() => kept.settings.remove("loaderVersion"),
                version => kept.settings.insert("loaderVersion".into(), version),
            };
            kept.pack = Some(pack);
            save(tx, &kept)?;
            Ok::<_, Error>(kept)
        })?;
        Ok(())
    }

    /// Look for newer versions of the modpacks of the servers.
    pub async fn look_for_updates(&self) -> anyhow::Result<()> {
        let mut known: HashMap<String, Vec<Version>> = HashMap::new();
        for record in self.list()? {
            let config = &record.config;
            if config.modpack_id.is_empty() || config.modpack_id.starts_with("upload:") {
                continue;
            }
            if !known.contains_key(&config.modpack_id) {
                match self.packs.versions(&config.modpack_id).await {
                    Ok(all) => known.insert(config.modpack_id.clone(), all),
                    Err(error) => {
                        tracing::warn!("updates of {}: {error:#}", config.modpack_id);
                        continue;
                    }
                };
            }
            let new = newer(&known[&config.modpack_id], &config.modpack_version_id);
            let id = new.map(|new| new.id.clone()).unwrap_or_default();
            if id == config.modpack_update_version_id {
                continue;
            }
            self.accounts.db.with(|tx| {
                let mut kept = find(tx, &config.id)?;
                kept.config.modpack_update_version_id = id;
                kept.config.modpack_update_version_name = new.map(|new| new.name.clone()).unwrap_or_default();
                kept.config.modpack_update_file_date = new.and_then(|new| new.date);
                save(tx, &kept)
            })?;
        }
        Ok(())
    }

    fn spec(&self, record: &Record, installed: &Installed, routing: &Routing) -> Spec {
        let (config, settings) = (&record.config, &record.settings);
        let mut command = vec!["java".to_owned()];
        let mut mounts = Vec::new();
        if flag(settings, "enableAgent") {
            command.push(format!("-javaagent:{AGENT_THERE}={RUN_THERE}"));
            mounts.push(Mount { source: self.agent.clone(), target: AGENT_THERE.into(), read_only: true });
            mounts.push(Mount { source: self.run.join(&config.id), target: RUN_THERE.into(), read_only: false });
        }
        command.extend(settings::java_arguments(config, settings, installed.java));
        let custom = text(settings, "customJarExec");
        match &installed.launch {
            _ if !custom.is_empty() => command.extend(custom.split_whitespace().map(str::to_owned)),
            Launch::Jar(jar) => command.extend(["-jar".to_owned(), jar.clone()]),
            Launch::Arguments(file) => command.push(format!("@{file}")),
        }
        command.push("nogui".into());
        command.extend(text(settings, "extraArgs").split_whitespace().map(str::to_owned));

        let overrides = config.docker_overrides.clone().unwrap_or_default();
        let mut environment = vec![format!("TZ={}", text(settings, "tz")), format!("HOME={HOME}")];
        environment.extend(overrides.environment.iter().map(|(name, value)| format!("{name}={value}")));
        let mut ports =
            vec![Port { host: config.port as u16, container: GAME_PORT, udp: false, local: routing.serves(config) }];
        ports.push(Port { host: 0, container: rcon::PORT, udp: false, local: true });
        ports.extend(config.additional_ports.iter().map(|port| Port {
            host: port.host_port as u16,
            container: port.container_port as u16,
            udp: port.protocol == ModuleProtocol::Udp as i32,
            local: routing.config.enabled && is_page(port),
        }));
        mounts.extend(overrides.volumes.into_iter().map(|volume| Mount {
            source: volume.source.into(),
            target: volume.target,
            read_only: volume.read_only,
        }));
        Spec {
            name: container(&config.id),
            image: java_image(installed.java),
            command,
            environment,
            home: self.home(&config.id),
            mounts,
            ports,
            memory_mb: config.memory as u32,
            cpus: overrides.cpu_limit,
            sees: Vec::new(),
            foreign: false,
            fingerprint: fingerprint(record, routing),
        }
    }

    /// Watch a running server until it ends.
    async fn follow(self: Arc<Self>, id: String, live: Arc<Live>) {
        let name = container(&id);
        {
            let mut seen = live.seen.lock();
            seen.players.clear();
            seen.addresses.clear();
            seen.empty = Some((Instant::now(), false));
        }
        let watching = tokio::spawn(self.clone().watch(id.clone(), live.clone()));
        let mut last = 0;
        let state = loop {
            let mut lines = self.engine.lines(&name, KEPT as u32);
            while let Some((at, message)) = lines.next().await {
                // After losing the thread, the old lines come again.
                if at < last {
                    continue;
                }
                last = at;
                self.read_line(&id, &live, (at, message));
            }
            last += 1;
            match self.engine.state(&name).await {
                Ok(Some(state)) if state.running => {}
                Ok(state) => break state.unwrap_or_default(),
                Err(error) => tracing::warn!("server {id}: {error:#}"),
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        };
        watching.abort();
        *live.rcon.lock().await = None;
        {
            let mut seen = live.seen.lock();
            seen.ping = None;
            seen.inside = None;
            seen.players.clear();
            seen.behind.clear();
        }
        let status = live.status();
        // Many loaders end without an error when a mod fails.
        let good = state.exit_code == 0 && !state.out_of_memory && status != Status::Starting;
        if status == Status::Stopping || good {
            self.tell(&id, Kind::ServerStop, BTreeMap::new());
            live.say("info", "the server stopped");
            live.status.send_replace(Status::Stopped);
            return;
        }
        let why = if state.out_of_memory {
            "it needed more memory than it has".to_owned()
        } else if state.exit_code == 0 {
            "it ended before being ready".to_owned()
        } else {
            format!("it ended with the code {}", state.exit_code)
        };
        self.tell(&id, Kind::ServerStop, BTreeMap::from([("detail".into(), why.clone())]));
        live.say("error", format!("the server failed: {why}"));
        let kind = if state.out_of_memory { ServerActionKind::ServerOom } else { ServerActionKind::ServerCrash };
        self.act(&id, "Cubel", kind, why);
        if status == Status::Starting && !state.out_of_memory {
            live.status.send_replace(Status::Error);
            let verdict = doctor::treat(&self, &id, &self.last_words(&id, &live)).await;
            match verdict {
                Ok(Verdict::Again) => {
                    live.say("info", "starting it again");
                    if let Err(error) = self.start(&id) {
                        live.say("error", error.message);
                    }
                    return;
                }
                Ok(Verdict::Hopeless) => return,
                Ok(Verdict::Unknown) => {}
                Err(error) => live.say("warn", format!("the Doctor could not look at it: {}", error.message)),
            }
        }
        let again = {
            let mut seen = live.seen.lock();
            seen.failures.retain(|at| at.elapsed() < RESTARTS_WITHIN);
            seen.failures.push_back(Instant::now());
            seen.failures.len() <= RESTARTS
        };
        live.status.send_replace(Status::Error);
        if again {
            live.say("warn", "starting it again");
            if let Err(error) = self.start(&id) {
                live.say("error", error.message);
            }
        }
    }

    /// What a server said since it was started, and its crash report.
    fn last_words(&self, id: &str, live: &Live) -> String {
        let (mut said, began) = {
            let console = live.console.lock();
            let first = console.iter().rposition(|line| line.source == "panel" && line.message.starts_with(BEGINS));
            let first = first.unwrap_or(0);
            let began = console.get(first).and_then(|line| line.timestamp).map_or(0, |at| at.seconds);
            let lines = console.iter().skip(first).filter(|line| line.source == "server");
            (lines.map(|line| line.message.as_str()).collect::<Vec<_>>().join("\n"), began)
        };
        if let Some(report) = self.report(id, began) {
            said.push('\n');
            said.push_str(&report);
        }
        said
    }

    /// The last crash report since then.
    fn report(&self, id: &str, since: i64) -> Option<String> {
        let files = self.files(id).ok()?;
        let all = files.entries("crash-reports").ok()?;
        let last = all.into_iter().filter(|one| one.file && one.modified >= since).max_by_key(|one| one.modified)?;
        let raw = files.read(&format!("crash-reports/{}", last.name), 4 << 20).ok()?;
        Some(String::from_utf8_lossy(&raw).into_owned())
    }

    fn read_line(&self, id: &str, live: &Live, (at, message): Line) {
        // When the panel starts, the console repeats what already happened.
        let new = chrono::Utc::now().timestamp_millis() - at < 60_000;
        if message.contains("Done (") && message.contains("For help") {
            self.healthy(id, live, &[Status::Starting], new);
        }
        // The panel itself, each time that it asks something.
        if message.contains("Thread RCON Client /") {
            return;
        }
        if let Some((name, address)) = players::login(&message) {
            live.seen.lock().addresses.insert(name, address);
        }
        let event = events::read(&message, |name| live.seen.lock().players.contains_key(name));
        let level = level(&message);
        live.write(entry(at, "server", level, message));
        let Some((kind, mut data)) = event else { return };
        {
            let mut seen = live.seen.lock();
            let player = data["player"].clone();
            match kind {
                Kind::PlayerJoin => {
                    seen.empty = None;
                    seen.players.insert(player, at);
                }
                Kind::PlayerLeave => {
                    seen.players.remove(&player);
                    seen.addresses.remove(&player);
                    seen.behind.remove(&player);
                    if seen.players.is_empty() {
                        seen.empty = Some((Instant::now(), true));
                    }
                }
                _ => {}
            }
            data.insert("players".into(), seen.players.len().to_string());
        }
        if new {
            self.tell(id, kind, data);
        }
    }

    fn healthy(&self, id: &str, live: &Live, from: &[Status], new: bool) -> bool {
        let changed = live.turn(from, Status::Running);
        if changed && new {
            doctor::worked(self, id);
            self.tell(id, Kind::ServerHealthy, BTreeMap::new());
        }
        changed
    }

    /// Look every few seconds at how a running server is doing.
    async fn watch(self: Arc<Self>, id: String, live: Arc<Live>) {
        let (mut quiet, name) = (0, container(&id));
        loop {
            let Ok(record) = self.find(&id) else { return };
            let address = SocketAddr::from((Ipv4Addr::LOCALHOST, record.config.port as u16));
            if live.status() == Status::Paused {
                // It does not answer, nor uses anything.
                live.seen.lock().usage.cpu_percent = 0.0;
                self.sample(&id, &live);
                self.tire(&id, &record, &live).await;
                tokio::time::sleep(LOOK).await;
                continue;
            }
            let (usage, ping) = tokio::join!(self.engine.usage(&name), ping::ask(address, self.expects_header(&id)));
            // The answer of one that froze meanwhile says nothing.
            if live.status() == Status::Paused {
                continue;
            }
            quiet = if ping.is_ok() { 0 } else { quiet + 1 };
            match &ping {
                Ok(_) if live.status() == Status::Starting => self.healthy(&id, &live, &[Status::Starting], true),
                Ok(_) => live.turn(&[Status::Unhealthy], Status::Running),
                // The question can be turned off in the settings.
                Err(_) if quiet >= 6 && flag(&record.settings, "enableStatus") => {
                    live.turn(&[Status::Running], Status::Unhealthy)
                }
                Err(_) => false,
            };
            let old = {
                let mut seen = live.seen.lock();
                seen.ping = ping.ok();
                seen.usage = usage.unwrap_or_default();
                seen.disk_at.is_none_or(|at| at.elapsed() > LOOK_DISK)
            };
            if old {
                self.measure(&record, &live).await;
            }
            self.sample(&id, &live);
            {
                let mut seen = live.seen.lock();
                // What the game answers counts more than the console.
                if seen.ping.as_ref().is_some_and(|ping| ping.online > 0) {
                    seen.empty = None;
                } else if seen.empty.is_none() && seen.players.is_empty() {
                    seen.empty = Some((Instant::now(), true));
                }
            }
            self.tire(&id, &record, &live).await;
            tokio::time::sleep(LOOK).await;
        }
    }

    /// Freeze or stop a server where nobody plays for a while.
    async fn tire(self: &Arc<Self>, id: &str, record: &Record, live: &Live) {
        let settings = &record.settings;
        let Some((since, before)) = live.seen.lock().empty else { return };
        let over = |name: &str| {
            let key = format!("{name}Timeout{}", if before { "Est" } else { "Init" });
            since.elapsed() > Duration::from_secs(number(settings, &key).max(60))
        };
        if !matches!(live.status(), Status::Running | Status::Paused) {
            return;
        }
        if flag(settings, "enableAutostop") && over("autostop") {
            live.say("info", "nobody is playing: stopping the server to save memory");
            self.act(id, "Cubel", ServerActionKind::ServerStop, "nobody was playing");
            let _ = self.stop(id);
        } else if flag(settings, "enableAutopause")
            && over("autopause")
            // Only the proxy can wake it.
            && self.routing().serves(&record.config)
            && live.status() == Status::Running
            && let Err(error) = self.pause(id, live).await
        {
            tracing::warn!("server {id} was not frozen: {error:#}");
        }
    }

    async fn measure(&self, record: &Record, live: &Live) {
        let (home, world) = (self.home(&record.config.id), text(&record.settings, "level").to_owned());
        let disk = tokio::task::spawn_blocking(move || {
            let world =
                [String::new(), "_nether".into(), "_the_end".into()].map(|end| home.join(format!("{world}{end}")));
            let space = rustix::fs::statvfs(&home).ok();
            let bytes = |blocks: u64| space.as_ref().map_or(0, |space| blocks * space.f_frsize);
            Disk {
                folder: size(&home),
                world: world.iter().map(|folder| size(folder)).sum(),
                used: space.as_ref().map_or(0, |space| bytes(space.f_blocks - space.f_bfree)),
                total: space.as_ref().map_or(0, |space| bytes(space.f_blocks)),
            }
        });
        let disk = disk.await.unwrap_or_default();
        let mut seen = live.seen.lock();
        seen.disk = disk;
        seen.disk_at = Some(Instant::now());
    }

    /// Begin to stop a server, letting it save the world.
    pub fn stop(self: &Arc<Self>, id: &str) -> Result<()> {
        let record = self.find(id)?;
        let live = self.live(id);
        if live.turn(&[Status::Provisioning], Status::Stopping) {
            if let Some(work) = live.work.lock().take() {
                work.abort();
            }
            let (servers, id) = (self.clone(), id.to_owned());
            tokio::spawn(async move {
                for name in [job_name(&id), container(&id)] {
                    if let Err(error) = servers.engine.remove(&name).await {
                        tracing::warn!("{name}: {error:#}");
                    }
                }
                live.say("info", "the start was cancelled");
                live.status.send_replace(Status::Stopped);
            });
            return Ok(());
        }
        let paused = live.turn(&[Status::Paused], Status::Stopping);
        if !paused && !live.turn(UP, Status::Stopping) {
            return Err(not_now("the server is not running"));
        }
        let patience = Duration::from_secs(number(&record.settings, "stopDuration").clamp(5, 600));
        let (servers, id) = (self.clone(), id.to_owned());
        tokio::spawn(async move {
            let name = container(&id);
            live.say("info", "stopping the server");
            if paused {
                let _freezing = live.freezing.lock().await;
                if let Err(error) = servers.engine.resume(&name).await {
                    tracing::warn!("server {id}: {error:#}");
                }
            }
            let asked = servers.engine.input(&name, "stop").await;
            let patience = if asked.is_ok() { patience } else { Duration::ZERO };
            if tokio::time::timeout(patience, live.ended()).await.is_err() {
                live.say("warn", "it did not stop when asked: ending it");
                if let Err(error) = servers.engine.stop(&name, Duration::from_secs(20)).await {
                    live.say("error", format!("it could not be stopped: {error:#}"));
                    // It can be tried again.
                    live.turn(&[Status::Stopping], Status::Unhealthy);
                }
            }
        });
        Ok(())
    }

    /// Stop it if it runs, and start it.
    pub fn restart(self: &Arc<Self>, id: &str) -> Result<()> {
        let live = self.live(id);
        if DOWN.contains(&live.status()) {
            return self.start(id);
        }
        self.stop(id)?;
        self.tell(id, Kind::ServerRestart, BTreeMap::new());
        let (servers, id) = (self.clone(), id.to_owned());
        tokio::spawn(async move {
            live.ended().await;
            if let Err(error) = servers.start(&id) {
                live.say("error", error.message);
            }
        });
        Ok(())
    }

    /// Remove a server with everything it has.
    pub async fn delete(self: &Arc<Self>, id: &str) -> Result<()> {
        self.find(id)?;
        let live = self.live(id);
        let _files = live.files.try_lock().map_err(|_| not_now("something is using the files of the server: wait"))?;
        if !live.turn(DOWN, Status::Stopping) {
            return Err(not_now("stop the server before deleting it"));
        }
        self.tell(id, Kind::ServerDelete, BTreeMap::new());
        let folders = [self.home(id), self.backups_of(id), self.run.join(id)];
        let done = async {
            self.engine.remove(&container(id)).await?;
            tokio::task::spawn_blocking(move || {
                folders.into_iter().try_for_each(|folder| match std::fs::remove_dir_all(folder) {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                    _ => Ok(()),
                })
            })
            .await??;
            anyhow::Ok(())
        };
        if let Err(error) = done.await {
            live.status.send_replace(Status::Error);
            return Err(error.into());
        }
        self.accounts.db.with(|tx| {
            tx.execute("DELETE FROM permissions WHERE object_id = ?1", [id])?;
            tx.execute("DELETE FROM settings WHERE key = ?1", [format!("gate.{id}")])?;
            tx.execute("DELETE FROM servers WHERE id = ?1", [id])
        })?;
        self.live.lock().remove(id);
        self.metrics.forget(id);
        Ok(())
    }

    /// Take up again the servers that went on without the panel, and start
    /// those that start with it.
    pub async fn resume(self: &Arc<Self>) -> Result<()> {
        for record in self.list()? {
            let id = record.config.id.clone();
            let live = self.live(&id);
            // An installer that the last panel left running.
            self.engine.remove(&job_name(&id)).await?;
            match self.engine.state(&container(&id)).await? {
                Some(state) if state.running => {
                    if state.paused {
                        self.engine.resume(&container(&id)).await?;
                    }
                    live.seen.lock().fingerprint = state.fingerprint;
                    live.status.send_replace(Status::Starting);
                    tokio::spawn(self.clone().follow(id, live));
                }
                _ if record.config.auto_start => {
                    if let Err(error) = self.start(&id) {
                        live.say("error", error.message);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Before the panel ends: stop the servers that do not go on without it.
    pub async fn close(self: &Arc<Self>) -> Result<()> {
        let mut waiting = Vec::new();
        for record in self.list()? {
            let live = self.live(&record.config.id);
            let installing = live.status() == Status::Provisioning;
            if !DOWN.contains(&live.status()) && (installing || !record.config.detached) {
                let _ = self.stop(&record.config.id);
                waiting.push(live);
            } else {
                // Nobody could wake it.
                self.rouse(&record.config.id).await?;
            }
        }
        for live in waiting {
            live.ended().await;
        }
        Ok(())
    }
}

/// Paper thinks that a server that was frozen has hung, and ends it.
fn forget_time(files: &Rooted) -> anyhow::Result<()> {
    use crate::leaves::{Format, set};
    const FILE: &str = "spigot.yml";
    match files.read(FILE, 4 << 20) {
        Ok(raw) => {
            let old = String::from_utf8(raw)?;
            let (new, _) = set(Format::Yaml, &old, &[("settings.timeout-time".into(), "0".into())])?;
            if new != old {
                files.write(FILE, new.as_bytes())?;
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            files.write(FILE, b"settings:\n  timeout-time: 0\n")?;
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

/// The bytes of a folder, without following links.
fn size(folder: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(folder) else { return 0 };
    let sizes = entries.flatten().map(|entry| match entry.metadata() {
        Ok(meta) if meta.is_dir() => size(&entry.path()),
        Ok(meta) => meta.len(),
        Err(_) => 0,
    });
    sizes.sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{DockerOverrides, NetworkPort, VolumeMount};

    fn server(id: &str, port: i32) -> Server {
        Server { id: id.into(), name: id.into(), port, ..Default::default() }
    }

    fn record(config: Server) -> Record {
        Record { config, settings: Settings::new(), installed: None, pack: None }
    }

    #[test]
    fn two_servers_do_not_share_a_port() {
        let one = NetworkPort {
            host_port: 24454,
            container_port: 24454,
            protocol: ModuleProtocol::Udp as i32,
            ..Default::default()
        };
        let others = [record(Server { additional_ports: vec![one.clone()], ..server("a", 25565) })];
        assert!(check(&mut server("b", 25565), &others).is_err());
        assert!(check(&mut server("a", 25565), &others).is_ok());
        assert!(check(&mut server("b", 24454), &others).is_ok(), "one is TCP and the other UDP");
        assert!(check(&mut Server { additional_ports: vec![one], ..server("b", 25566) }, &others).is_err());
        assert!(check(&mut server("b", 80), &others).is_err());
        assert_ne!(free_port(&others, &Routing::default(), &[]), Some(25565));
    }

    #[test]
    fn completes_and_limits_the_memory() {
        let mut one = Server { memory: 2048, ..server("a", 25565) };
        check(&mut one, &[]).unwrap();
        assert_eq!((one.memory_min, one.memory_max, one.max_players), (1024, 1536, 20));
        assert!(check(&mut Server { memory: 512, ..server("a", 25565) }, &[]).is_err());
        assert!(check(&mut Server { memory: 2048, memory_max: 2000, ..server("a", 25565) }, &[]).is_err());
    }

    #[test]
    fn additional_folders_do_not_hide_another_path() {
        let with = |source: &str, target: &str| {
            let volume = VolumeMount { source: source.into(), target: target.into(), ..Default::default() };
            let overrides = DockerOverrides { volumes: vec![volume], ..Default::default() };
            check(&mut Server { docker_overrides: Some(overrides), ..server("a", 25565) }, &[]).is_ok()
        };
        assert!(with("/srv/maps", "/data/maps") && with("/srv/maps", "/maps"));
        for (source, target) in [("maps", "/maps"), ("/a", "/data"), ("/a", "/"), ("/a/../b", "/c"), ("/a:/b", "/c")] {
            assert!(!with(source, target), "{source} {target}");
        }
    }

    #[test]
    fn knows_the_level_of_a_line() {
        assert_eq!(level("[10:00:00] [Server thread/WARN]: Can't keep up!"), "warn");
        assert_eq!(level("[10:00:00 ERROR]: Could not load"), "error");
        assert_eq!(level("[10:00:00] [Server thread/INFO]: <joel> ERROR"), "info");
        assert_eq!(level(&"ñ".repeat(200)), "info");
    }
}
