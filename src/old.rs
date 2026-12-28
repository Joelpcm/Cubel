//! Moving here from Cubel 0.0.x, which was written in Go and used Docker.
//!
//! It only reads what the old one left, unless it is asked to move the files.
//! What cannot be brought is said, instead of guessed.

use crate::{
    access,
    accounts::{self, Accounts, time},
    backups::Before,
    crypto,
    db::now,
    imports, install,
    kept::{self, Kept},
    packs,
    proto::{
        AuthProvider, Backup, BackupReason, BackupScope, BackupTaskConfig, CommandTaskConfig, ModLoader,
        ModuleProtocol, NetworkPort, Permission, ProxyListener, RoleSource, ScheduleType, ScheduledTask,
        ScriptTaskConfig, Server, TaskStatus, TaskType, WebhookTaskConfig,
    },
    routing::{self, Routing},
    rpc::{ActionType, ResourceType},
    servers::{self, Record},
    settings::{self, Settings},
    tasks,
};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OpenFlags, Row, Transaction, params, types::ValueRef};
use serde::Deserialize;
use sha1::{Digest, Sha1};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

/// Where the old one was, and what to do with its files.
pub struct Old {
    pub data: PathBuf,
    pub backups: Option<PathBuf>,
    /// Take the files instead of copying them.
    pub take: bool,
}

/// What came, and what the owner should know.
#[derive(Debug, Default)]
pub struct Report {
    pub accounts: usize,
    pub servers: Vec<String>,
    pub tasks: usize,
    pub backups: usize,
    pub notes: Vec<String>,
}

/// A row, by the names of its columns: each version had some more.
type Fields = HashMap<String, String>;

fn rows(old: &Connection, table: &str) -> Result<Vec<Fields>> {
    if !old.table_exists(None, table)? {
        return Ok(Vec::new());
    }
    let mut query = old.prepare(&format!("SELECT * FROM {table}"))?;
    let names: Vec<String> = query.column_names().map(str::to_owned).collect();
    let read = |row: &Row| {
        let mut fields = Fields::new();
        for (index, name) in names.iter().enumerate() {
            let value = match row.get_ref(index)? {
                ValueRef::Null | ValueRef::Blob(_) => continue,
                ValueRef::Integer(number) => number.to_string(),
                ValueRef::Real(number) => number.to_string(),
                ValueRef::Text(text) => String::from_utf8_lossy(text).into_owned(),
            };
            fields.insert(name.clone(), value);
        }
        Ok(fields)
    };
    Ok(query.query_map([], read)?.collect::<rusqlite::Result<_>>()?)
}

fn text<'a>(row: &'a Fields, name: &str) -> &'a str {
    row.get(name).map_or("", String::as_str)
}

fn number(row: &Fields, name: &str) -> i32 {
    text(row, name).parse().unwrap_or_default()
}

fn flag(row: &Fields, name: &str) -> bool {
    text(row, name) == "1"
}

fn moment(row: &Fields, name: &str) -> Option<i64> {
    let own = text(row, name);
    let at = chrono::DateTime::parse_from_str(own, "%Y-%m-%d %H:%M:%S%.f%:z")
        .or_else(|_| chrono::DateTime::parse_from_rfc3339(own));
    // Go wrote the year 1 for never.
    at.ok().map(|at| at.timestamp()).filter(|at| *at > 0)
}

/// The value of an enumeration, whose names there had no prefix.
macro_rules! named {
    ($kind:ty, $prefix:literal, $name:expr) => {
        <$kind>::from_str_name(&format!("{}{}", $prefix, $name.to_uppercase()))
    };
}

/// Copy, or take, a folder without following links nor taking what is not a file.
fn bring(from: &Path, to: &Path, take: bool) -> Result<()> {
    if take && fs::rename(from, to).is_ok() {
        return Ok(());
    }
    fs::create_dir_all(to).with_context(|| to.display().to_string())?;
    for entry in fs::read_dir(from).with_context(|| format!("could not read {}", from.display()))? {
        let entry = entry?;
        let (own, new, kind) = (entry.path(), to.join(entry.file_name()), entry.file_type()?);
        if kind.is_dir() {
            bring(&own, &new, take)?;
        } else if kind.is_file() {
            // The system shares the blocks when the disk can.
            fs::copy(&own, &new).with_context(|| format!("could not copy {}", own.display()))?;
        }
    }
    Ok(())
}

pub async fn import(old: &Old, accounts: &Accounts, data: &Path) -> Result<Report> {
    let source = old.data.join("cubel.db");
    ensure!(source.is_file(), "there is no cubel.db in {}", old.data.display());
    let empty: bool = accounts.db.with(|tx| {
        let busy = "SELECT EXISTS (SELECT 1 FROM users) OR EXISTS (SELECT 1 FROM servers)";
        tx.query_row(busy, [], |row| row.get::<_, bool>(0)).map(|busy| !busy)
    })?;
    ensure!(empty, "this panel already has accounts or servers: only a new one can import");

    // A copy, so that nothing of there changes, not even by reading it.
    let copy = data.join(format!("import-{}", crypto::new_id()));
    fs::create_dir_all(&copy)?;
    let _gone = Gone(copy.clone());
    for name in ["cubel.db", "cubel.db-wal"] {
        if old.data.join(name).exists() {
            fs::copy(old.data.join(name), copy.join(name)).with_context(|| format!("could not read {name}"))?;
        }
    }
    let database = Connection::open_with_flags(copy.join("cubel.db"), OpenFlags::SQLITE_OPEN_READ_WRITE)?;

    let mut report = Report::default();
    // Everything in one go: if something fails, it goes back and can be tried again.
    let mut placed = Placed::new();
    let done = accounts.db.with(|tx| {
        people(tx, &database, &mut report)?;
        let routing = proxy(tx, &database)?;
        games(tx, &database, old, data, &routing, &mut placed, &mut report)?;
        chores(tx, &database, &mut report)?;
        for module in rows(&database, "modules")? {
            let name = text(&module, "name");
            report.notes.push(format!("the module {name} was not brought: add it again from its template"));
        }
        anyhow::Ok(())
    });
    if done.is_err() {
        for (there, here) in placed.iter().rev() {
            if there.exists() {
                let _ = if here.is_dir() { fs::remove_dir_all(here) } else { fs::remove_file(here) };
            } else if let Err(error) = fs::rename(here, there) {
                eprintln!("{} could not go back to {}: {error}", here.display(), there.display());
            }
        }
    }
    done?;
    Ok(report)
}

/// Where each thing was, and where it is now.
type Placed = Vec<(PathBuf, PathBuf)>;

struct Gone(PathBuf);

impl Drop for Gone {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn people(tx: &Transaction, old: &Connection, report: &mut Report) -> Result<()> {
    let mut permissions: HashMap<String, Vec<Permission>> = HashMap::new();
    for rule in rows(old, "casbin_rule")? {
        let any = |name: &str| text(&rule, name) == "*";
        let resource = match text(&rule, "v1") {
            "*" => Some(ResourceType::Unspecified),
            "server_config" => Some(ResourceType::ServerProperties),
            other => named!(ResourceType, "RESOURCE_TYPE_", other),
        };
        let action = if any("v2") {
            Some(ActionType::Unspecified)
        } else {
            named!(ActionType, "ACTION_TYPE_", text(&rule, "v2"))
        };
        let (Some(resource), Some(action)) = (resource, action) else { continue };
        let object_id = text(&rule, "v3").to_owned();
        let own = Permission { resource: resource as i32, action: action as i32, object_id };
        // Some combinations do not exist any more.
        if let Ok(own) = access::normalize(vec![own]) {
            permissions.entry(text(&rule, "v0").to_owned()).or_default().extend(own);
        }
    }
    for role in rows(old, "roles")? {
        let name = text(&role, "name");
        let id = match accounts::role_id(tx, name)? {
            Some(id) => id,
            None => {
                let id = crypto::new_id();
                tx.execute(
                    "INSERT INTO roles (id, name, description, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)",
                    params![id, name, text(&role, "description"), now()],
                )?;
                id
            }
        };
        tx.execute("UPDATE roles SET is_default = ?2 WHERE id = ?1", params![id, flag(&role, "is_default")])?;
        if name == accounts::ADMIN {
            continue;
        }
        tx.execute("DELETE FROM permissions WHERE role_id = ?1", [&id])?;
        for own in permissions.remove(name).unwrap_or_default() {
            tx.execute(
                "INSERT INTO permissions VALUES (?1, ?2, ?3, ?4) ON CONFLICT DO NOTHING",
                params![id, own.resource, own.action, own.object_id],
            )?;
        }
    }
    for user in rows(old, "users")? {
        let provider = match text(&user, "auth_provider") {
            "oidc" => AuthProvider::Oidc,
            _ => AuthProvider::Local,
        };
        let made = moment(&user, "created_at").unwrap_or_else(now);
        // The hash goes as it is: it is written again when they sign in.
        let added = tx.execute(
            "INSERT INTO users (id, username, provider, email, password_hash, oidc_issuer, oidc_subject, active,
             created_at, updated_at, last_login_at)
             VALUES (?1, ?2, ?3, nullif(?4, ''), nullif(?5, ''), nullif(?6, ''), nullif(?7, ''), ?8, ?9, ?9, ?10)
             ON CONFLICT DO NOTHING",
            params![
                text(&user, "id"),
                text(&user, "username"),
                provider as i32,
                text(&user, "email"),
                text(&user, "password_hash"),
                text(&user, "oidc_issuer"),
                text(&user, "oidc_subject"),
                flag(&user, "is_active"),
                made,
                moment(&user, "last_login"),
            ],
        )?;
        if added == 0 {
            let name = text(&user, "username");
            report.notes.push(format!("there are two accounts called {name}, and only the first one was brought"));
        }
        report.accounts += added;
    }
    for given in rows(old, "user_roles")? {
        let source = named!(RoleSource, "ROLE_SOURCE_", text(&given, "source")).unwrap_or(RoleSource::Local);
        tx.execute(
            "INSERT INTO user_roles SELECT u.id, r.id, ?3 FROM users u, roles r WHERE u.id = ?1 AND r.name = ?2
             ON CONFLICT DO NOTHING",
            params![text(&given, "user_id"), text(&given, "role_name"), source as i32],
        )?;
    }
    for token in rows(old, "api_tokens")?.iter().filter(|token| !flag(token, "is_module_token")) {
        tx.execute(
            "INSERT INTO api_tokens SELECT ?1, ?2, id, ?4, ?5, ?6, ?7 FROM users WHERE id = ?3",
            params![
                text(token, "id"),
                text(token, "token_hash"),
                text(token, "user_id"),
                text(token, "name"),
                moment(token, "created_at").unwrap_or_else(now),
                moment(token, "expires_at"),
                moment(token, "last_used_at"),
            ],
        )?;
    }
    Ok(())
}

fn proxy(tx: &Transaction, old: &Connection) -> Result<Routing> {
    let mut routing = Routing::load(tx)?;
    if let Some(own) = rows(old, "proxy_configs")?.first() {
        routing.config.enabled = flag(own, "enabled");
        routing.config.base_url = routing::tidy(text(own, "base_url"));
    }
    let listeners = rows(old, "proxy_listeners")?;
    if !listeners.is_empty() {
        let read = |row: &Fields| ProxyListener {
            id: text(row, "id").to_owned(),
            name: text(row, "name").to_owned(),
            description: text(row, "description").to_owned(),
            port: number(row, "port"),
            enabled: flag(row, "enabled"),
            is_default: flag(row, "is_default"),
            created_at: moment(row, "created_at").map(time),
            updated_at: moment(row, "updated_at").map(time),
            ..Default::default()
        };
        routing.listeners = listeners.iter().map(read).collect();
    }
    routing.save(tx)?;
    Ok(routing)
}

/// The settings that somebody chose there and exist here.
fn chosen(row: &Fields) -> Settings {
    // `j_vm_xx_opts` there is `jvmXxOpts` here.
    let plain = |name: &str| name.replace('_', "").to_lowercase();
    let there: HashMap<String, &String> = row.iter().map(|(name, value)| (plain(name), value)).collect();
    let mut own = Settings::new();
    for setting in crate::meta::SETTINGS.iter().filter(|setting| !setting.system) {
        let Some(value) = there.get(&plain(setting.key)).filter(|value| !value.is_empty()) else { continue };
        let value = match (setting.kind, value.as_str()) {
            (crate::meta::Kind::Flag, "1") => "true",
            (crate::meta::Kind::Flag, "0") => "false",
            (_, value) => value,
        };
        // One that is not valid any more goes back to the default.
        let _ = settings::update(&mut own, [(setting.key.to_owned(), value.to_owned())]);
    }
    own
}

/// What the image of Docker wrote about the modpack that it installed.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Manifest {
    files: Vec<String>,
    project_slug: String,
    version_id: String,
    mod_id: serde_json::Value,
    file_id: serde_json::Value,
}

const MANIFESTS: [(&str, &str); 2] =
    [("modrinth", ".modrinth-modpack-manifest.json"), ("curseforge", ".curseforge-manifest.json")];

/// The modpack of a server, by the files that it left.
fn pack_of(read: &mut dyn FnMut(&str) -> Option<Vec<u8>>, known: &[Fields]) -> Option<packs::Installed> {
    for (from, name) in MANIFESTS {
        let Some(own) = read(name).and_then(|raw| serde_json::from_slice::<Manifest>(&raw).ok()) else { continue };
        let (project, version) = if from == "modrinth" {
            let own_id = known.iter().find(|pack| {
                text(pack, "indexer") == from
                    && [text(pack, "slug"), text(pack, "indexer_id")].contains(&&*own.project_slug)
            });
            (own_id.map_or(own.project_slug.clone(), |pack| text(pack, "indexer_id").to_owned()), own.version_id)
        } else {
            let plain = |id: serde_json::Value| id.to_string().trim_matches('"').to_owned();
            (plain(own.mod_id), plain(own.file_id))
        };
        if [&project, &version].iter().any(|id| id.is_empty() || *id == "null" || *id == "0") {
            continue;
        }
        let mut files = BTreeMap::new();
        for path in own.files {
            if let Some(content) = read(&path) {
                files.insert(path, hex::encode(Sha1::digest(&content)));
            }
        }
        return Some(packs::Installed { id: format!("{from}:{project}"), version, files });
    }
    None
}

fn games(
    tx: &Transaction,
    old: &Connection,
    from: &Old,
    data: &Path,
    routing: &Routing,
    placed: &mut Placed,
    report: &mut Report,
) -> Result<()> {
    let configs = rows(old, "server_configs")?;
    let known = rows(old, "indexed_modpacks")?;
    if let Some(row) = configs.iter().find(|row| text(row, "id") == "global-settings") {
        let mut defaults = chosen(row);
        // Whoever creates a server accepts the licence, each time.
        defaults.remove("eula");
        defaults.remove("rconPassword");
        if let Some(key) = row.get("cf_api_key").filter(|key| !key.is_empty()) {
            defaults.insert(settings::KEY.into(), key.clone());
        }
        servers::save_defaults(tx, &defaults)?;
    }
    for row in rows(old, "servers")? {
        let (id, name) = (text(&row, "id"), text(&row, "name"));
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '-';
        ensure!(!id.is_empty() && id.chars().all(plain), "the server {name} has an identifier that is not valid");
        let mut note = |what: String| report.notes.push(format!("{name}: {what}"));
        // The old path is the one inside of its container.
        let folder = Path::new(text(&row, "data_path")).file_name().context("a server has no folder")?.to_owned();
        let there = from.data.join("servers").join(&folder);
        let home = data.join("servers").join(id);
        if there.is_dir() {
            println!("{name}: bringing its files");
            fs::create_dir_all(data.join("servers"))?;
            placed.push((there.clone(), home.clone()));
            bring(&there, &home, from.take)?;
        } else {
            note("its files are not there, so it begins empty".into());
            fs::create_dir_all(&home)?;
        }

        let found = imports::look(&home);
        let known_loader = named!(ModLoader, "MOD_LOADER_", text(&row, "mod_loader"));
        let written = known_loader.filter(|loader| install::installs(*loader));
        let loader = written.unwrap_or(found.loader);
        let mc_version = match text(&row, "mc_version") {
            version if version.starts_with(|c: char| c.is_ascii_digit()) => version.to_owned(),
            _ => found.mc_version.clone(),
        };
        let config = configs.iter().find(|config| text(config, "server_id") == id);
        let mut own = config.map(chosen).unwrap_or_default();
        own.remove("rconPassword");
        if loader != ModLoader::Custom {
            own.remove("customServer");
            own.remove("customJarExec");
        }
        for (key, value) in found.settings.iter().filter(|(_, value)| !value.is_empty()) {
            own.insert(key.clone(), value.clone());
        }
        if found.loader == loader && found.mc_version == mc_version && !found.loader_version.is_empty() {
            own.insert("loaderVersion".into(), found.loader_version.clone());
        }
        if written.is_none() && loader == ModLoader::Custom {
            note("Cubel does not install its loader any more: it goes on with its own jar".into());
        }
        let agreed = fs::read_to_string(home.join("eula.txt")).is_ok_and(|raw| raw.contains("eula=true"));
        own.insert("eula".into(), agreed.to_string());

        let mut read = |path: &str| {
            let inside = Path::new(path).components().all(|part| matches!(part, std::path::Component::Normal(_)));
            inside.then(|| fs::read(home.join(path)).ok()).flatten()
        };
        let pack = pack_of(&mut read, &known);
        let had = config.is_some_and(|own| {
            ["modrinth_modpack", "cf_page_url", "cf_slug", "cf_modpack_zip"]
                .iter()
                .any(|name| !text(own, name).is_empty())
        });
        if had && pack.is_none() {
            note("it keeps the files of its modpack, but it has to be chosen again to update it".into());
        }

        let mut server = Server {
            id: id.to_owned(),
            name: name.chars().filter(|c| !c.is_control()).take(64).collect(),
            description: text(&row, "description").to_owned(),
            mod_loader: loader as i32,
            mc_version,
            port: number(&row, "port"),
            max_players: number(&row, "max_players"),
            memory: number(&row, "memory").max(1024),
            docker_image: text(&row, "docker_image").to_owned(),
            detached: flag(&row, "detached"),
            auto_start: flag(&row, "auto_start"),
            modpack_id: pack.as_ref().map(|pack| pack.id.clone()).unwrap_or_default(),
            modpack_version_id: pack.as_ref().map(|pack| pack.version.clone()).unwrap_or_default(),
            created_at: moment(&row, "created_at").map(time),
            updated_at: Some(time(now())),
            last_started: moment(&row, "last_started").map(time),
            proxy_hostnames: Some(text(&row, "proxy_hostname").to_owned())
                .filter(|host| !host.is_empty())
                .into_iter()
                .collect(),
            proxy_listener_id: text(&row, "proxy_listener_id").to_owned(),
            ..Default::default()
        };
        if servers::java_of(&server.docker_image).is_none() {
            // The one that the version of the game needs.
            server.docker_image.clear();
        }
        if routing.listener(&server.proxy_listener_id).is_none() {
            server.proxy_listener_id.clear();
        }
        if !matches!(text(&row, "docker_overrides"), "" | "null" | "{}") {
            note("its own options of Docker were not brought: look at them in its settings".into());
        }

        let others = servers::list(tx)?;
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Port {
            name: String,
            container_port: i32,
            host_port: i32,
            protocol: String,
        }
        if !(1024..=65535).contains(&server.port) || servers::check(&mut server.clone(), &others).is_err() {
            // Those behind the proxy had none.
            let free = servers::free_port(&others, routing, &[]).context("there are no free ports")?;
            if server.port != 0 {
                note(format!("the port {} could not be used, so it has the {free}", server.port));
            }
            server.port = free.into();
        }
        for port in
            serde_json::from_str::<Option<Vec<Port>>>(text(&row, "additional_ports")).ok().flatten().unwrap_or_default()
        {
            let protocol = if port.protocol == "udp" { ModuleProtocol::Udp } else { ModuleProtocol::Tcp };
            let host_port = port.host_port;
            server.additional_ports.push(NetworkPort {
                name: port.name,
                container_port: port.container_port,
                host_port,
                protocol: protocol as i32,
                ..Default::default()
            });
            if let Err(error) = servers::check(&mut server.clone(), &others) {
                server.additional_ports.pop();
                note(format!("its additional port {host_port} was not brought: {error}"));
            }
        }
        servers::check(&mut server, &others).with_context(|| name.to_owned())?;
        if let Err(error) = routing.check(&mut server.clone(), &others) {
            note(format!("its address by name was not brought: {error}"));
            server.proxy_hostnames.clear();
            server.proxy_listener_id.clear();
        }
        routing.check(&mut server, &others).with_context(|| name.to_owned())?;

        let record = Record { config: server, settings: own, installed: None, pack };
        servers::save(tx, &record)?;
        #[derive(Deserialize)]
        struct Change {
            file: String,
            key: String,
            value: String,
        }
        let changes = fs::read(home.join(".cubel/kept-settings.json")).ok();
        let changes = changes.and_then(|raw| serde_json::from_slice::<Vec<Change>>(&raw).ok()).unwrap_or_default();
        for Change { file, key, value } in changes {
            if kept::is_settings(&file) {
                kept::keep(tx, id, &Kept { file, key, value })?;
            }
        }
        if let Some(backups) = &from.backups {
            let there = backups.join(&folder);
            if there.is_dir() {
                let here = data.join("backups").join(id);
                report.backups += copies(tx, (&there, &here), from.take, placed, &record, &known)?;
            }
        }
        report.servers.push(name.to_owned());
    }
    Ok(())
}

/// What a copy says of itself in the comment of its archive.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Label {
    scope: String,
    reason: String,
    server: State,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct State {
    mc_version: String,
    mod_loader: String,
}

/// The paths that were chosen when an archive was made: those whose folder is
/// not itself inside.
fn roots(names: &[String]) -> Vec<String> {
    let folders: std::collections::HashSet<&str> = names.iter().filter_map(|name| name.strip_suffix('/')).collect();
    let mut own: Vec<String> = names
        .iter()
        .map(|name| name.trim_end_matches('/'))
        .filter(|name| {
            !Path::new(name)
                .ancestors()
                .skip(1)
                .any(|above| above.to_str().is_some_and(|above| folders.contains(above)))
        })
        .map(str::to_owned)
        .collect();
    own.sort();
    own.dedup();
    own
}

fn copies(
    tx: &Transaction,
    (from, to): (&Path, &Path),
    take: bool,
    placed: &mut Placed,
    record: &Record,
    known: &[Fields],
) -> Result<usize> {
    fs::create_dir_all(to)?;
    let mut all = Vec::new();
    for entry in fs::read_dir(from).with_context(|| format!("could not read {}", from.display()))? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else { continue };
        if entry.file_type()?.is_file() && name.ends_with(".zip") {
            let meta = entry.metadata()?;
            let at = meta.modified()?.duration_since(std::time::UNIX_EPOCH).map_or(0, |at| at.as_secs() as i64);
            all.push((at, name, meta.len()));
        }
    }
    all.sort();
    let mut count = 0;
    for (at, name, size) in all {
        // One that is broken is of no use to anybody.
        let Ok(mut zip) = zip::ZipArchive::new(io::BufReader::new(fs::File::open(from.join(&name))?)) else { continue };
        let label: Label = serde_json::from_slice(zip.comment()).unwrap_or_default();
        let whole = label.scope == "full";
        let names: Vec<String> = zip.file_names().flatten().map(|name| name.replace('\\', "/")).collect();
        let mut config = record.config.clone();
        let mut pack = None;
        if whole {
            let mut read = |path: &str| {
                let mut content = Vec::new();
                zip.by_name(path).ok()?.read_to_end(&mut content).ok()?;
                Some(content)
            };
            pack = pack_of(&mut read, known);
            config.modpack_id = pack.as_ref().map(|pack| pack.id.clone()).unwrap_or_default();
            config.modpack_version_id = pack.as_ref().map(|pack| pack.version.clone()).unwrap_or_default();
            if !label.server.mc_version.is_empty() {
                config.mc_version = label.server.mc_version.clone();
            }
            let loader = named!(ModLoader, "MOD_LOADER_", label.server.mod_loader);
            if let Some(loader) = loader.filter(|loader| install::installs(*loader)) {
                config.mod_loader = loader as i32;
            }
        }
        let mut settings = record.settings.clone();
        if whole && (config.mod_loader, &config.mc_version) != (record.config.mod_loader, &record.config.mc_version) {
            settings.remove("loaderVersion");
        }
        placed.push((from.join(&name), to.join(&name)));
        if !take || fs::rename(from.join(&name), to.join(&name)).is_err() {
            fs::copy(from.join(&name), to.join(&name)).with_context(|| format!("could not copy {name}"))?;
        }
        let reason = match label.reason.as_str() {
            "scheduled" => BackupReason::Task,
            reason if reason.contains("restore") => BackupReason::BeforeRestore,
            reason if reason.contains("update") || reason.contains("modpack") => BackupReason::BeforeUpdate,
            _ => BackupReason::Manual,
        };
        let backup = Backup {
            name: name.clone(),
            size: size as i64,
            created_at: Some(time(at)),
            scope: match label.scope.as_str() {
                "full" => BackupScope::Full,
                "custom" => BackupScope::Paths,
                _ => BackupScope::World,
            } as i32,
            reason: reason as i32,
            mc_version: config.mc_version.clone(),
            modpack_version_id: config.modpack_version_id.clone(),
            paths: if whole { vec![String::new()] } else { roots(&names) },
            task_id: String::new(),
        };
        let before = Before { config, settings, installed: None, pack };
        tx.execute(
            "INSERT INTO backups VALUES (?1, ?2, ?3, ?4, ?5)",
            params![record.config.id, name, at, serde_json::to_string(&backup)?, serde_json::to_string(&before)?],
        )?;
        count += 1;
    }
    Ok(count)
}

fn chores(tx: &Transaction, old: &Connection, report: &mut Report) -> Result<()> {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Own {
        command: String,
        paths: Vec<String>,
        retention_days: i32,
        max_backups: i32,
        min_backups: i32,
        script_path: String,
        args: Vec<String>,
        url: String,
        secret: String,
        payload_template: String,
        headers: HashMap<String, String>,
        max_retries: i32,
        retry_delay_ms: i32,
        timeout_ms: i32,
    }
    for row in rows(old, "scheduled_tasks")? {
        let own: Own = serde_json::from_str(text(&row, "config")).unwrap_or_default();
        let kind = named!(TaskType, "TASK_TYPE_", text(&row, "task_type")).unwrap_or_default();
        let mut task = ScheduledTask {
            id: text(&row, "id").to_owned(),
            server_id: text(&row, "server_id").to_owned(),
            name: text(&row, "name").to_owned(),
            description: text(&row, "description").to_owned(),
            task_type: kind as i32,
            status: named!(TaskStatus, "TASK_STATUS_", text(&row, "status")).unwrap_or(TaskStatus::Disabled) as i32,
            schedule: named!(ScheduleType, "SCHEDULE_TYPE_", text(&row, "schedule")).unwrap_or_default() as i32,
            cron_expr: text(&row, "cron_expr").to_owned(),
            interval_secs: number(&row, "interval_secs"),
            run_at: moment(&row, "run_at").map(time),
            last_run: moment(&row, "last_run").map(time),
            timezone: text(&row, "timezone").to_owned(),
            timeout: number(&row, "timeout"),
            retry_count: number(&row, "retry_count"),
            retry_delay: number(&row, "retry_delay"),
            require_online: flag(&row, "require_online"),
            failure_notify: flag(&row, "failure_notify"),
            created_at: moment(&row, "created_at").map(time),
            updated_at: moment(&row, "updated_at").map(time),
            event_triggers: serde_json::from_str::<Option<Vec<i32>>>(text(&row, "event_triggers"))
                .ok()
                .flatten()
                .unwrap_or_default(),
            ..Default::default()
        };
        match kind {
            TaskType::Command => task.command_config = Some(CommandTaskConfig { command: own.command }),
            TaskType::Backup => {
                let whole = own.paths.iter().any(|path| matches!(path.trim_matches('/'), "" | "."));
                task.backup_config = Some(BackupTaskConfig {
                    paths: if whole { Vec::new() } else { own.paths },
                    whole_server: whole,
                    retention_days: own.retention_days,
                    max_backups: own.max_backups,
                    min_backups: own.min_backups,
                });
            }
            TaskType::Script => {
                let script_path = own.script_path.trim_start_matches("/data/").to_owned();
                task.script_config = Some(ScriptTaskConfig { script_path, args: own.args });
            }
            TaskType::Webhook => {
                task.webhook_config = Some(WebhookTaskConfig {
                    url: own.url,
                    secret: own.secret,
                    payload_template: own.payload_template,
                    headers: own.headers,
                    max_retries: own.max_retries,
                    retry_delay_ms: own.retry_delay_ms,
                    timeout_ms: own.timeout_ms,
                });
            }
            _ => {}
        }
        match tasks::check(&mut task).and_then(|()| tasks::save(tx, &task)) {
            Ok(()) => report.tasks += 1,
            Err(error) if error.code == crate::connect::Code::Internal => bail!("the task {}: {error}", task.name),
            Err(error) => report.notes.push(format!("the task {} was not brought: {error}", task.name)),
        }
    }
    Ok(())
}
