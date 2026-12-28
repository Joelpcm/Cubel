//! Modules: programs that go along with a server, each in its own container.
//!
//! They find the ports of their server as if they were inside it, and nothing
//! else of this machine. Players that arrive through one can wake the server.

use crate::{
    accounts::{Accounts, time},
    connect::{Code, Error, Result},
    crypto,
    db::now,
    engine::{Engine, HOME, Mount, Port, Spec, Usage},
    events::Event,
    proto::{
        LogEntry, Module, ModuleConfigField as Field, ModuleConfigFieldType as FieldKind, ModuleEventAction as Action,
        ModuleEventHook as Hook, ModuleProtocol, ModuleStatus as Status, ModuleTemplate, NetworkPort, Server,
        TriggeredEventType as Event_, VolumeMount,
    },
    proxy::Proxy,
    recipes::{self, Made},
    rooted::Rooted,
    routing::{Routing, is_page, lan_ip, names},
    servers::{self, DOWN as SERVER_DOWN, Record, Servers, entry, ports as server_ports},
    settings::{GAME_PORT, text},
};
use futures_util::StreamExt;
use parking_lot::Mutex;
use regex::Regex;
use rusqlite::{OptionalExtension, Transaction, params};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock, Weak},
    time::{Duration, Instant},
};
use tokio::{io::AsyncReadExt, net::TcpStream, sync::broadcast::error::RecvError, sync::watch, time::timeout};

const KEPT: usize = 1000;
const RESTARTS: usize = 3;
const RESTARTS_WITHIN: Duration = Duration::from_secs(600);
const GRACE: Duration = Duration::from_secs(20);
const ANSWERS_WITHIN: Duration = Duration::from_secs(180);
const MOST_DELAY: i32 = 3600;
/// What is shown in the place of a password.
pub const HIDDEN: &str = "••••••••";
const DOWN: &[Status] = &[Status::Stopped, Status::Error];
const UP: &[Status] = &[Status::Starting, Status::Running];

type Values = BTreeMap<String, String>;

struct Live {
    status: watch::Sender<Status>,
    console: Mutex<VecDeque<LogEntry>>,
    seen: Mutex<Seen>,
    /// Preparing it, which can be left halfway.
    work: Mutex<Option<tokio::task::AbortHandle>>,
}

#[derive(Default)]
struct Seen {
    fingerprint: String,
    problem: String,
    failures: VecDeque<Instant>,
    /// It went down with its server, so it comes back with it.
    along: bool,
}

impl Live {
    fn status(&self) -> Status {
        *self.status.borrow()
    }

    fn turn(&self, from: &[Status], to: Status) -> bool {
        self.status.send_if_modified(|status| {
            let allowed = from.contains(status);
            if allowed {
                *status = to;
            }
            allowed
        })
    }

    fn write(&self, entry: LogEntry) {
        let mut console = self.console.lock();
        if console.len() == KEPT {
            console.pop_front();
        }
        console.push_back(entry);
    }

    fn say(&self, level: &str, message: impl Into<String>) {
        self.write(entry(chrono::Utc::now().timestamp_millis(), "panel", level, message.into()));
    }

    async fn reach(&self, wanted: &[Status]) -> Status {
        let mut status = self.status.subscribe();
        let reached = status.wait_for(|status| wanted.contains(status)).await;
        reached.map_or(Status::Stopped, |status| *status)
    }
}

pub struct Modules {
    accounts: Arc<Accounts>,
    servers: Arc<Servers>,
    engine: Arc<dyn Engine>,
    client: reqwest::Client,
    folder: PathBuf,
    live: Mutex<HashMap<String, Arc<Live>>>,
    proxy: OnceLock<Weak<Proxy>>,
}

fn wrong(what: impl Into<String>) -> Error {
    Error::new(Code::InvalidArgument, what)
}

fn not_now(what: impl Into<String>) -> Error {
    Error::new(Code::FailedPrecondition, what)
}

fn container(id: &str) -> String {
    format!("cubel-module-{id}")
}

fn read<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T> {
    serde_json::from_str(raw).map_err(|error| Error::internal(format!("a module cannot be read: {error}")))
}

pub fn list(tx: &Transaction) -> Result<Vec<Module>> {
    let rows: Vec<String> = tx
        .prepare("SELECT data FROM modules ORDER BY rowid")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    rows.iter().map(|raw| read(raw)).collect()
}

pub fn find(tx: &Transaction, id: &str) -> Result<Module> {
    let raw: Option<String> =
        tx.query_row("SELECT data FROM modules WHERE id = ?1", [id], |row| row.get(0)).optional()?;
    read(&raw.ok_or_else(|| Error::new(Code::NotFound, "there is no such module"))?)
}

fn save(tx: &Transaction, module: &Module) -> Result<()> {
    let data = serde_json::to_string(module).map_err(Error::internal)?;
    tx.execute(
        "INSERT INTO modules VALUES (?1, ?2, ?3) ON CONFLICT (id) DO UPDATE SET data = excluded.data",
        params![module.id, module.server_id, data],
    )?;
    Ok(())
}

/// Those that come with Cubel and those of the owner.
pub fn templates(tx: &Transaction) -> Result<Vec<ModuleTemplate>> {
    let rows: Vec<String> = tx
        .prepare("SELECT data FROM module_templates ORDER BY rowid")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let own = rows.iter().map(|raw| read(raw)).collect::<Result<Vec<_>>>()?;
    Ok(recipes::templates().into_iter().chain(own).collect())
}

pub fn template(tx: &Transaction, id: &str) -> Result<ModuleTemplate> {
    let found = templates(tx)?.into_iter().find(|template| template.id == id);
    found.ok_or_else(|| Error::new(Code::NotFound, "there is no such template"))
}

pub fn save_template(tx: &Transaction, template: &ModuleTemplate) -> Result<()> {
    let data = serde_json::to_string(template).map_err(Error::internal)?;
    tx.execute(
        "INSERT INTO module_templates VALUES (?1, ?2) ON CONFLICT (id) DO UPDATE SET data = excluded.data",
        params![template.id, data],
    )?;
    Ok(())
}

pub fn delete_template(tx: &Transaction, id: &str) -> Result<()> {
    if let Some(module) = list(tx)?.into_iter().find(|module| module.template_id == id) {
        return Err(not_now(format!("the module {} uses that template: delete it first", module.name)));
    }
    tx.execute("DELETE FROM module_templates WHERE id = ?1", [id])?;
    Ok(())
}

/// The ports of the machine that a module uses, and whether they are UDP.
fn ports(module: &Module) -> Vec<(i32, bool)> {
    let own = module.ports.iter().map(|port| (port.host_port, port.protocol == ModuleProtocol::Udp as i32));
    let mut own: Vec<_> = own.collect();
    if recipes::both_ways(&module.template_id) {
        own.extend(module.ports.iter().map(|port| (port.host_port, false)));
    }
    own
}

/// The ports of all the modules.
pub fn used_ports(tx: &Transaction) -> Result<Vec<i32>> {
    Ok(list(tx)?.iter().flat_map(ports).map(|(port, _)| port).collect())
}

/// Check that no module has the ports of a server.
pub fn leaves_free(tx: &Transaction, server: &Server) -> Result<()> {
    for module in list(tx)? {
        let own = ports(&module);
        if let Some((port, _)) = server_ports(server).find(|port| own.contains(port)) {
            let message = format!("the port {port} belongs to the module {}", module.name);
            return Err(Error::new(Code::AlreadyExists, message));
        }
    }
    Ok(())
}

/// Put the values in the place of their names: `{{server.name}}`.
fn fill(text: &str, values: &Values) -> Result<String> {
    let (mut out, mut rest) = (String::new(), text);
    while let Some(start) = rest.find("{{") {
        let end =
            rest[start..].find("}}").ok_or_else(|| wrong(format!("in {text:?} there is a {{{{ without its }}}}")))?;
        let name = rest[start + 2..start + end].trim();
        out += &rest[..start];
        out += values.get(name).ok_or_else(|| wrong(format!("there is no value called {name}")))?;
        rest = &rest[start + end + 2..];
    }
    Ok(out + rest)
}

/// Whether something such as `{{server.players_online}} == 0` is true.
fn holds(condition: &str, values: &Values) -> Result<bool> {
    if condition.trim().is_empty() {
        return Ok(true);
    }
    // Before the values, which could have one of these.
    let found = ["==", "!=", ">=", "<=", ">", "<"].iter().find_map(|sign| Some((*sign, condition.split_once(sign)?)));
    let (sign, (left, right)) =
        found.ok_or_else(|| wrong("a condition compares two values, such as {{server.players_online}} == 0"))?;
    let side = |raw: &str| fill(raw, values).map(|side| side.trim().trim_matches('"').to_owned());
    let (left, right) = (side(left)?, side(right)?);
    let order = match (left.parse::<f64>(), right.parse::<f64>()) {
        (Ok(left), Ok(right)) => left.partial_cmp(&right),
        _ => Some(left.cmp(&right)),
    };
    let order = order.ok_or_else(|| wrong("those values cannot be compared"))?;
    Ok(match sign {
        "==" => order.is_eq(),
        "!=" => order.is_ne(),
        ">=" => order.is_ge(),
        "<=" => order.is_le(),
        ">" => order.is_gt(),
        _ => order.is_lt(),
    })
}

fn plain(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !name.starts_with(|c: char| c.is_ascii_digit())
}

fn pattern(field: &Field) -> Result<Option<Regex>> {
    let built = (!field.regex.is_empty()).then(|| Regex::new(&field.regex)).transpose();
    built.map_err(|_| wrong(format!("the pattern of {} is not valid", field.env)))
}

/// Check a value of a field. What is empty is checked when starting.
fn check_value(field: &Field, value: &str) -> Result<()> {
    let label = if field.label.is_empty() { &field.env } else { &field.label };
    let bad = |why: &str| Err(wrong(format!("{label}: {why}")));
    if value.is_empty() || value.contains("{{") {
        return Ok(());
    }
    match field.r#type() {
        FieldKind::Int => {
            let Ok(number) = value.parse::<i64>() else { return bad("it has to be a number") };
            if field.min.is_some_and(|min| number < min.into()) || field.max.is_some_and(|max| number > max.into()) {
                return bad(&match (field.min, field.max) {
                    (Some(min), Some(max)) => format!("it goes from {min} to {max}"),
                    (Some(min), None) => format!("it has to be at least {min}"),
                    (_, max) => format!("it has to be at most {}", max.unwrap_or_default()),
                });
            }
        }
        FieldKind::Bool if !["true", "false"].contains(&value) => return bad("it is true or false"),
        FieldKind::Select if !field.options.iter().any(|option| option.value == value) => {
            return bad("choose one of the list");
        }
        _ => {}
    }
    if pattern(field)?.is_some_and(|pattern| !pattern.is_match(value)) {
        return bad(if field.regex_message.is_empty() {
            "that is not how it is written"
        } else {
            &field.regex_message
        });
    }
    Ok(())
}

/// What cannot be empty and is.
fn missing(template: &ModuleTemplate, env: &HashMap<String, String>) -> Option<String> {
    let value = |name: &str| env.get(name).map(|value| value.trim()).unwrap_or_default();
    let on = |name: &str| !["", "false", "0"].contains(&value(name).to_lowercase().as_str());
    let field = template.config_fields.iter().find(|field| {
        field.required
            && value(&field.env).is_empty()
            && (field.required_unless.is_empty() || !on(&field.required_unless))
    })?;
    Some(if field.label.is_empty() { field.env.clone() } else { field.label.clone() })
}

/// Whether a folder can be given to a module by who is not an administrator.
pub fn is_inside(volume: &VolumeMount) -> bool {
    let rest =
        ["{{server.data_path}}", "{{module.data_path}}"].iter().find_map(|base| volume.source.strip_prefix(base));
    rest.is_some_and(|rest| {
        (rest.is_empty() || rest.starts_with('/')) && !rest.contains("{{") && !rest.split('/').any(|part| part == "..")
    })
}

pub fn is_of_server(volume: &VolumeMount) -> bool {
    volume.source.starts_with("{{server.data_path}}")
}

fn check_ports(ports: &mut [NetworkPort]) -> Result<()> {
    let mut known: Vec<String> = Vec::new();
    for port in ports {
        port.name = port.name.trim().to_owned();
        let named = !port.name.is_empty() && port.name.len() <= 32;
        if !named || !port.name.chars().all(|c| c.is_ascii_alphanumeric() || "_- ".contains(c)) {
            return Err(wrong("each port needs a name with letters, digits and spaces"));
        }
        if known.contains(&port.name) {
            return Err(wrong(format!("there are two ports called {}", port.name)));
        }
        known.push(port.name.clone());
        if !(1..=65535).contains(&port.container_port) {
            return Err(wrong("the ports inside go from 1 to 65535"));
        }
        if port.host_port != 0 && !(1024..=65535).contains(&port.host_port) {
            return Err(wrong("the ports go from 1024 to 65535"));
        }
        if port.protocol == ModuleProtocol::Unspecified as i32 {
            port.protocol = ModuleProtocol::Tcp as i32;
        }
        port.hostnames = names(&port.hostnames)?;
        if port.proxy_enabled && (port.protocol != ModuleProtocol::Http as i32 || port.hostnames.is_empty()) {
            return Err(wrong("the proxy only serves web pages (HTTP), and each one needs its own address"));
        }
        if port.catch_all {
            return Err(wrong("the unknown addresses cannot go to a module"));
        }
    }
    Ok(())
}

fn check_volumes(volumes: &[VolumeMount]) -> Result<()> {
    for volume in volumes {
        let target = &volume.target;
        let safe = target.starts_with('/')
            && target.len() > 1
            && !target.contains(':')
            && !target.split('/').any(|part| part == "..");
        if !safe || volume.source.contains(':') || (!is_inside(volume) && !volume.source.starts_with('/')) {
            return Err(wrong(
                "the folders need whole paths, or begin with {{server.data_path}} or {{module.data_path}}",
            ));
        }
    }
    Ok(())
}

fn check_hooks(hooks: &[Hook]) -> Result<()> {
    for hook in hooks {
        let action = hook.action();
        if hook.event() == Event_::Unspecified || action == Action::Unspecified {
            return Err(wrong("choose when and what the module does"));
        }
        if matches!(action, Action::Exec | Action::Rcon) && hook.command.trim().is_empty() {
            return Err(wrong("write the command"));
        }
        if !(0..=MOST_DELAY).contains(&hook.delay_seconds) {
            return Err(wrong("it can wait up to an hour"));
        }
        let any = |name: &str| (name.to_owned(), "0".to_owned());
        if !hook.condition.is_empty() {
            holds(&hook.condition, &KNOWN.iter().map(|(name, _)| any(name)).collect())?;
        }
    }
    Ok(())
}

fn check_name(name: &mut String) -> Result<()> {
    *name = name.trim().to_owned();
    if !(1..=64).contains(&name.chars().count()) || name.chars().any(char::is_control) {
        return Err(wrong("it needs a name of up to 64 characters"));
    }
    Ok(())
}

/// Check a template that somebody wrote.
pub fn check_template(template: &mut ModuleTemplate) -> Result<()> {
    check_name(&mut template.name)?;
    template.docker_image = template.docker_image.trim().to_owned();
    let image = &template.docker_image;
    if image.is_empty()
        || !image.chars().all(|c| c.is_ascii_alphanumeric() || "./:-_@".contains(c))
        || image.starts_with(['-', '.', '/'])
    {
        return Err(wrong("write the image of the container, such as docker.io/library/nginx:latest"));
    }
    let mut known = Vec::new();
    for field in &template.config_fields {
        if !plain(&field.env) || known.contains(&&field.env) {
            return Err(wrong("each option needs a different variable, with letters, digits and underscores"));
        }
        known.push(&field.env);
        pattern(field)?;
        if field.r#type() == FieldKind::Select && field.options.is_empty() {
            return Err(wrong(format!("{} needs a list to choose from", field.env)));
        }
        check_value(field, &field.default_value)?;
    }
    if !template.default_env.keys().all(|name| plain(name)) {
        return Err(wrong("the names of the variables only have letters, digits and underscores"));
    }
    check_ports(&mut template.ports)?;
    check_volumes(&template.default_volumes)?;
    check_hooks(&template.default_hooks)
}

/// The names that a text can have, and what they are.
pub const KNOWN: &[(&str, &str)] = &[
    ("server.id", "Identifier of the server"),
    ("server.name", "Name of the server"),
    ("server.address", "Where the module finds the server"),
    ("server.port", "Port where the module finds the server"),
    ("server.host_port", "Port of the server in this machine"),
    ("server.mc_version", "Version of Minecraft of the server"),
    ("server.world", "Folder of the world, inside that of the server"),
    ("server.status", "State of the server, such as running or stopped"),
    ("server.players_online", "How many are playing"),
    ("server.data_path", "Folder of the server"),
    ("module.id", "Identifier of the module"),
    ("module.name", "Name of the module"),
    ("module.data_path", "Folder of the module"),
    ("host.address", "Address of this machine in its network"),
];

impl Modules {
    pub fn new(servers: &Arc<Servers>, data: &Path) -> Result<Arc<Self>> {
        let client = reqwest::Client::builder()
            .user_agent(concat!("Cubel/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(Error::internal)?;
        Ok(Arc::new(Self {
            accounts: servers.accounts.clone(),
            servers: servers.clone(),
            engine: servers.engine.clone(),
            client,
            folder: data.join("modules"),
            live: Mutex::default(),
            proxy: OnceLock::new(),
        }))
    }

    /// The proxy is made later, as it also serves the web.
    pub fn meet(&self, proxy: &Arc<Proxy>) {
        let _ = self.proxy.set(Arc::downgrade(proxy));
    }

    fn live(&self, id: &str) -> Arc<Live> {
        let new = || Live {
            status: watch::Sender::new(Status::Stopped),
            console: Mutex::default(),
            seen: Mutex::default(),
            work: Mutex::default(),
        };
        self.live.lock().entry(id.to_owned()).or_insert_with(|| Arc::new(new())).clone()
    }

    pub fn find(&self, id: &str) -> Result<Module> {
        self.accounts.db.with(|tx| find(tx, id))
    }

    pub fn list(&self) -> Result<Vec<Module>> {
        self.accounts.db.with(list)
    }

    fn home(&self, id: &str) -> PathBuf {
        self.folder.join(id)
    }

    fn values(&self, module: &Module, server: Option<&Record>) -> Values {
        let mut all: Values = [
            ("module.id", module.id.clone()),
            ("module.name", module.name.clone()),
            ("module.data_path", self.home(&module.id).display().to_string()),
            ("host.address", lan_ip().map(|ip| ip.to_string()).unwrap_or_default()),
        ]
        .map(|(name, value)| (name.to_owned(), value))
        .into();
        for port in &module.ports {
            all.insert(format!("module.ports.{}.host_port", port.name), port.host_port.to_string());
            all.insert(format!("module.ports.{}.container_port", port.name), port.container_port.to_string());
        }
        if let Some(record) = server {
            let shown = self.servers.show(record);
            let status = shown.status().as_str_name().trim_start_matches("SERVER_STATUS_").to_lowercase();
            let own = [
                ("server.id", shown.id),
                ("server.name", shown.name),
                ("server.address", Ipv4Addr::LOCALHOST.to_string()),
                ("server.port", GAME_PORT.to_string()),
                ("server.host_port", shown.port.to_string()),
                ("server.mc_version", shown.mc_version),
                ("server.world", text(&record.settings, "level").to_owned()),
                ("server.status", status),
                ("server.players_online", shown.players_online.to_string()),
                ("server.data_path", shown.data_path),
            ];
            all.extend(own.map(|(name, value)| (name.to_owned(), value)));
        }
        all
    }

    /// The names that a text can have, with what they are and their value now.
    pub fn known(&self, module: Option<&Module>, server: Option<&Record>) -> Vec<(String, String, String)> {
        let none = Module::default();
        let values = self.values(module.unwrap_or(&none), server);
        let mut all: Vec<_> = KNOWN
            .iter()
            .map(|(name, what)| (name.to_string(), what.to_string(), values.get(*name).cloned().unwrap_or_default()))
            .collect();
        let ports = values.iter().filter(|(name, _)| name.starts_with("module.ports."));
        all.extend(ports.map(|(name, value)| (name.clone(), "Port of the module".to_owned(), value.clone())));
        all
    }

    fn server_of(&self, module: &Module) -> Result<Option<Record>> {
        (!module.server_id.is_empty()).then(|| self.servers.find(&module.server_id)).transpose()
    }

    fn fingerprint(module: &Module, template: &ModuleTemplate) -> String {
        let env: BTreeMap<_, _> = module.env_overrides.iter().collect();
        let defaults: BTreeMap<_, _> = template.default_env.iter().collect();
        let own = (&module.volume_overrides, module.memory, module.cpu_limit, &module.ports, &module.cmd_override);
        crypto::sha256_hex(format!("{env:?}{defaults:?}{own:?}{}{}", template.docker_image, module.init_command))
    }

    /// A module as the web shows it.
    pub fn show(&self, module: &Module) -> Result<Module> {
        let (template, server) =
            (self.accounts.db.with(|tx| template(tx, &module.template_id))?, self.server_of(module)?);
        let live = self.live(&module.id);
        let mut shown = module.clone();
        shown.set_status(live.status());
        shown.server_name = server.as_ref().map(|server| server.config.name.clone()).unwrap_or_default();
        shown.template_name = template.name.clone();
        let values = self.values(module, server.as_ref());
        shown.addresses = module.access_urls.iter().filter_map(|url| fill(url, &values).ok()).collect();
        {
            let seen = live.seen.lock();
            shown.problem = seen.problem.clone();
            if UP.contains(&live.status()) {
                let console = live.console.lock();
                let lines = console.iter().rev().map(|line| line.message.as_str());
                shown.doing = recipes::doing(&module.template_id, lines).unwrap_or_default();
            }
            shown.restart_needed =
                UP.contains(&live.status()) && seen.fingerprint != Self::fingerprint(module, &template);
        }
        for field in template.config_fields.iter().filter(|field| field.r#type() == FieldKind::Password) {
            if let Some(value) = shown.env_overrides.get_mut(&field.env).filter(|value| !value.is_empty()) {
                *value = HIDDEN.into();
            }
        }
        shown.template = Some(template);
        Ok(shown)
    }

    pub async fn usage(&self, id: &str) -> Usage {
        match self.live(id).status() {
            Status::Running => self.engine.usage(&container(id)).await.unwrap_or_default(),
            _ => Usage::default(),
        }
    }

    pub fn console(&self, id: &str, tail: usize) -> Vec<LogEntry> {
        let live = self.live(id);
        let console = live.console.lock();
        let first = console.len().saturating_sub(if tail == 0 { KEPT } else { tail });
        console.iter().skip(first).cloned().collect()
    }

    /// Keep a new module or a change in one, completing it.
    pub fn keep(&self, mut module: Module) -> Result<Module> {
        let routing = self.servers.routing();
        self.accounts.db.with(|tx| {
            let template = template(tx, &module.template_id)?;
            let old = (!module.id.is_empty()).then(|| find(tx, &module.id)).transpose()?;
            if old.is_none() {
                module.id = crypto::new_id();
                module.created_at = Some(time(now()));
            }
            module.updated_at = Some(time(now()));
            check(&mut module, &template, old.as_ref())?;
            find_ports(tx, &mut module, &routing)?;
            save(tx, &module)?;
            Ok(module)
        })
    }

    /// Begin to start a module. What follows is told in its console.
    pub fn start(self: &Arc<Self>, id: &str) -> Result<()> {
        let module = self.find(id)?;
        let template = self.accounts.db.with(|tx| template(tx, &module.template_id))?;
        if let Some(name) = missing(&template, &module.env_overrides) {
            return Err(not_now(format!("write in its settings first: {name}")));
        }
        let live = self.live(id);
        if !live.turn(DOWN, Status::Starting) {
            return Err(not_now("the module is already running"));
        }
        live.seen.lock().problem.clear();
        let (modules, id) = (self.clone(), id.to_owned());
        let mut work = live.work.lock();
        let task = tokio::spawn({
            let live = live.clone();
            async move {
                match modules.prepare(&module, &template, &live).await {
                    Ok(notice) => {
                        live.work.lock().take();
                        live.seen.lock().problem = notice;
                        modules.follow(id, live).await;
                    }
                    Err(error) => {
                        live.say("error", format!("it did not start: {error:#}"));
                        live.seen.lock().problem = format!("{error:#}");
                        live.turn(&[Status::Starting], Status::Error);
                    }
                }
            }
        });
        *work = Some(task.abort_handle());
        Ok(())
    }

    /// Everything until its container runs.
    async fn prepare(
        self: &Arc<Self>,
        module: &Module,
        template: &ModuleTemplate,
        live: &Live,
    ) -> anyhow::Result<String> {
        use anyhow::Context;
        let server = self.server_of(module)?;
        self.start_dependencies(module, live).await?;
        let values = self.values(module, server.as_ref());
        let mut env = HashMap::new();
        for (name, value) in template.default_env.iter().chain(&module.env_overrides) {
            env.insert(name.clone(), fill(value, &values)?);
        }
        let progress = |line: String| live.say("info", line);
        let home = self.home(&module.id);
        std::fs::create_dir_all(&home)?;
        let ours = recipes::is_ours(&template.id);
        let made = if ours {
            let record = server.as_ref().context("it needs a server")?;
            let files = Rooted::open(&home)?;
            let (servers, client, ports) = (&*self.servers, &self.client, &*module.ports);
            let job = recipes::Job { servers, client, record, files: &files, env: &env, ports, progress: &progress };
            recipes::make(&template.id, &job).await?
        } else {
            let mounts = module.volume_overrides.iter().map(|volume| self.mount(module, volume, &values));
            Made {
                image: template.docker_image.clone(),
                command: fill(&module.cmd_override, &values)?.split_whitespace().map(str::to_owned).collect(),
                mounts: mounts.collect::<anyhow::Result<_>>()?,
                ..Default::default()
            }
        };

        let proxied = self.servers.routing().config.enabled;
        let mut open = Vec::new();
        for port in &module.ports {
            let (host, inside) = (port.host_port as u16, port.container_port as u16);
            let udp = port.protocol == ModuleProtocol::Udp as i32;
            let local = proxied && is_page(port);
            let container = if made.same_ports { host } else { inside };
            open.push(Port { host, container, udp, local });
            if made.same_ports {
                open.push(Port { host, container, udp: !udp, local });
            }
        }
        let mut sees = Vec::new();
        if let Some(record) = &server {
            let proxy = self.proxy.get().and_then(Weak::upgrade).context("the panel is not ready")?;
            let gate = proxy.gate(&record.config.id).await?;
            sees.push(Port { host: gate, container: GAME_PORT, udp: false, local: true });
            sees.extend(record.config.additional_ports.iter().map(|port| Port {
                host: port.host_port as u16,
                container: port.container_port as u16,
                udp: port.protocol == ModuleProtocol::Udp as i32,
                local: true,
            }));
            // It cannot open those that lead to the server.
            sees.retain(|seen| !open.iter().any(|own| own.container == seen.container && own.udp == seen.udp));
        }
        self.engine.pull(&made.image, &progress).await?;
        let spec = Spec {
            name: container(&module.id),
            image: made.image,
            command: made.command,
            environment: if ours {
                vec![format!("HOME={HOME}")]
            } else {
                env.iter().map(|(name, value)| format!("{name}={value}")).collect()
            },
            home: if ours { home } else { PathBuf::new() },
            mounts: made.mounts,
            ports: open,
            sees,
            foreign: !ours,
            memory_mb: module.memory as u32,
            cpus: module.cpu_limit,
            fingerprint: Self::fingerprint(module, template),
        };
        live.say("info", "starting");
        self.engine.run(&spec).await?;
        live.seen.lock().fingerprint = spec.fingerprint;
        self.accounts.db.with(|tx| {
            let mut kept = find(tx, &module.id)?;
            kept.last_started = Some(time(now()));
            save(tx, &kept)
        })?;
        Ok(made.notice)
    }

    async fn start_dependencies(self: &Arc<Self>, module: &Module, live: &Live) -> anyhow::Result<()> {
        for needed in &module.dependencies {
            let other = self.find(&needed.module_id)?;
            let own = self.live(&other.id);
            if DOWN.contains(&own.status()) {
                live.say("info", format!("starting {} first", other.name));
                // Somebody else may have just done it.
                let _ = self.start(&other.id);
            }
            if needed.wait_for_healthy {
                let patience = if needed.timeout_seconds > 0 { needed.timeout_seconds as u64 } else { 60 };
                let reached = timeout(Duration::from_secs(patience), own.reach(&[Status::Running, Status::Error]));
                anyhow::ensure!(matches!(reached.await, Ok(Status::Running)), "{} did not start", other.name);
            }
        }
        Ok(())
    }

    /// A folder of the machine for a module.
    fn mount(&self, module: &Module, volume: &VolumeMount, values: &Values) -> anyhow::Result<Mount> {
        use anyhow::Context;
        let source = PathBuf::from(fill(&volume.source, values)?);
        if volume.create_dir && is_inside(volume) && !source.exists() {
            let own = if is_of_server(volume) { self.servers.home(&module.server_id) } else { self.home(&module.id) };
            let rest = source.strip_prefix(&own)?.to_str().context("that path is not valid")?.to_owned();
            Rooted::open(&own)?.create_folder(&rest)?;
        }
        let source = source.canonicalize().with_context(|| format!("there is no {}", source.display()))?;
        if is_inside(volume) {
            // A plugin could have left a link to anywhere there.
            let own = if is_of_server(volume) { self.servers.home(&module.server_id) } else { self.home(&module.id) };
            anyhow::ensure!(source.starts_with(own.canonicalize()?), "{} is a link to another place", volume.source);
        }
        Ok(Mount { source, target: volume.target.clone(), read_only: volume.read_only })
    }

    /// Watch a running module until it ends.
    async fn follow(self: Arc<Self>, id: String, live: Arc<Live>) {
        let name = container(&id);
        let watching = tokio::spawn(self.clone().welcome(id.clone(), live.clone()));
        let mut last = 0;
        let state = loop {
            let mut lines = self.engine.lines(&name, KEPT as u32);
            while let Some((at, message)) = lines.next().await {
                if at >= last {
                    last = at;
                    live.write(entry(at, "module", servers::level(&message), message));
                }
            }
            last += 1;
            match self.engine.state(&name).await {
                Ok(Some(state)) if state.running => {}
                Ok(state) => break state.unwrap_or_default(),
                Err(error) => tracing::warn!("module {id}: {error:#}"),
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        };
        watching.abort();
        if live.status() == Status::Stopping || (state.exit_code == 0 && !state.out_of_memory) {
            live.say("info", "it stopped");
            live.seen.lock().problem.clear();
            live.status.send_replace(Status::Stopped);
            return;
        }
        let why = if state.out_of_memory {
            "it needed more memory than it has".to_owned()
        } else {
            format!("it ended with the code {}", state.exit_code)
        };
        live.say("error", &why);
        let again = {
            let mut seen = live.seen.lock();
            seen.problem = why;
            seen.failures.retain(|at| at.elapsed() < RESTARTS_WITHIN);
            seen.failures.push_back(Instant::now());
            seen.failures.len() <= RESTARTS
        };
        live.status.send_replace(Status::Error);
        if again {
            tokio::time::sleep(Duration::from_secs(5)).await;
            if live.status() == Status::Error {
                live.say("warn", "starting it again");
                if let Err(error) = self.start(&id) {
                    live.say("error", error.message);
                }
            }
        }
    }

    /// Wait until it answers, and do what comes after.
    async fn welcome(self: Arc<Self>, id: String, live: Arc<Live>) {
        let Ok(module) = self.find(&id) else { return };
        let port = module.ports.iter().find(|port| port.protocol != ModuleProtocol::Udp as i32);
        if let Some(port) = port {
            let until = Instant::now() + ANSWERS_WITHIN;
            while !answers(port.host_port as u16).await {
                if Instant::now() > until {
                    live.seen.lock().problem =
                        format!("it runs, but it does not answer in the port {}", port.host_port);
                    break;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
        if !live.turn(&[Status::Starting], Status::Running) || module.init_command.is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_secs(module.init_command_delay.clamp(0, MOST_DELAY) as u64)).await;
        match self.exec(&module, &module.init_command).await {
            Ok(()) if module.restart_after_init => {
                // Once: afterwards it is ready.
                let ready = self.accounts.db.with(|tx| {
                    let mut kept = find(tx, &id)?;
                    kept.init_command.clear();
                    kept.restart_after_init = false;
                    save(tx, &kept)
                });
                if let Err(error) = ready.and_then(|()| self.restart(&id)) {
                    live.say("error", error.message);
                }
            }
            Ok(()) => {}
            Err(error) => live.say("error", format!("the command after starting failed: {error:#}")),
        }
    }

    async fn exec(&self, module: &Module, command: &str) -> anyhow::Result<()> {
        let live = self.live(&module.id);
        let command = fill(command, &self.values(module, self.server_of(module)?.as_ref()))?;
        live.write(entry(chrono::Utc::now().timestamp_millis(), "command", "info", command.clone()));
        let (code, said) = self.engine.exec(&container(&module.id), &["sh", "-c", &command]).await?;
        for line in said.lines().take(100) {
            live.say("info", line);
        }
        anyhow::ensure!(code == 0, "it ended with the code {code}");
        Ok(())
    }

    pub fn stop(self: &Arc<Self>, id: &str) -> Result<()> {
        self.find(id)?;
        let live = self.live(id);
        if !live.turn(UP, Status::Stopping) {
            return Err(not_now("the module is not running"));
        }
        let (modules, id) = (self.clone(), id.to_owned());
        tokio::spawn(async move {
            let name = container(&id);
            let preparing = live.work.lock().take();
            let done = match &preparing {
                Some(work) => {
                    work.abort();
                    modules.engine.remove(&name).await
                }
                None => modules.engine.stop(&name, GRACE).await,
            };
            match done {
                // The rest is said by who follows it.
                Ok(()) if preparing.is_none() => {}
                Ok(()) => {
                    live.status.send_replace(Status::Stopped);
                }
                Err(error) => {
                    live.say("error", format!("it could not be stopped: {error:#}"));
                    live.turn(&[Status::Stopping], if preparing.is_some() { Status::Error } else { Status::Running });
                }
            }
        });
        Ok(())
    }

    pub fn restart(self: &Arc<Self>, id: &str) -> Result<()> {
        let live = self.live(id);
        if DOWN.contains(&live.status()) {
            return self.start(id);
        }
        self.stop(id)?;
        let (modules, id) = (self.clone(), id.to_owned());
        tokio::spawn(async move {
            live.reach(DOWN).await;
            if let Err(error) = modules.start(&id) {
                live.say("error", error.message);
            }
        });
        Ok(())
    }

    /// Remove a module with its folder.
    pub async fn delete(self: &Arc<Self>, id: &str) -> Result<()> {
        let module = self.find(id)?;
        if let Some(other) = self.list()?.iter().find(|other| other.dependencies.iter().any(|own| own.module_id == id))
        {
            return Err(not_now(format!("the module {} needs it", other.name)));
        }
        self.remove(&module).await
    }

    async fn remove(self: &Arc<Self>, module: &Module) -> Result<()> {
        let live = self.live(&module.id);
        if live.turn(UP, Status::Stopping)
            && let Some(work) = live.work.lock().take()
        {
            work.abort();
        }
        self.engine.remove(&container(&module.id)).await?;
        let home = self.home(&module.id);
        if let Err(error) = std::fs::remove_dir_all(&home)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            // Other users of its container may have left files that only
            // another container can delete.
            let spec = Spec {
                name: container(&module.id),
                image: crate::install::java_image(21),
                command: ["sh", "-c", "find /data -mindepth 1 -delete"].map(str::to_owned).into(),
                home: home.clone(),
                foreign: true,
                memory_mb: 256,
                ..Default::default()
            };
            self.engine.pull(&spec.image, &|_| {}).await?;
            self.engine.run(&spec).await?;
            while self.engine.lines(&spec.name, 1).next().await.is_some() {}
            self.engine.remove(&spec.name).await?;
            std::fs::remove_dir_all(&home).map_err(Error::internal)?;
        }
        self.accounts.db.with(|tx| tx.execute("DELETE FROM modules WHERE id = ?1", [&module.id]))?;
        self.live.lock().remove(&module.id);
        Ok(())
    }

    /// Take up those that went on without the panel, and start those that
    /// start by themselves. After the servers.
    pub async fn begin(self: &Arc<Self>) -> Result<()> {
        let events = self.servers.events();
        let servers = self.servers.list()?;
        for module in self.list()? {
            let live = self.live(&module.id);
            let server = servers.iter().find(|record| record.config.id == module.server_id);
            if server.is_none() && !module.server_id.is_empty() {
                self.remove(&module).await?;
                continue;
            }
            match self.engine.state(&container(&module.id)).await? {
                Some(state) if state.running => {
                    // The port of its server in this machine has to be there.
                    if let (Some(record), Some(proxy)) = (server, self.proxy.get().and_then(Weak::upgrade)) {
                        proxy.gate(&record.config.id).await?;
                    }
                    live.seen.lock().fingerprint = state.fingerprint;
                    live.status.send_replace(Status::Starting);
                    tokio::spawn(self.clone().follow(module.id.clone(), live));
                }
                _ => {
                    let up = server.is_none_or(|record| !SERVER_DOWN.contains(&self.servers.status(&record.config.id)));
                    if module.auto_start && (up || !module.follow_server_lifecycle) {
                        self.start_alone(&module);
                    }
                }
            }
        }
        tokio::spawn(self.clone().listen(events));
        Ok(())
    }

    fn start_alone(self: &Arc<Self>, module: &Module) {
        if DOWN.contains(&self.live(&module.id).status())
            && let Err(error) = self.start(&module.id)
        {
            let live = self.live(&module.id);
            live.seen.lock().problem = error.message.clone();
            live.say("error", error.message);
        }
    }

    async fn listen(self: Arc<Self>, mut events: tokio::sync::broadcast::Receiver<Event>) {
        loop {
            match events.recv().await {
                Ok(event) => {
                    if let Err(error) = self.react(&event).await {
                        tracing::warn!("modules of {}: {error}", event.server);
                    }
                }
                Err(RecvError::Lagged(lost)) => tracing::warn!("{lost} events were lost: there were too many"),
                Err(RecvError::Closed) => return,
            }
        }
    }

    async fn react(self: &Arc<Self>, event: &Event) -> Result<()> {
        for module in self.list()?.into_iter().filter(|module| module.server_id == event.server) {
            match event.kind {
                Event_::ServerDelete => {
                    self.remove(&module).await?;
                    continue;
                }
                Event_::ServerStart => {
                    let live = self.live(&module.id);
                    let along = std::mem::take(&mut live.seen.lock().along);
                    if along || module.auto_start {
                        let (modules, module) = (self.clone(), module.clone());
                        tokio::spawn(async move {
                            // The server may be back before the module has ended.
                            if live.status() == Status::Stopping {
                                live.reach(DOWN).await;
                            }
                            if !SERVER_DOWN.contains(&modules.servers.status(&module.server_id)) {
                                modules.start_alone(&module);
                            }
                        });
                    }
                }
                Event_::ServerStop
                    if module.follow_server_lifecycle && !module.detached && self.stop(&module.id).is_ok() =>
                {
                    self.live(&module.id).seen.lock().along = true;
                }
                _ => {}
            }
            for hook in module.event_hooks.iter().filter(|hook| hook.event == event.kind as i32) {
                let (modules, module, hook, data) = (self.clone(), module.clone(), hook.clone(), event.data.clone());
                tokio::spawn(async move {
                    if let Err(error) = modules.act(&module, &hook, data).await {
                        modules
                            .live(&module.id)
                            .say("error", format!("what it does when something happens: {error:#}"));
                    }
                });
            }
        }
        Ok(())
    }

    async fn act(self: &Arc<Self>, module: &Module, hook: &Hook, data: BTreeMap<String, String>) -> anyhow::Result<()> {
        tokio::time::sleep(Duration::from_secs(hook.delay_seconds.max(0) as u64)).await;
        let mut values = self.values(module, self.server_of(module)?.as_ref());
        if !holds(&hook.condition, &values)? {
            return Ok(());
        }
        match hook.action() {
            Action::Start => self.start(&module.id)?,
            Action::Stop => self.stop(&module.id)?,
            Action::Restart => self.restart(&module.id)?,
            // What a player writes never gets here: it would be an order.
            Action::Exec => self.exec(module, &hook.command).await?,
            Action::Rcon => {
                values.extend(data.into_iter().map(|(name, value)| (format!(".{name}"), value)));
                let command = fill(&hook.command, &values)?;
                self.servers.command(&module.server_id, &command).await?;
            }
            Action::Unspecified => {}
        }
        Ok(())
    }

    /// Before the panel ends: stop those that do not go on without it.
    pub async fn close(self: &Arc<Self>) -> Result<()> {
        let mut waiting = Vec::new();
        for module in self.list()? {
            let live = self.live(&module.id);
            if !module.detached && self.stop(&module.id).is_ok() || live.status() == Status::Stopping {
                waiting.push(live);
            }
        }
        for live in waiting {
            live.reach(DOWN).await;
        }
        Ok(())
    }

    /// The module whose page has this address, for the proxy.
    pub fn page(&self, host: &str) -> Option<u16> {
        let all = self.list().ok()?;
        let mut pages = all.iter().flat_map(|module| module.ports.iter().filter(|port| is_page(port)));
        pages.find(|port| port.hostnames.iter().any(|name| name == host)).map(|port| port.host_port as u16)
    }
}

/// Whether something is really behind a port: the network of the container
/// accepts connections before its program does.
async fn answers(port: u16) -> bool {
    let Ok(Ok(mut stream)) = timeout(Duration::from_secs(2), TcpStream::connect((Ipv4Addr::LOCALHOST, port))).await
    else {
        return false;
    };
    let read = timeout(Duration::from_millis(500), stream.read_u8()).await;
    !matches!(read, Ok(Err(_)))
}

/// Check what somebody wrote about a module.
fn check(module: &mut Module, template: &ModuleTemplate, old: Option<&Module>) -> Result<()> {
    check_name(&mut module.name)?;
    if template.requires_server && module.server_id.is_empty() {
        return Err(wrong("choose the server that it is for"));
    }
    if module.memory == 0 {
        module.memory = if template.default_memory > 0 { template.default_memory } else { 512 };
    }
    if !(64..=1 << 20).contains(&module.memory) {
        return Err(wrong("the module needs at least 64 MB of memory"));
    }
    if !(0.0..=1024.0).contains(&module.cpu_limit) {
        return Err(wrong("that limit of processor is not valid"));
    }
    if !module.env_overrides.keys().all(|name| plain(name)) {
        return Err(wrong("the names of the variables only have letters, digits and underscores"));
    }
    for field in &template.config_fields {
        let before = old.and_then(|old| old.env_overrides.get(&field.env)).cloned();
        let value = module.env_overrides.entry(field.env.clone()).or_insert_with(|| field.default_value.clone());
        if field.r#type() == FieldKind::Password && value == HIDDEN {
            *value = before.unwrap_or_default();
        }
        check_value(field, value)?;
    }
    if recipes::is_ours(&template.id) {
        let known = |name: &String| template.config_fields.iter().any(|field| field.env == *name);
        let more =
            !module.volume_overrides.is_empty() || !module.cmd_override.is_empty() || !module.init_command.is_empty();
        if more || !module.env_overrides.keys().all(known) || module.ports.len() != template.ports.len() {
            return Err(wrong("this module does not have those settings"));
        }
        for (own, wanted) in module.ports.iter_mut().zip(&template.ports) {
            (own.name, own.container_port, own.protocol) =
                (wanted.name.clone(), wanted.container_port, wanted.protocol);
        }
    }
    check_ports(&mut module.ports)?;
    check_volumes(&module.volume_overrides)?;
    check_hooks(&module.event_hooks)?;
    if module.dependencies.iter().any(|needed| needed.module_id == module.id) {
        return Err(wrong("a module cannot wait for itself"));
    }
    Ok(())
}

/// Check that nobody else has the ports of a module, and choose those that it
/// leaves to the panel.
fn find_ports(tx: &Transaction, module: &mut Module, routing: &Routing) -> Result<()> {
    let servers = servers::list(tx)?;
    let mut others = list(tx)?;
    others.retain(|other| other.id != module.id);
    // A circle would never start.
    let mut line: Vec<&str> = module.dependencies.iter().map(|needed| needed.module_id.as_str()).collect();
    let mut at = 0;
    while let Some(id) = line.get(at).copied() {
        let other = others.iter().find(|other| other.id == id && other.server_id == module.server_id);
        let other = other.ok_or_else(|| wrong("a module only waits for others of its server, and not in a circle"))?;
        for next in &other.dependencies {
            if next.module_id == module.id {
                return Err(wrong("a module only waits for others of its server, and not in a circle"));
            }
            if !line.contains(&next.module_id.as_str()) {
                line.push(&next.module_id);
            }
        }
        at += 1;
    }

    let mut used: Vec<(i32, bool, String)> = Vec::new();
    for record in &servers {
        used.extend(
            server_ports(&record.config).map(|(port, udp)| (port, udp, format!("the server {}", record.config.name))),
        );
    }
    for other in &others {
        used.extend(ports(other).into_iter().map(|(port, udp)| (port, udp, format!("the module {}", other.name))));
    }
    used.extend(
        routing.listeners.iter().map(|own| (own.port, false, format!("the listener {} of the proxy", own.name))),
    );
    for at in 0..module.ports.len() {
        if module.ports[at].host_port == 0 {
            let own: Vec<i32> = module.ports.iter().map(|port| port.host_port).collect();
            let free = (26000..=65535).find(|port| {
                !own.contains(port)
                    && !used.iter().any(|(other, ..)| other == port)
                    && std::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, *port as u16)).is_ok()
            });
            module.ports[at].host_port =
                free.ok_or_else(|| Error::new(Code::ResourceExhausted, "there are no free ports"))?;
        }
    }
    let own = ports(module);
    for (at, port) in own.iter().enumerate() {
        if own[..at].contains(port) {
            return Err(wrong(format!("the port {} is twice", port.0)));
        }
        if let Some((_, _, owner)) = used.iter().find(|(other, udp, _)| (*other, *udp) == *port) {
            return Err(Error::new(Code::AlreadyExists, format!("the port {} belongs to {owner}", port.0)));
        }
    }

    let mut pages: Vec<(&str, &str)> =
        routing.config.hostnames.iter().map(|name| (name.as_str(), "the panel")).collect();
    for record in &servers {
        for port in record.config.additional_ports.iter().filter(|port| is_page(port)) {
            let names = crate::routing::page_names(&record.config, port);
            pages.extend(names.iter().map(|name| (name.as_str(), record.config.name.as_str())));
        }
    }
    for other in &others {
        let own = other.ports.iter().filter(|port| is_page(port)).flat_map(|port| &port.hostnames);
        pages.extend(own.map(|name| (name.as_str(), other.name.as_str())));
    }
    for name in module.ports.iter().filter(|port| is_page(port)).flat_map(|port| &port.hostnames) {
        if let Some((_, owner)) = pages.iter().find(|(other, _)| other == name) {
            return Err(Error::new(Code::AlreadyExists, format!("{name} is already the address of {owner}")));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values() -> Values {
        [("server.name", "Casa {{module.id}}"), ("server.players_online", "3")]
            .map(|(a, b)| (a.to_owned(), b.to_owned()))
            .into()
    }

    #[test]
    fn values_take_the_place_of_their_names_once() {
        assert_eq!(fill("a {{ server.name }}!", &values()).unwrap(), "a Casa {{module.id}}!");
        assert!(fill("{{server.password}}", &values()).is_err() && fill("{{server.name", &values()).is_err());
    }

    #[test]
    fn compares_numbers_and_words() {
        for (condition, wanted) in [
            ("", true),
            ("{{server.players_online}} == 3.0", true),
            ("{{server.players_online}} > 10", false),
            ("{{server.players_online}} <= 3", true),
            ("{{server.name}} != \"Casa\"", true),
        ] {
            assert_eq!(holds(condition, &values()).unwrap(), wanted, "{condition}");
        }
        assert!(holds("always", &values()).is_err());
    }

    #[test]
    fn only_some_folders_are_for_everybody() {
        let volume = |source: &str| VolumeMount { source: source.into(), target: "/x".into(), ..Default::default() };
        assert!(is_inside(&volume("{{server.data_path}}")) && is_inside(&volume("{{module.data_path}}/a")));
        for source in
            ["/etc", "{{server.data_path}}/../b", "{{server.data_path}}b", "{{module.data_path}}/{{server.name}}"]
        {
            assert!(!is_inside(&volume(source)), "{source}");
        }
        assert!(check_volumes(&[volume("/srv")]).is_ok() && check_volumes(&[volume("srv")]).is_err());
    }
}
