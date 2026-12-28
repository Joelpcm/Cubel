//! The only module that talks to the container engine: Podman without root.
//!
//! Callers say what to run; how isolated it is gets decided here.

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use bollard::{
    API_DEFAULT_VERSION, Docker,
    container::LogOutput,
    errors::Error as DockerError,
    exec::{StartExecOptions, StartExecResults},
    models::{ContainerCreateBody, ExecConfig, HostConfig, HostConfigLogConfig, PortBinding},
    query_parameters::{
        CreateContainerOptionsBuilder, CreateImageOptionsBuilder, InspectImageOptions, LogsOptionsBuilder,
        RemoveContainerOptionsBuilder, StatsOptionsBuilder, StopContainerOptionsBuilder,
    },
};
use futures_util::{Stream, StreamExt, stream::BoxStream};
use parking_lot::Mutex;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// Where a container sees its folder.
pub const HOME: &str = "/data";

/// The console is a pipe that the server itself keeps open. The input of a
/// container would close when the panel restarts, and take the server with it.
const LAUNCH: &str = "mkfifo -m 600 /tmp/console && exec \"$@\" <>/tmp/console";
const TYPE: &str = "printf '%s\\n' \"$1\" >/tmp/console";

const LABEL: &str = "cubel.config";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Port {
    /// 0 lets the engine choose a free one.
    pub host: u16,
    pub container: u16,
    pub udp: bool,
    /// Only this machine can connect to it.
    pub local: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mount {
    pub source: PathBuf,
    pub target: String,
    pub read_only: bool,
}

/// A container.
#[derive(Clone, Debug, Default)]
pub struct Spec {
    pub name: String,
    pub image: String,
    pub command: Vec<String>,
    pub environment: Vec<String>,
    /// Its folder in the machine. Without one it only has its mounts.
    pub home: PathBuf,
    pub mounts: Vec<Mount>,
    pub ports: Vec<Port>,
    /// Ports that only this machine can reach, and that it finds in its own.
    pub sees: Vec<Port>,
    /// The program of its image instead of one of ours.
    pub foreign: bool,
    pub memory_mb: u32,
    /// 0 is without a limit.
    pub cpus: f64,
    /// Identifies the settings it was started with.
    pub fingerprint: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub running: bool,
    pub paused: bool,
    pub exit_code: i64,
    pub out_of_memory: bool,
    pub fingerprint: String,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Usage {
    /// 100 is one whole core.
    pub cpu_percent: f64,
    pub memory: u64,
    /// How often it was stopped for reaching its limit of processor.
    pub throttled_percent: f64,
}

/// What a container had used at some moment.
struct Sample {
    used: u64,
    periods: u64,
    throttled: u64,
    at: Instant,
}

/// A line that a container wrote, and when in milliseconds.
pub type Line = (i64, String);
pub type Lines = BoxStream<'static, Line>;

#[async_trait]
pub trait Engine: Send + Sync {
    async fn version(&self) -> Result<String>;
    /// Download an image unless it is already there.
    async fn pull(&self, image: &str, progress: &(dyn Fn(String) + Send + Sync)) -> Result<()>;
    /// Start a container in place of the one with the same name.
    async fn run(&self, spec: &Spec) -> Result<()>;
    async fn state(&self, name: &str) -> Result<Option<State>>;
    /// Write a line in the console.
    async fn input(&self, name: &str, line: &str) -> Result<()>;
    /// Run something else inside. Returns its code and what it said.
    async fn exec(&self, name: &str, command: &[&str]) -> Result<(i64, String)>;
    /// Ask it to end, and kill it if it did not after `grace`.
    async fn stop(&self, name: &str, grace: Duration) -> Result<()>;
    /// Freeze it: it stays in memory without using any processor.
    async fn pause(&self, name: &str) -> Result<()>;
    async fn resume(&self, name: &str) -> Result<()>;
    async fn remove(&self, name: &str) -> Result<()>;
    /// The last lines and those to come, until it ends.
    fn lines(&self, name: &str, tail: u32) -> Lines;
    async fn usage(&self, name: &str) -> Result<Usage>;
    /// The port of the machine that leads to one of a container.
    async fn port(&self, name: &str, container: u16) -> Result<Option<u16>>;
}

pub struct Podman {
    api: Docker,
    samples: Mutex<HashMap<String, Sample>>,
}

/// Turn "there is none" and "it already was" into `None`.
fn existing<T>(result: Result<T, DockerError>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(DockerError::DockerResponseServerError { status_code: 404 | 304, .. }) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

impl Podman {
    /// Connect to Podman and check that it cannot act as root on the machine.
    pub async fn connect(socket: &Path) -> Result<Self> {
        let address = format!("unix://{}", socket.display());
        let api = Docker::connect_with_unix(&address, 120, API_DEFAULT_VERSION)?;
        let info = api
            .info()
            .await
            .with_context(|| format!("Podman does not answer at {}: is podman.socket running?", socket.display()))?;
        check(&info.security_options.unwrap_or_default())?;
        Ok(Self { api, samples: Mutex::default() })
    }
}

fn check(security: &[String]) -> Result<()> {
    if !security.iter().any(|option| option.split(',').any(|part| part == "name=rootless")) {
        bail!("the container engine runs as root: Cubel only works with rootless Podman");
    }
    Ok(())
}

/// Where the Podman of this user listens.
pub fn default_socket() -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map_or_else(|| PathBuf::from(format!("/run/user/{}", rustix::process::getuid().as_raw())), PathBuf::from);
    runtime.join("podman/podman.sock")
}

fn body(spec: &Spec) -> ContainerCreateBody {
    let bind = |source: &Path, target: &str, read_only: bool| {
        format!("{}:{target}:{}", source.display(), if read_only { "ro" } else { "rw" })
    };
    let own = (!spec.home.as_os_str().is_empty()).then(|| bind(&spec.home, HOME, false));
    let mut binds: Vec<String> = own.into_iter().collect();
    binds.extend(spec.mounts.iter().map(|mount| bind(&mount.source, &mount.target, mount.read_only)));
    let key = |port: &Port| format!("{}/{}", port.container, if port.udp { "udp" } else { "tcp" });
    let mut bindings: HashMap<String, Option<Vec<PortBinding>>> = HashMap::new();
    for port in &spec.ports {
        let binding =
            PortBinding { host_ip: port.local.then(|| "127.0.0.1".into()), host_port: Some(port.host.to_string()) };
        bindings.entry(key(port)).or_default().get_or_insert_default().push(binding);
    }
    let mut network = "pasta".to_owned();
    for (at, port) in spec.sees.iter().enumerate() {
        let kind = if port.udp { "-U" } else { "-T" };
        network += &format!("{}{kind},{}:{}", if at == 0 { ':' } else { ',' }, port.container, port.host);
    }
    let memory = i64::from(spec.memory_mb) << 20;
    // Programs that were not made for Cubel may write anywhere in their own
    // container, and change to another user in it.
    let ours = !spec.foreign;
    ContainerCreateBody {
        image: Some(spec.image.clone()),
        entrypoint: ours.then(|| ["sh", "-c", LAUNCH, "sh"].map(str::to_owned).into()),
        cmd: (ours || !spec.command.is_empty()).then(|| spec.command.clone()),
        env: Some(spec.environment.clone()),
        working_dir: ours.then(|| HOME.into()),
        labels: Some(HashMap::from([(LABEL.into(), spec.fingerprint.clone())])),
        exposed_ports: Some(bindings.keys().cloned().collect()),
        host_config: Some(HostConfig {
            binds: Some(binds),
            port_bindings: Some(bindings),
            // Each container on its own, and seeing the real address of who
            // connects, which a shared network would hide.
            network_mode: Some(network),
            cap_drop: ours.then(|| vec!["ALL".into()]),
            security_opt: Some(vec!["no-new-privileges".into(), "label=disable".into()]),
            readonly_rootfs: Some(ours),
            // Java loads libraries that it unpacks there.
            tmpfs: Some(HashMap::from([("/tmp".into(), "rw,exec,nosuid,nodev,size=512m".into())])),
            pids_limit: Some(4096),
            memory: Some(memory),
            // A server that swaps cannot be played: better to fail clearly.
            memory_swap: Some(memory),
            nano_cpus: Some((spec.cpus * 1e9) as i64),
            init: Some(true),
            log_config: Some(HostConfigLogConfig {
                typ: Some("k8s-file".into()),
                config: Some(HashMap::from([("max-size".into(), "20m".into())])),
            }),
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[async_trait]
impl Engine for Podman {
    async fn version(&self) -> Result<String> {
        Ok(self.api.version().await?.version.unwrap_or_default())
    }

    async fn pull(&self, image: &str, progress: &(dyn Fn(String) + Send + Sync)) -> Result<()> {
        if existing(self.api.inspect_image(image, None::<InspectImageOptions>).await)?.is_some() {
            return Ok(());
        }
        progress(format!("downloading {image}"));
        let options = CreateImageOptionsBuilder::default().from_image(image).build();
        let mut news = self.api.create_image(Some(options), None, None);
        while let Some(item) = news.next().await {
            item.with_context(|| format!("could not download {image}"))?;
        }
        match existing(self.api.inspect_image(image, None::<InspectImageOptions>).await)? {
            Some(_) => Ok(()),
            None => bail!("could not download {image}"),
        }
    }

    async fn run(&self, spec: &Spec) -> Result<()> {
        self.remove(&spec.name).await?;
        let options = CreateContainerOptionsBuilder::default().name(&spec.name).build();
        self.api.create_container(Some(options), body(spec)).await?;
        self.api.start_container(&spec.name, None).await?;
        Ok(())
    }

    async fn state(&self, name: &str) -> Result<Option<State>> {
        let Some(info) = existing(self.api.inspect_container(name, None).await)? else { return Ok(None) };
        let state = info.state.unwrap_or_default();
        let labels = info.config.and_then(|config| config.labels).unwrap_or_default();
        Ok(Some(State {
            running: state.running.unwrap_or_default() || state.paused.unwrap_or_default(),
            paused: state.paused.unwrap_or_default(),
            exit_code: state.exit_code.unwrap_or_default(),
            out_of_memory: state.oom_killed.unwrap_or_default(),
            fingerprint: labels.get(LABEL).cloned().unwrap_or_default(),
        }))
    }

    async fn input(&self, name: &str, line: &str) -> Result<()> {
        match self.exec(name, &["sh", "-c", TYPE, "sh", line]).await? {
            (0, _) => Ok(()),
            (_, said) => bail!("the console did not accept it: {}", said.trim()),
        }
    }

    async fn exec(&self, name: &str, command: &[&str]) -> Result<(i64, String)> {
        let config = ExecConfig {
            cmd: Some(command.iter().map(|part| part.to_string()).collect()),
            attach_stdout: Some(true),
            attach_stderr: Some(true),
            ..Default::default()
        };
        let exec = self.api.create_exec(name, config).await?;
        let mut said = String::new();
        if let StartExecResults::Attached { mut output, .. } =
            self.api.start_exec(&exec.id, None::<StartExecOptions>).await?
        {
            while let Some(chunk) = output.next().await {
                said.push_str(&chunk?.to_string());
            }
        }
        Ok((self.api.inspect_exec(&exec.id).await?.exit_code.unwrap_or(-1), said))
    }

    async fn stop(&self, name: &str, grace: Duration) -> Result<()> {
        let options = StopContainerOptionsBuilder::default().t(grace.as_secs() as i32).build();
        // The call lasts as long as the stop.
        let api = self.api.clone().with_timeout(grace + Duration::from_secs(60));
        existing(api.stop_container(name, Some(options)).await)?;
        Ok(())
    }

    async fn pause(&self, name: &str) -> Result<()> {
        Ok(self.api.pause_container(name).await?)
    }

    async fn resume(&self, name: &str) -> Result<()> {
        Ok(self.api.unpause_container(name).await?)
    }

    async fn remove(&self, name: &str) -> Result<()> {
        let options = RemoveContainerOptionsBuilder::default().force(true).build();
        existing(self.api.remove_container(name, Some(options)).await)?;
        self.samples.lock().remove(name);
        Ok(())
    }

    fn lines(&self, name: &str, tail: u32) -> Lines {
        let options = LogsOptionsBuilder::default()
            .stdout(true)
            .stderr(true)
            .follow(true)
            .timestamps(true)
            .tail(&tail.to_string())
            .build();
        let chunks = self.api.logs(name, Some(options)).filter_map(async |item| match item {
            Ok(LogOutput::StdOut { message } | LogOutput::StdErr { message } | LogOutput::Console { message }) => {
                Some(message.to_vec())
            }
            _ => None,
        });
        split_lines(chunks.boxed()).map(|raw| dated(&raw)).boxed()
    }

    async fn usage(&self, name: &str) -> Result<Usage> {
        let options = StatsOptionsBuilder::default().stream(false).one_shot(true).build();
        let stats = self.api.stats(name, Some(options)).next().await.context("no usage data")??;
        let memory = stats.memory_stats.unwrap_or_default();
        // The kernel takes back the copies of files when it needs the memory.
        let cache = memory.stats.as_ref().and_then(|stats| stats.get("inactive_file").copied()).unwrap_or_default();
        let cpu = stats.cpu_stats.unwrap_or_default();
        let limits = cpu.throttling_data.unwrap_or_default();
        let new = Sample {
            used: cpu.cpu_usage.and_then(|usage| usage.total_usage).unwrap_or_default(),
            periods: limits.periods.unwrap_or_default(),
            throttled: limits.throttled_periods.unwrap_or_default(),
            at: Instant::now(),
        };
        let mut samples = self.samples.lock();
        let (mut cpu_percent, mut throttled_percent) = (0.0, 0.0);
        if let Some(old) = samples.get(name).filter(|old| old.used <= new.used) {
            cpu_percent = (new.used - old.used) as f64 / old.at.elapsed().as_nanos().max(1) as f64 * 100.0;
            let periods = new.periods.saturating_sub(old.periods).max(1);
            throttled_percent = new.throttled.saturating_sub(old.throttled) as f64 / periods as f64 * 100.0;
        }
        samples.insert(name.to_owned(), new);
        let memory = memory.usage.unwrap_or_default().saturating_sub(cache);
        Ok(Usage { cpu_percent, memory, throttled_percent })
    }

    async fn port(&self, name: &str, container: u16) -> Result<Option<u16>> {
        let Some(info) = existing(self.api.inspect_container(name, None).await)? else { return Ok(None) };
        let ports = info.network_settings.and_then(|network| network.ports).unwrap_or_default();
        let bindings = ports.get(&format!("{container}/tcp")).cloned().flatten().unwrap_or_default();
        Ok(bindings.first().and_then(|binding| binding.host_port.as_ref()?.parse().ok()))
    }
}

/// Pieces of output may end in the middle of a line.
fn split_lines(chunks: BoxStream<'static, Vec<u8>>) -> impl Stream<Item = Vec<u8>> + Send {
    futures_util::stream::unfold(Some((chunks, Vec::new())), async |state| {
        let (mut chunks, mut rest): (BoxStream<'static, Vec<u8>>, Vec<u8>) = state?;
        match chunks.next().await {
            Some(chunk) => {
                rest.extend(chunk);
                let end = rest.iter().rposition(|byte| *byte == b'\n').map_or(0, |at| at + 1);
                let whole: Vec<u8> = rest.drain(..end).collect();
                let lines: Vec<_> = whole.split(|byte| *byte == b'\n').map(<[u8]>::to_vec).collect();
                Some((lines, Some((chunks, rest))))
            }
            None => Some((vec![rest], None)),
        }
    })
    .flat_map(futures_util::stream::iter)
    .filter(|line| std::future::ready(!line.is_empty()))
}

/// Podman writes the time before each line, and again if a program wrote only
/// the beginning of it before.
fn dated(raw: &[u8]) -> Line {
    let text = clean(raw);
    let (mut at, mut rest) = (None, text.as_str());
    loop {
        let (first, more) = rest.split_once(' ').unwrap_or((rest, ""));
        let time = first.contains('T').then(|| chrono::DateTime::parse_from_rfc3339(first).ok()).flatten();
        let Some(time) = time else { break };
        at.get_or_insert(time.timestamp_millis());
        rest = more;
    }
    (at.unwrap_or_else(|| chrono::Utc::now().timestamp_millis()), rest.to_owned())
}

/// Text without colours or other orders for a terminal.
fn clean(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' if chars.next_if_eq(&'[').is_some() => {
                while chars.next().is_some_and(|c| !c.is_ascii_alphabetic()) {}
            }
            '\t' => out.push_str("    "),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.truncate(out.trim_end().len());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_an_engine_with_root() {
        let options = |list: &[&str]| list.iter().map(|option| option.to_string()).collect::<Vec<_>>();
        assert!(check(&options(&["name=seccomp,profile=default", "name=rootless"])).is_ok());
        assert!(check(&options(&["name=seccomp,profile=default"])).is_err());
        assert!(check(&[]).is_err());
    }

    #[tokio::test]
    async fn puts_lines_together() {
        assert_eq!(dated(b"2026-12-28T10:00:00Z 2026-12-28T10:00:02Z a b"), (1_798_452_000_000, "a b".into()));
        assert_eq!(dated(b"2026-12-28T10:00:00Z").1, "");
        let chunks = ["2026-12-28T10:00:00.5Z \u{1b}[32mon", "e\r\n2026-12-28T10:00:01Z two\nthr", "ee"];
        let chunks = futures_util::stream::iter(chunks.map(|chunk| chunk.as_bytes().to_vec())).boxed();
        let lines: Vec<Line> = split_lines(chunks).map(|raw| dated(&raw)).collect().await;
        assert_eq!(lines[0], (1_798_452_000_500, "one".into()));
        assert_eq!((lines[1].1.as_str(), lines[2].1.as_str(), lines.len()), ("two", "three", 3));
    }

    #[test]
    fn containers_cannot_reach_the_machine() {
        let host = body(&Spec { memory_mb: 1024, ..Default::default() }).host_config.unwrap();
        assert_eq!(host.cap_drop, Some(vec!["ALL".into()]));
        assert!(host.security_opt.unwrap().contains(&"no-new-privileges".into()));
        assert_eq!((host.readonly_rootfs, host.privileged), (Some(true), None));
        assert_eq!((host.memory, host.memory_swap), (Some(1 << 30), Some(1 << 30)));
        assert_eq!((host.network_mode, host.binds), (Some("pasta".into()), Some(vec![])));
        let port = |container, host, udp| Port { host, container, udp, local: true };
        let sees = vec![port(25565, 40000, false), port(24454, 24454, true)];
        let host = body(&Spec { sees, foreign: true, ..Default::default() }).host_config.unwrap();
        assert_eq!(host.network_mode.unwrap(), "pasta:-T,25565:40000,-U,24454:24454");
        assert!(host.privileged.is_none() && host.security_opt.unwrap().contains(&"no-new-privileges".into()));
    }
}
