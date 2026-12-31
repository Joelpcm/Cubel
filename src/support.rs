//! What helps to find out why something does not work: the log of the panel,
//! checks of the machine, and a file with both to send to somebody.

use crate::{
    Timestamp, archive, crypto,
    proto::{
        DiagnosticCategory as Category, DiagnosticCheck, DiagnosticReport, DiagnosticSeverity as Severity,
        GetVersionStatusResponse, SupportBundleState as State,
    },
    proxy::Proxy,
    servers::{Record, Servers},
    settings,
    transfers::Transfers,
};
use anyhow::Result;
use futures_util::future::join_all;
use parking_lot::Mutex;
use reqwest::Client;
use serde_json::json;
use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    time::{Duration, Instant},
};
use tracing_subscriber::fmt::MakeWriter;
use zip::{ZipWriter, write::SimpleFileOptions};

const LOG: &str = "panel.log";
/// A full log takes the place of the one before.
const MOST_LOG: u64 = 5 << 20;
/// How much of the end of each file goes in a bundle.
const MOST_IN_BUNDLE: u64 = 5 << 20;
const KEEP_BUNDLE: Duration = Duration::from_secs(3600);
const LOOK_VERSION: Duration = Duration::from_secs(6 * 3600);
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Where games, mods and images come from.
pub const SOURCES: &[(&str, &str)] = &[
    ("Mojang", "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json"),
    ("Modrinth", "https://api.modrinth.com/v2/"),
    ("Docker Hub", "https://registry-1.docker.io/v2/"),
];
pub const RELEASES: &str = "https://api.github.com/repos/Joelpcm/Cubel/releases/latest";

/// The log of the panel in a file, for who cannot read the one of the system.
#[derive(Clone)]
pub struct Journal(Arc<Mutex<Pages>>);

struct Pages {
    path: PathBuf,
    file: File,
    size: u64,
}

fn page(path: &Path) -> io::Result<File> {
    OpenOptions::new().append(true).create(true).mode(0o600).open(path)
}

impl Journal {
    pub fn open(folder: &Path) -> io::Result<Self> {
        std::fs::create_dir_all(folder)?;
        let path = folder.join(LOG);
        let file = page(&path)?;
        let size = file.metadata()?.len();
        Ok(Self(Arc::new(Mutex::new(Pages { path, file, size }))))
    }

    fn path(&self) -> PathBuf {
        self.0.lock().path.clone()
    }

    /// The last lines, and how big the whole file is.
    pub fn read(&self, lines: usize) -> io::Result<(String, u64)> {
        let path = self.path();
        let size = std::fs::metadata(&path)?.len();
        let text = end(File::open(&path)?, MOST_LOG)?;
        let from = if lines == 0 { 0 } else { text.lines().count().saturating_sub(lines) };
        Ok((text.lines().skip(from).collect::<Vec<_>>().join("\n"), size))
    }
}

impl Write for &Journal {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        let mut pages = self.0.lock();
        if pages.size > MOST_LOG {
            std::fs::rename(&pages.path, pages.path.with_extension("old.log"))?;
            pages.file = page(&pages.path)?;
            pages.size = 0;
        }
        pages.file.write_all(line)?;
        pages.size += line.len() as u64;
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Journal {
    type Writer = &'a Journal;

    fn make_writer(&'a self) -> Self::Writer {
        self
    }
}

/// The end of a text that may be long.
fn end(mut file: File, most: u64) -> io::Result<String> {
    let size = file.metadata()?.len();
    file.seek(SeekFrom::Start(size.saturating_sub(most)))?;
    let mut raw = Vec::new();
    file.take(most).read_to_end(&mut raw)?;
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

#[derive(Default)]
struct Diagnostics {
    running: bool,
    last: Option<DiagnosticReport>,
}

pub struct Bundle {
    owner: String,
    pub state: State,
    pub message: String,
    pub path: PathBuf,
    pub since: Timestamp,
    pub report: Option<DiagnosticReport>,
    began: Instant,
}

pub struct Support {
    servers: Arc<Servers>,
    transfers: Arc<Transfers>,
    proxy: Mutex<Weak<Proxy>>,
    pub journal: Journal,
    data: PathBuf,
    client: Client,
    sources: Vec<(String, String)>,
    releases: String,
    diagnostics: Mutex<Diagnostics>,
    bundles: Mutex<HashMap<String, Bundle>>,
    version: tokio::sync::Mutex<Option<(Instant, GetVersionStatusResponse)>>,
}

fn now() -> Timestamp {
    let now = chrono::Utc::now();
    Timestamp { seconds: now.timestamp(), nanos: now.timestamp_subsec_nanos() as i32 }
}

/// What a check found, without how long it took.
struct Found {
    severity: Severity,
    summary: String,
    remedy: String,
    facts: Vec<(&'static str, String)>,
}

impl Found {
    fn new(severity: Severity, summary: impl Into<String>) -> Self {
        Self { severity, summary: summary.into(), remedy: String::new(), facts: Vec::new() }
    }

    fn pass(summary: impl Into<String>) -> Self {
        Self::new(Severity::Pass, summary)
    }

    fn fix(mut self, remedy: impl Into<String>) -> Self {
        self.remedy = remedy.into();
        self
    }

    fn fact(mut self, name: &'static str, value: impl ToString) -> Self {
        self.facts.push((name, value.to_string()));
        self
    }
}

async fn check(id: &str, category: Category, title: &str, found: impl Future<Output = Found>) -> DiagnosticCheck {
    let began = Instant::now();
    let found = found.await;
    DiagnosticCheck {
        id: id.into(),
        category: category as i32,
        title: title.into(),
        severity: found.severity as i32,
        summary: found.summary,
        detail: String::new(),
        remedy: found.remedy,
        duration_ms: began.elapsed().as_millis() as i64,
        facts: found.facts.into_iter().map(|(name, value)| (name.to_owned(), value)).collect(),
    }
}

fn gib(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / f64::from(1 << 30))
}

/// A line of `/proc/meminfo`, in bytes.
fn memory(name: &str) -> u64 {
    let all = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let line = all.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(':'));
    line.and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok()).unwrap_or_default() << 10
}

/// Whether a version such as `v1.10.0` goes after another.
fn newer(one: &str, other: &str) -> bool {
    let parts = |text: &str| -> Vec<u64> {
        let text = text.trim_start_matches('v').split(['-', '+']).next().unwrap_or_default();
        text.split('.').map(|part| part.parse().unwrap_or(0)).collect()
    };
    parts(one) > parts(other)
}

impl Support {
    pub fn new(
        servers: &Arc<Servers>,
        transfers: &Arc<Transfers>,
        journal: Journal,
        data: &Path,
        sources: &[(&str, &str)],
        releases: &str,
    ) -> Result<Arc<Self>> {
        let client = Client::builder()
            .user_agent(concat!("Cubel/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(10))
            .build()?;
        Ok(Arc::new(Self {
            servers: servers.clone(),
            transfers: transfers.clone(),
            proxy: Mutex::default(),
            journal,
            data: data.to_owned(),
            client,
            sources: sources.iter().map(|(name, url)| (name.to_string(), url.to_string())).collect(),
            releases: releases.into(),
            diagnostics: Mutex::default(),
            bundles: Mutex::default(),
            version: tokio::sync::Mutex::default(),
        }))
    }

    pub fn meet(&self, proxy: &Arc<Proxy>) {
        *self.proxy.lock() = Arc::downgrade(proxy);
    }

    pub fn last_report(&self) -> (Option<DiagnosticReport>, bool) {
        let own = self.diagnostics.lock();
        (own.last.clone(), own.running)
    }

    /// Run the checks in the background, unless they are already running.
    pub fn diagnose(self: &Arc<Self>, trigger: &'static str) {
        if std::mem::replace(&mut self.diagnostics.lock().running, true) {
            return;
        }
        let own = self.clone();
        tokio::spawn(async move {
            // Also if a check panics, or it would never run again.
            let done = tokio::spawn({
                let own = own.clone();
                async move { own.report(trigger).await }
            });
            let report = done.await;
            let mut diagnostics = own.diagnostics.lock();
            diagnostics.running = false;
            match report {
                Ok(report) => diagnostics.last = Some(report),
                Err(error) => tracing::error!("the checks could not run: {error}"),
            }
        });
    }

    async fn report(&self, trigger: &str) -> DiagnosticReport {
        let started_at = Some(now());
        let mut checks = vec![
            check("machine.version", Category::Environment, "Version", self.machine()).await,
            check("machine.memory", Category::Environment, "Memory", async { self.memory() }).await,
            check("machine.limits", Category::Environment, "Limits of each server", async { limits() }).await,
            check("machine.linger", Category::Environment, "Without anybody signed in", async { lingers() }).await,
            check("storage.disk", Category::Storage, "Disk", async { self.disk() }).await,
            check("storage.database", Category::Storage, "Database", async { self.database() }).await,
            check("podman.answers", Category::Containers, "Podman", self.podman()).await,
            check("proxy.listeners", Category::Proxy, "Ports for players", async { self.listeners() }).await,
            check("network.public", Category::Network, "Address on the Internet", self.address()).await,
            check("auth.door", Category::Auth, "Who can enter", async { self.door() }).await,
        ];
        let sources = self.sources.iter().map(|(name, url)| {
            let id = format!("upstream.{}", name.to_lowercase().replace(' ', "-"));
            async move { check(&id, Category::Upstream, name, self.source(name, url)).await }
        });
        checks.extend(join_all(sources).await);
        checks.push(check("upstream.curseforge", Category::Upstream, "CurseForge", async { self.curseforge() }).await);
        let count = |severity: Severity| checks.iter().filter(|one| one.severity() == severity).count() as i32;
        DiagnosticReport {
            started_at,
            finished_at: Some(now()),
            trigger: trigger.into(),
            version: VERSION.into(),
            pass_count: count(Severity::Pass),
            info_count: count(Severity::Info),
            warn_count: count(Severity::Warn),
            fail_count: count(Severity::Fail),
            skip_count: count(Severity::Skip),
            checks,
        }
    }

    async fn machine(&self) -> Found {
        let system = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
        let system = system.lines().find_map(|line| line.strip_prefix("PRETTY_NAME=")).unwrap_or("Linux");
        let system = system.trim_matches('"');
        let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
        let status = self.version().await;
        let found = if status.update_available {
            let newest = format!("There is a newer version, {}", status.latest_version);
            Found::new(Severity::Info, newest).fix(format!("What is new in it: {}", status.release_url))
        } else {
            Found::pass(format!("Cubel {VERSION} on {system}"))
        };
        found.fact("version", VERSION).fact("system", system).fact("kernel", kernel.trim())
    }

    fn memory(&self) -> Found {
        let (total, free) = (memory("MemTotal"), memory("MemAvailable"));
        let all = self.servers.list().unwrap_or_default();
        let promised: u64 = all.iter().map(|record| (record.config.memory.max(0) as u64) << 20).sum();
        let found = if total > 0 && promised > total {
            Found::new(Severity::Warn, format!("The servers may use {} together, and there are {}", gib(promised), gib(total)))
                .fix("With all of them on, the system may kill one to get memory back. Give them less, or do not have all on at once.")
        } else {
            Found::pass(format!("{} free of {}", gib(free), gib(total)))
        };
        found.fact("total", gib(total)).fact("free", gib(free)).fact("given to servers", gib(promised))
    }

    fn disk(&self) -> Found {
        let space = match rustix::fs::statvfs(&self.data) {
            Ok(space) => space,
            Err(error) => return Found::new(Severity::Fail, format!("The data folder cannot be read: {error}")),
        };
        if let Err(error) = tempfile_in(&self.data) {
            return Found::new(Severity::Fail, format!("The data folder cannot be written: {error}"))
                .fix("Its owner must be the user that runs Cubel.");
        }
        let (free, total) = (space.f_bavail * space.f_frsize, space.f_blocks * space.f_frsize);
        let found = match free {
            0..0x4000_0000 => Found::new(Severity::Fail, format!("Only {} free", gib(free))),
            0x4000_0000..0x1_4000_0000 => Found::new(Severity::Warn, format!("Only {} free", gib(free))),
            _ => Found::pass(format!("{} free of {}", gib(free), gib(total))),
        };
        let found = if found.severity == Severity::Pass {
            found
        } else {
            found.fix("If the disk fills up, worlds cannot be saved. Delete old backups or servers that nobody uses.")
        };
        found.fact("folder", self.data.display())
    }

    fn database(&self) -> Found {
        let checked = self.servers.accounts.db.with(|tx| tx.query_row("PRAGMA quick_check(1)", [], |row| row.get(0)));
        match checked.map_err(|error: rusqlite::Error| error.to_string()) {
            Ok(answer) if answer == "ok" => Found::pass("It is healthy"),
            Ok(problem) | Err(problem) => Found::new(Severity::Fail, format!("It is damaged: {problem}"))
                .fix("Stop Cubel and put back a copy of panel.db from before."),
        }
    }

    async fn podman(&self) -> Found {
        match self.servers.engine.version().await {
            Ok(version) => Found::pass(format!("Podman {version} answers, without root")).fact("version", version),
            Err(error) => Found::new(Severity::Fail, format!("Podman does not answer: {error:#}"))
                .fix("Run: systemctl --user restart podman.socket"),
        }
    }

    fn listeners(&self) -> Found {
        let Some(proxy) = self.proxy.lock().upgrade() else {
            return Found::new(Severity::Skip, "It is starting");
        };
        let routing = self.servers.routing();
        let listeners: Vec<_> =
            routing.listeners.iter().filter(|listener| routing.config.enabled && listener.enabled).collect();
        let failed: Vec<String> = listeners
            .iter()
            .filter(|listener| !proxy.failure(&listener.id).is_empty())
            .map(|listener| format!("{} ({}): {}", listener.name, listener.port, proxy.failure(&listener.id)))
            .collect();
        if !failed.is_empty() {
            return Found::new(Severity::Fail, format!("Cannot open {}", failed.join("; ")))
                .fix("Another program may be using that port. Choose another one on the Network page.");
        }
        match listeners.len() {
            0 => Found::new(Severity::Info, "No shared port: each server has its own"),
            count => Found::pass(format!("{count} open")),
        }
    }

    async fn address(&self) -> Found {
        let proxy = self.proxy.lock().upgrade();
        let Some(proxy) = proxy else { return Found::new(Severity::Skip, "It is starting") };
        match proxy.public_ip().await.as_str() {
            "" => Found::new(Severity::Warn, "It could not be found out")
                .fix("Check that this machine has Internet and that its DNS answers."),
            ip => {
                let (_, closed) = proxy.look().await;
                if closed.is_empty() {
                    return Found::pass(format!("The Internet sees {ip}")).fix(
                        "For friends to connect from outside, the router must send the port of the game to this machine.",
                    );
                }
                let closed = closed.iter().map(u16::to_string).collect::<Vec<_>>().join(", ");
                Found::new(Severity::Warn, format!("The router does not let these ports through: {closed}"))
                    .fix("Add a rule in the router that sends them, as TCP, to this machine.")
            }
        }
    }

    fn door(&self) -> Found {
        let settings = self.servers.accounts.settings();
        if settings.anonymous {
            return Found::new(Severity::Warn, "Anybody who finds the panel enters without an account")
                .fix("Turn it off in Settings, Authentication, unless that is what you want.");
        }
        if settings.registration {
            return Found::new(Severity::Info, "Anybody who finds the panel can create an account");
        }
        Found::pass("Only who has an account, or an invitation")
    }

    async fn source(&self, name: &str, url: &str) -> Found {
        match self.client.get(url).send().await {
            // Those that ask for a password also answer.
            Ok(answer) if !answer.status().is_server_error() => Found::pass("It answers"),
            Ok(answer) => Found::new(Severity::Warn, format!("It has problems: {}", answer.status()))
                .fix(format!("It is {name} that fails. Try again later.")),
            Err(error) => Found::new(Severity::Fail, format!("It cannot be reached: {}", error.without_url()))
                .fix("Check that this machine has Internet and that no firewall blocks it."),
        }
    }

    fn curseforge(&self) -> Found {
        match self.servers.packs.key() {
            Ok(key) if !key.is_empty() => Found::pass("There is a key"),
            _ => Found::new(Severity::Info, "Without a key, only Modrinth is searched")
                .fix("Get a free one at console.curseforge.com and write it in Settings, Server defaults."),
        }
    }

    /// The version that runs and the newest one that was published.
    pub async fn version(&self) -> GetVersionStatusResponse {
        let mut known = self.version.lock().await;
        if let Some((at, status)) = known.as_ref() {
            let fresh = if status.check_error.is_empty() { LOOK_VERSION } else { LOOK_VERSION / 24 };
            if at.elapsed() < fresh {
                return status.clone();
            }
        }
        let mut status =
            GetVersionStatusResponse { current_version: VERSION.into(), checked_at: Some(now()), ..Default::default() };
        let asked = async {
            let answer = self.client.get(&self.releases).send().await?.error_for_status()?;
            anyhow::Ok(answer.json::<serde_json::Value>().await?)
        };
        match asked.await {
            Ok(release) => {
                status.latest_version = release["tag_name"].as_str().unwrap_or_default().trim_start_matches('v').into();
                status.release_url = release["html_url"].as_str().unwrap_or_default().into();
                status.update_available = newer(&status.latest_version, VERSION);
            }
            Err(error) => {
                tracing::debug!("the newest version: {error:#}");
                status.check_error = "the newest version could not be looked up".into();
            }
        }
        *known = Some((Instant::now(), status.clone()));
        status
    }

    /// Begin to write a file with everything about these servers.
    pub fn pack(self: &Arc<Self>, owner: &str, servers: Vec<Record>) -> String {
        let id = crypto::new_id();
        let bundle = Bundle {
            owner: owner.into(),
            state: State::Running,
            message: String::new(),
            path: self.transfers.scratch(),
            since: now(),
            report: None,
            began: Instant::now(),
        };
        let path = bundle.path.clone();
        {
            let mut bundles = self.bundles.lock();
            bundles.retain(|_, old| {
                let keep = old.state == State::Running || old.began.elapsed() < KEEP_BUNDLE;
                if !keep {
                    let _ = std::fs::remove_file(&old.path);
                }
                keep
            });
            bundles.insert(id.clone(), bundle);
        }
        let (own, name) = (self.clone(), id.clone());
        tokio::spawn(async move {
            let task = tokio::spawn({
                let own = own.clone();
                async move {
                    let report = own.report("bundle").await;
                    own.diagnostics.lock().last = Some(report.clone());
                    let kept = report.clone();
                    tokio::task::spawn_blocking(move || own.write(&path, &servers, &report)).await??;
                    anyhow::Ok(kept)
                }
            });
            let done = task.await.map_err(anyhow::Error::from).flatten();
            if let Some(bundle) = own.bundles.lock().get_mut(&name) {
                match done {
                    Ok(report) => (bundle.state, bundle.report) = (State::Ready, Some(report)),
                    Err(error) => {
                        tracing::error!("the support bundle: {error:#}");
                        let _ = std::fs::remove_file(&bundle.path);
                        (bundle.state, bundle.message) = (State::Failed, format!("{error:#}"));
                    }
                }
            }
        });
        id
    }

    fn write(&self, path: &Path, servers: &[Record], report: &DiagnosticReport) -> Result<()> {
        archive::check_room(&self.data, MOST_IN_BUNDLE * (2 + servers.len() as u64))?;
        let out = OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
        let mut zip = ZipWriter::new(out);
        let mut add = |name: String, text: &str| -> Result<()> {
            zip.start_file(name, SimpleFileOptions::default())?;
            Ok(zip.write_all(text.as_bytes())?)
        };
        add("diagnostics.json".into(), &serde_json::to_string_pretty(report)?)?;
        let log = self.journal.path();
        for file in [log.with_extension("old.log"), log] {
            if let (Ok(text), Some(name)) =
                (File::open(&file).and_then(|file| end(file, MOST_IN_BUNDLE)), file.file_name())
            {
                add(format!("panel/{}", name.to_string_lossy()), &text)?;
            }
        }
        for record in servers {
            let folder = format!("servers/{}", record.config.id);
            let mut config = self.servers.show(record);
            // It may have passwords in it.
            if let Some(own) = &mut config.docker_overrides {
                own.environment.values_mut().for_each(|value| *value = crate::modules::HIDDEN.into());
            }
            config.favicon.clear();
            let settings: HashMap<String, String> = settings::categories(&record.settings, "", false)
                .into_iter()
                .flat_map(|category| category.properties)
                .map(|property| (property.key, property.value))
                .filter(|(_, value)| !value.is_empty())
                .collect();
            let about = json!({ "server": config, "settings": settings });
            add(format!("{folder}/server.json"), &serde_json::to_string_pretty(&about)?)?;
            let Ok(files) = self.servers.files(&record.config.id) else { continue };
            // Their names begin with the date.
            let newest = files.list("crash-reports").unwrap_or_default().into_iter().max();
            let crash = newest.map(|name| format!("crash-reports/{name}"));
            for file in ["logs/latest.log".to_owned()].into_iter().chain(crash) {
                if let Ok(text) = files.reader(&file).and_then(|file| end(file.into_std(), MOST_IN_BUNDLE)) {
                    add(format!("{folder}/{file}"), &text)?;
                }
            }
        }
        zip.finish()?;
        Ok(())
    }

    /// Look at a bundle. Only who asked for it can.
    pub fn bundle<T>(&self, owner: &str, id: &str, look: impl FnOnce(&Bundle) -> T) -> Option<T> {
        self.bundles.lock().get(id).filter(|bundle| bundle.owner == owner).map(look)
    }

    /// Take a bundle to download it. After that it is deleted.
    pub fn take(&self, owner: &str, id: &str) -> Option<PathBuf> {
        let mut bundles = self.bundles.lock();
        bundles.get(id).filter(|bundle| bundle.owner == owner && bundle.state == State::Ready)?;
        bundles.remove(id).map(|bundle| bundle.path)
    }
}

fn tempfile_in(folder: &Path) -> io::Result<()> {
    let path = folder.join(format!(".check-{}", crypto::new_id()));
    File::create_new(&path)?;
    std::fs::remove_file(path)
}

/// Whether the system lets this user limit memory and processor.
fn limits() -> Found {
    let user = rustix::process::getuid().as_raw();
    let path = format!("/sys/fs/cgroup/user.slice/user-{user}.slice/user@{user}.service/cgroup.controllers");
    let Ok(given) = std::fs::read_to_string(path) else {
        return Found::new(Severity::Skip, "It could not be found out");
    };
    let missing: Vec<&str> =
        ["cpu", "memory"].into_iter().filter(|name| !given.split_whitespace().any(|own| own == *name)).collect();
    if missing.is_empty() {
        return Found::pass("The limits of memory and processor work");
    }
    Found::new(Severity::Warn, format!("The system does not let limit: {}", missing.join(", "))).fix(
        "As root, write Delegate=cpu cpuset io memory pids under [Service] in \
         /etc/systemd/system/user@.service.d/delegate.conf, and restart the machine.",
    )
}

/// Without lingering, systemd ends everything of a user when they sign out.
fn lingers() -> Found {
    let user = rustix::process::getuid().as_raw();
    let all = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
    let name = all.lines().find_map(|line| {
        let mut parts = line.split(':');
        let name = parts.next()?;
        (parts.nth(1)?.parse() == Ok(user)).then(|| name.to_owned())
    });
    let Some(name) = name.filter(|_| Path::new("/var/lib/systemd").exists()) else {
        return Found::new(Severity::Skip, "It could not be found out");
    };
    if Path::new("/var/lib/systemd/linger").join(&name).exists() {
        return Found::pass("The servers stay on when nobody is signed in to the machine");
    }
    Found::new(Severity::Warn, "The servers stop when the user signs out of the machine")
        .fix(format!("As root, run: loginctl enable-linger {name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_numbers() {
        assert!(newer("v0.10.0", "0.9.9") && newer("1.0.1", "1.0.0"));
        assert!(!newer("0.1.0", "0.1.0") && !newer("", "0.1.0") && !newer("0.0.4", "0.1.0"));
    }

    #[test]
    fn a_full_log_gives_way_to_another() {
        let folder = tempfile::tempdir().unwrap();
        let journal = Journal::open(folder.path()).unwrap();
        let mut writer = &journal;
        writer.write_all(b"one\ntwo\nthree\n").unwrap();
        assert_eq!(journal.read(2).unwrap(), ("two\nthree".to_owned(), 14));
        writer.write_all(&vec![b'x'; MOST_LOG as usize]).unwrap();
        writer.write_all(b"new\n").unwrap();
        assert_eq!(journal.read(0).unwrap(), ("new".to_owned(), 4));
        assert!(folder.path().join("panel.old.log").exists());
    }
}
