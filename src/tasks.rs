//! What the panel does by itself: at some time, or when something happens.

use crate::{
    accounts::{Accounts, time},
    backups::Order,
    connect::{Code, Error, Result},
    crypto,
    db::now,
    engine::{Engine, HOME, Spec},
    events::{self, Event},
    install::java_image,
    net::Outside,
    proto::{
        BackupReason, BackupScope, ExecutionStatus as Outcome, ScheduleType, ScheduledTask, Server, ServerActionKind,
        ServerStatus as Status, TaskExecution, TaskStatus, TaskTrigger, TaskType, TriggeredEventType as Kind,
        WebhookTaskConfig,
    },
    rooted::Rooted,
    servers::{DOWN, Record, Servers},
    settings::text,
};
use anyhow::{Context, bail, ensure};
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use futures_util::StreamExt;
use hmac::{Hmac, KeyInit, Mac};
use parking_lot::Mutex;
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
    time::Duration,
};
use tokio::{sync::Notify, sync::broadcast::error::RecvError, task::AbortHandle};

/// How late something may begin when the panel was off at its time.
const LATE: i64 = 600;
const KEPT: i64 = 100;
const MOST_OUTPUT: usize = 32 << 10;
const SHORTEST: i32 = 10;

pub struct Tasks {
    accounts: Arc<Accounts>,
    servers: Arc<Servers>,
    outside: Outside,
    /// By execution: its task and how to stop it.
    running: Mutex<HashMap<String, (String, AbortHandle)>>,
    changed: Notify,
}

fn wrong(what: impl Into<String>) -> Error {
    Error::new(Code::InvalidArgument, what)
}

fn missing() -> Error {
    Error::new(Code::NotFound, "there is no such task")
}

fn read<T: serde::de::DeserializeOwned>(data: String) -> Result<T> {
    serde_json::from_str(&data).map_err(Error::internal)
}

fn write(data: &impl serde::Serialize) -> Result<String> {
    serde_json::to_string(data).map_err(Error::internal)
}

fn many<T: serde::de::DeserializeOwned>(tx: &Transaction, sql: &str, with: impl rusqlite::Params) -> Result<Vec<T>> {
    let all: Vec<String> = tx.prepare(sql)?.query_map(with, |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
    all.into_iter().map(read).collect()
}

pub fn list(tx: &Transaction, server: &str) -> Result<Vec<ScheduledTask>> {
    many(tx, "SELECT data FROM tasks WHERE server_id = ?1 ORDER BY rowid", [server])
}

pub fn find(tx: &Transaction, id: &str) -> Result<ScheduledTask> {
    let data = tx.query_row("SELECT data FROM tasks WHERE id = ?1", [id], |row| row.get(0)).optional()?;
    read(data.ok_or_else(missing)?)
}

pub(crate) fn save(tx: &Transaction, task: &ScheduledTask) -> Result<()> {
    tx.execute(
        "INSERT INTO tasks VALUES (?1, ?2, ?3) ON CONFLICT (id) DO UPDATE SET data = excluded.data",
        params![task.id, task.server_id, write(task)?],
    )?;
    Ok(())
}

pub fn execution(tx: &Transaction, id: &str) -> Result<TaskExecution> {
    let data = tx.query_row("SELECT data FROM executions WHERE id = ?1", [id], |row| row.get(0)).optional()?;
    read(data.ok_or_else(|| Error::new(Code::NotFound, "there is no such execution"))?)
}

/// The last executions of a task or of a server.
pub fn executions(tx: &Transaction, task: Option<&str>, server: &str, limit: i32) -> Result<Vec<TaskExecution>> {
    let limit = if limit > 0 { i64::from(limit) } else { KEPT };
    match task {
        Some(task) => many(
            tx,
            "SELECT data FROM executions WHERE task_id = ?1 ORDER BY started_at DESC, rowid DESC LIMIT ?2",
            params![task, limit],
        ),
        None => many(
            tx,
            "SELECT data FROM executions WHERE server_id = ?1 ORDER BY started_at DESC, rowid DESC LIMIT ?2",
            params![server, limit],
        ),
    }
}

fn save_execution(tx: &Transaction, own: &TaskExecution) -> Result<()> {
    let started = own.started_at.map_or(0, |at| at.seconds);
    tx.execute(
        "INSERT INTO executions VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (id) DO UPDATE SET data = excluded.data",
        params![own.id, own.task_id, own.server_id, started, write(own)?],
    )?;
    tx.execute(
        "DELETE FROM executions WHERE task_id = ?1 AND rowid NOT IN
         (SELECT rowid FROM executions WHERE task_id = ?1 ORDER BY started_at DESC, rowid DESC LIMIT ?2)",
        params![own.task_id, KEPT],
    )?;
    Ok(())
}

fn zone(name: &str) -> Result<Tz> {
    if name.is_empty() { Ok(Tz::UTC) } else { name.parse().map_err(|_| wrong("there is no such time zone")) }
}

/// When a task runs next, after a moment.
fn next(task: &ScheduledTask, after: i64) -> Result<Option<i64>> {
    if task.status() != TaskStatus::Enabled {
        return Ok(None);
    }
    Ok(match task.schedule() {
        ScheduleType::Cron => {
            let cron: croner::Cron =
                task.cron_expr.parse().map_err(|error| wrong(format!("that schedule is not valid: {error}")))?;
            let after =
                DateTime::<Utc>::from_timestamp(after, 0).unwrap_or_default().with_timezone(&zone(&task.timezone)?);
            let next = cron.find_next_occurrence(&after, false);
            Some(next.map_err(|_| wrong("that schedule never happens"))?.timestamp())
        }
        ScheduleType::Interval => {
            let every = i64::from(task.interval_secs.max(SHORTEST));
            let last = task.last_run.or(task.created_at).map_or(after, |at| at.seconds);
            Some(if last + every > after { last + every } else { after + every - (after - last) % every })
        }
        ScheduleType::Once => task.run_at.map(|at| at.seconds).filter(|at| *at > after),
        ScheduleType::Event | ScheduleType::Unspecified => None,
    })
}

/// Check what somebody wrote, and work out when it runs.
pub(crate) fn check(task: &mut ScheduledTask) -> Result<()> {
    task.name = task.name.trim().to_owned();
    if !(1..=100).contains(&task.name.chars().count()) {
        return Err(wrong("the task needs a name of up to 100 characters"));
    }
    match task.schedule() {
        ScheduleType::Unspecified => return Err(wrong("choose when it runs")),
        ScheduleType::Interval if task.interval_secs < SHORTEST => {
            return Err(wrong(format!("it cannot run more often than every {SHORTEST} seconds")));
        }
        ScheduleType::Event if task.event_triggers.is_empty() => return Err(wrong("choose at least one event")),
        ScheduleType::Once if task.run_at.is_none() => return Err(wrong("choose the date")),
        _ => {}
    }
    zone(&task.timezone)?;
    match task.task_type() {
        TaskType::Unspecified => return Err(wrong("choose what it does")),
        TaskType::Command => {
            let command = task.command_config.as_ref().map_or("", |own| own.command.trim());
            if command.is_empty() {
                return Err(wrong("write the command"));
            }
        }
        TaskType::Script => {
            let script = task.script_config.as_ref().map_or("", |own| own.script_path.trim());
            if script.is_empty() {
                return Err(wrong("choose the script"));
            }
        }
        TaskType::Webhook => {
            let own = task.webhook_config.clone().unwrap_or_default();
            let url = reqwest::Url::parse(&own.url).ok().filter(|url| matches!(url.scheme(), "http" | "https"));
            url.ok_or_else(|| wrong("write an address that begins with https://"))?;
            body(&own, &sample()).map_err(|error| wrong(format!("the content is not valid: {error:#}")))?;
        }
        _ => {}
    }
    if !(0..=86400).contains(&task.timeout)
        || !(0..=20).contains(&task.retry_count)
        || !(0..=86400).contains(&task.retry_delay)
    {
        return Err(wrong("the time limit or the retries are too many"));
    }
    task.next_run = next(task, now())?.map(time);
    Ok(())
}

/// What a webhook tells.
struct Payload {
    event: Kind,
    server: Server,
    data: BTreeMap<String, String>,
}

fn sample() -> Payload {
    let server = Server { id: "test".into(), name: "Test".into(), mc_version: "1.21".into(), ..Default::default() };
    Payload { event: Kind::Unspecified, server, data: BTreeMap::from([("detail".into(), "\"text\"".into())]) }
}

impl Payload {
    /// The same names as always, so that nobody has to write theirs again.
    fn names(&self) -> BTreeMap<String, Value> {
        let own = &self.server;
        let (title, color) = match self.event {
            Kind::Unspecified => ("Webhook Test".to_owned(), 0x5865F2),
            Kind::ServerStart | Kind::ServerHealthy => (title(self.event), 0x57F287),
            Kind::ServerStop | Kind::ServerDelete | Kind::PlayerDeath => (title(self.event), 0xED4245),
            Kind::ServerRestart => (title(self.event), 0xFEE75C),
            other => (title(other), 0x5865F2),
        };
        let mut all = BTreeMap::from([
            ("event".to_owned(), json!(events::name(self.event))),
            ("timestamp".to_owned(), json!(Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true))),
            ("title".to_owned(), json!(title)),
            ("color".to_owned(), json!(color)),
            ("player".to_owned(), json!("")),
            ("detail".to_owned(), json!("")),
            ("server_id".to_owned(), json!(own.id)),
            ("server_name".to_owned(), json!(own.name)),
            ("server_status".to_owned(), json!(status(own))),
            ("server_mc_version".to_owned(), json!(own.mc_version)),
            ("server_mod_loader".to_owned(), json!(crate::catalog::loader_name(own.mod_loader()))),
            ("server_players".to_owned(), json!(own.players_online)),
            ("server_max_players".to_owned(), json!(own.max_players)),
            ("server_port".to_owned(), json!(own.port)),
        ]);
        all.extend(self.data.iter().map(|(name, value)| (name.clone(), json!(value))));
        all
    }
}

fn status(server: &Server) -> String {
    server.status().as_str_name().trim_start_matches("SERVER_STATUS_").to_lowercase()
}

fn title(kind: Kind) -> String {
    let words = events::name(kind);
    let words = words.split('_').map(|word| format!("{}{}", word[..1].to_uppercase(), &word[1..]));
    words.collect::<Vec<_>>().join(" ")
}

/// Put values where a text says `{{.name}}`.
fn fill(template: &str, value: impl Fn(&str) -> Option<String>) -> anyhow::Result<String> {
    let mut out = String::new();
    let mut rest = template;
    while let Some((before, after)) = rest.split_once("{{") {
        let (name, after) = after.split_once("}}").context("a {{ is not closed")?;
        let name = name.trim().trim_start_matches('.');
        out.push_str(before);
        out.push_str(&value(name).with_context(|| format!("there is nothing called {name}"))?);
        rest = after;
    }
    Ok(out + rest)
}

fn body(own: &WebhookTaskConfig, payload: &Payload) -> anyhow::Result<String> {
    let names = payload.names();
    if own.payload_template.trim().is_empty() {
        let server = &payload.server;
        let body = json!({
            "event": names["event"], "timestamp": names["timestamp"], "data": payload.data,
            "server": { "id": server.id, "name": server.name, "status": status(server),
                "mc_version": server.mc_version, "mod_loader": names["server_mod_loader"],
                "players_online": server.players_online, "max_players": server.max_players, "port": server.port },
        });
        return Ok(body.to_string());
    }
    let filled = fill(&own.payload_template, |name| match names.get(name)? {
        // Inside of quotes already: what a player writes cannot end them.
        Value::String(text) => Some(json!(text).to_string().trim_matches('"').to_owned()),
        other => Some(other.to_string()),
    })?;
    serde_json::from_str::<Value>(&filled).context("it is not JSON")?;
    Ok(filled)
}

/// How an execution ended.
struct Ended {
    outcome: Outcome,
    output: String,
    error: String,
}

impl Tasks {
    pub fn new(accounts: Arc<Accounts>, servers: Arc<Servers>) -> anyhow::Result<Arc<Self>> {
        let outside = Outside::new(Duration::from_secs(60))?;
        let tasks = Self { accounts, servers, outside, running: Mutex::default(), changed: Notify::new() };
        // Those that were running when the panel ended.
        tasks.accounts.db.with(|tx| {
            let running = [Outcome::Pending, Outcome::Running].map(|outcome| outcome.as_str_name());
            let all: Vec<TaskExecution> =
                many(tx, "SELECT data FROM executions WHERE json_extract(data, '$.status') IN (?1, ?2)", running)?;
            for mut own in all {
                own.set_status(Outcome::Failed);
                own.error = "the panel stopped meanwhile".into();
                own.ended_at = Some(time(now()));
                save_execution(tx, &own)?;
            }
            Ok::<_, Error>(())
        })?;
        Ok(Arc::new(tasks))
    }

    /// Follow the clock and the events, until the panel ends.
    pub fn begin(self: &Arc<Self>) {
        tokio::spawn(self.clone().clock());
        tokio::spawn(self.clone().listen());
    }

    async fn clock(self: Arc<Self>) {
        loop {
            let first = match self.due() {
                Ok(first) => first,
                Err(error) => {
                    tracing::warn!("tasks: {error}");
                    None
                }
            };
            // The clock of the machine may change: never sleep for long.
            let wait = first.map_or(60, |at| (at - now()).clamp(1, 60));
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(wait as u64)) => {}
                () = self.changed.notified() => {}
            }
        }
    }

    /// Run those whose time came. Returns when the next one is.
    fn due(self: &Arc<Self>) -> Result<Option<i64>> {
        let at = now();
        let (due, first) = self.accounts.db.with(|tx| {
            let all: Vec<ScheduledTask> = many(tx, "SELECT data FROM tasks", [])?;
            let (mut due, mut first) = (Vec::new(), None::<i64>);
            for mut task in all {
                let Some(wanted) = task.next_run.map(|next| next.seconds) else { continue };
                if wanted > at {
                    first = Some(first.map_or(wanted, |first| first.min(wanted)));
                    continue;
                }
                if at - wanted <= LATE {
                    task.last_run = Some(time(at));
                    due.push(task.clone());
                }
                if task.schedule() == ScheduleType::Once {
                    task.set_status(TaskStatus::Disabled);
                }
                task.next_run = next(&task, at)?.map(time);
                if let Some(next) = task.next_run {
                    first = Some(first.map_or(next.seconds, |first| first.min(next.seconds)));
                }
                save(tx, &task)?;
            }
            Ok::<_, Error>((due, first))
        })?;
        for task in due {
            if let Err(error) = self.run(task, TaskTrigger::Scheduled, None) {
                tracing::warn!("a task did not run: {error}");
            }
        }
        Ok(first)
    }

    async fn listen(self: Arc<Self>) {
        let mut events = self.servers.events();
        loop {
            match events.recv().await {
                Ok(event) => {
                    if let Err(error) = self.react(&event).await {
                        tracing::debug!("event in {}: {error}", event.server);
                    }
                }
                Err(RecvError::Lagged(lost)) => tracing::warn!("{lost} events were lost: there were too many"),
                Err(RecvError::Closed) => return,
            }
        }
    }

    async fn react(self: &Arc<Self>, event: &Event) -> Result<()> {
        let record = self.servers.find(&event.server)?;
        for task in self.accounts.db.with(|tx| list(tx, &event.server))? {
            let wanted = task.schedule() == ScheduleType::Event && task.status() == TaskStatus::Enabled;
            if wanted && task.event_triggers.contains(&(event.kind as i32)) {
                self.run(task, TaskTrigger::Event, Some(event.clone()))?;
            }
        }
        // What the settings of the server say.
        let mut commands = Vec::new();
        let only = |wanted: &str| event.data.get("players").is_some_and(|players| players == wanted);
        let mut add = |key: &str| commands.extend(text(&record.settings, key).lines().map(str::to_owned));
        match event.kind {
            Kind::ServerHealthy => add("rconCmdsStartup"),
            Kind::PlayerJoin => {
                if only("1") {
                    add("rconCmdsFirstConnect");
                }
                add("rconCmdsOnConnect");
            }
            Kind::PlayerLeave => {
                add("rconCmdsOnDisconnect");
                if only("0") {
                    add("rconCmdsLastDisconnect");
                }
            }
            _ => {}
        }
        if event.kind == Kind::ServerHealthy {
            commands.extend(self.players_commands(&record));
        }
        for command in commands.iter().filter(|command| !command.trim().is_empty()) {
            match fill(command, |name| event.data.get(name).cloned()) {
                Ok(command) => self.servers.command(&event.server, &command).await?,
                Err(error) => tracing::warn!("a command of the settings: {error:#}"),
            }
        }
        Ok(())
    }

    /// The commands that make the operators and the white list those of the
    /// settings. The game itself finds out the identifier of each player.
    fn players_commands(&self, record: &Record) -> Vec<String> {
        let known = |file: &str| -> Vec<String> {
            let raw = self.servers.files(&record.config.id).ok().and_then(|files| files.read(file, 4 << 20).ok());
            let all: Value = raw.and_then(|raw| serde_json::from_slice(&raw).ok()).unwrap_or_default();
            let names = all.as_array().into_iter().flatten().filter_map(|own| own["name"].as_str());
            names.map(str::to_lowercase).collect()
        };
        let wanted = |key: &str| -> Vec<String> {
            let names = text(&record.settings, key).split([',', '\n', ' ']).map(|name| name.trim().to_owned());
            names.filter(|name| !name.is_empty()).collect()
        };
        let mut commands = Vec::new();
        for (key, file, add) in [("ops", "ops.json", "op"), ("whitelist", "whitelist.json", "whitelist add")] {
            let (wanted, known) = (wanted(key), known(file));
            let new = wanted.iter().filter(|name| !known.contains(&name.to_lowercase()));
            commands.extend(new.map(|name| format!("{add} {name}")));
            if key == "whitelist" && !wanted.is_empty() && text(&record.settings, "overrideWhitelist") == "true" {
                let old = known.iter().filter(|name| !wanted.iter().any(|own| own.to_lowercase() == **name));
                commands.extend(old.map(|name| format!("whitelist remove {name}")));
            }
        }
        commands
    }

    /// Keep a new task, or a change in one.
    pub fn keep(&self, mut task: ScheduledTask) -> Result<ScheduledTask> {
        check(&mut task)?;
        task.updated_at = Some(time(now()));
        let task = self.accounts.db.with(|tx| {
            if task.id.is_empty() {
                task.id = crypto::new_id();
                task.created_at = task.updated_at;
                if list(tx, &task.server_id)?.len() >= 200 {
                    return Err(Error::new(Code::ResourceExhausted, "the server has too many tasks"));
                }
            } else {
                // It may have run meanwhile.
                task.last_run = find(tx, &task.id)?.last_run;
            }
            save(tx, &task)?;
            Ok(task)
        })?;
        self.changed.notify_one();
        Ok(task)
    }

    pub fn delete(&self, id: &str) -> Result<ScheduledTask> {
        let task = self.accounts.db.with(|tx| {
            let task = find(tx, id)?;
            tx.execute("DELETE FROM tasks WHERE id = ?1", [id])?;
            Ok::<_, Error>(task)
        })?;
        for (own, handle) in self.running.lock().values() {
            if own == id {
                handle.abort();
            }
        }
        Ok(task)
    }

    pub fn running(&self) -> usize {
        self.running.lock().len()
    }

    /// Begin to run a task.
    pub fn run(
        self: &Arc<Self>,
        task: ScheduledTask,
        trigger: TaskTrigger,
        event: Option<Event>,
    ) -> Result<TaskExecution> {
        let mut own = TaskExecution {
            id: crypto::new_id(),
            task_id: task.id.clone(),
            server_id: task.server_id.clone(),
            status: Outcome::Running as i32,
            started_at: Some(time(now())),
            trigger: trigger as i32,
            ..Default::default()
        };
        let mut running = self.running.lock();
        // Many players may come at once, but two backups at once make no sense.
        let busy = trigger != TaskTrigger::Event && running.values().any(|(other, _)| *other == task.id);
        if busy {
            own.set_status(Outcome::Skipped);
            own.error = "the last time has not ended yet".into();
            own.ended_at = own.started_at;
        }
        self.accounts.db.with(|tx| save_execution(tx, &own))?;
        if !busy {
            let (tasks, own) = (self.clone(), own.clone());
            let ids = (own.id.clone(), own.task_id.clone());
            let handle = tokio::spawn(async move {
                let began = std::time::Instant::now();
                // Whatever happens, even being cancelled, it stops being among those that run.
                let _gone = Gone(&tasks, &own.id);
                let (ended, retries) = tasks.attempt(&task, event.as_ref()).await;
                tasks.end(&own, ended, retries, began.elapsed());
            });
            running.insert(ids.0, (ids.1, handle.abort_handle()));
        }
        Ok(own)
    }

    fn end(&self, own: &TaskExecution, ended: Ended, retries: i32, took: Duration) {
        let mut own = own.clone();
        own.set_status(ended.outcome);
        own.output = ended.output;
        own.error = ended.error;
        own.retry_num = retries;
        own.ended_at = Some(time(now()));
        own.duration = took.as_millis() as i64;
        // The task may have been deleted meanwhile.
        if let Err(error) = self.accounts.db.with(|tx| find(tx, &own.task_id).and_then(|_| save_execution(tx, &own))) {
            tracing::debug!("execution {}: {error}", own.id);
        }
    }

    pub fn cancel(&self, id: &str) -> Result<TaskExecution> {
        let mut own = self.accounts.db.with(|tx| execution(tx, id))?;
        let handle = self.running.lock().get(id).map(|(_, handle)| handle.clone());
        let handle = handle.ok_or_else(|| Error::new(Code::FailedPrecondition, "it already ended"))?;
        handle.abort();
        own.set_status(Outcome::Cancelled);
        own.ended_at = Some(time(now()));
        own.duration = own.started_at.map_or(0, |at| (now() - at.seconds) * 1000);
        self.accounts.db.with(|tx| save_execution(tx, &own))?;
        Ok(own)
    }

    async fn attempt(&self, task: &ScheduledTask, event: Option<&Event>) -> (Ended, i32) {
        let ended = |outcome, output: String, error: String| Ended { outcome, output, error };
        let online = matches!(self.servers.status(&task.server_id), Status::Running | Status::Unhealthy);
        if task.require_online && !online {
            return (ended(Outcome::Skipped, String::new(), "the server is not running".into()), 0);
        }
        let limit = match (task.timeout, task.task_type()) {
            (0, TaskType::Backup) => 6 * 3600,
            (0, _) => 900,
            (own, _) => own as u64,
        };
        let mut tries = 0;
        loop {
            let done = tokio::time::timeout(Duration::from_secs(limit), self.perform(task, event)).await;
            let failed = match done {
                Ok(Ok(output)) => return (ended(Outcome::Completed, output, String::new()), tries),
                Ok(Err(error)) => ended(Outcome::Failed, String::new(), format!("{error:#}")),
                Err(_) => ended(Outcome::Timeout, String::new(), format!("it did not end in {limit} seconds")),
            };
            if tries >= task.retry_count {
                return (failed, tries);
            }
            tries += 1;
            tokio::time::sleep(Duration::from_secs(task.retry_delay.max(1) as u64)).await;
        }
    }

    async fn perform(&self, task: &ScheduledTask, event: Option<&Event>) -> anyhow::Result<String> {
        let id = task.server_id.as_str();
        let who = format!("task {}", task.name);
        match task.task_type() {
            TaskType::Command => {
                let own = task.command_config.as_ref().context("it has no command")?;
                let none = BTreeMap::new();
                let data = event.map_or(&none, |event| &event.data);
                let mut sent = Vec::new();
                for line in own.command.lines().filter(|line| !line.trim().is_empty()) {
                    let line = fill(line, |name| data.get(name).cloned())?;
                    self.servers.command(id, &line).await?;
                    sent.push(format!("> {line}"));
                }
                self.servers.act(id, &who, ServerActionKind::TaskCommand, sent.join("\n"));
                Ok(sent.join("\n"))
            }
            TaskType::Backup => {
                let own = task.backup_config.clone().unwrap_or_default();
                let order = Order {
                    scope: match (own.whole_server, own.paths.is_empty()) {
                        (true, _) => BackupScope::Full,
                        (_, false) => BackupScope::Paths,
                        _ => BackupScope::World,
                    },
                    paths: own.paths,
                    reason: BackupReason::Task,
                    task: task.id.clone(),
                };
                let backup = self.servers.back_up(id, order).await?;
                self.servers.act(id, &who, ServerActionKind::BackupCreate, &backup.name);
                self.servers.keep_newest(
                    id,
                    |other| other.task_id == task.id,
                    own.max_backups.max(0) as usize,
                    own.retention_days.max(0).into(),
                    own.min_backups.max(1) as usize,
                )?;
                Ok(format!("{} ({} MB)", backup.name, backup.size >> 20))
            }
            TaskType::Start | TaskType::Restart => {
                let start = task.task_type() == TaskType::Start;
                if start && !DOWN.contains(&self.servers.status(id)) {
                    return Ok("it was already running".into());
                }
                if start {
                    self.servers.start(id)?;
                } else {
                    self.servers.restart(id)?;
                    self.servers.reach(id, &[Status::Provisioning]).await;
                }
                let kind = if start { ServerActionKind::ServerStart } else { ServerActionKind::ServerStop };
                self.servers.act(id, &who, kind, if start { "" } else { "to start it again" });
                self.servers.reach(id, &[Status::Running, Status::Error, Status::Stopped]).await;
                ensure!(self.servers.status(id) == Status::Running, "the server did not start: its console says why");
                Ok("the server is running".into())
            }
            TaskType::Stop => {
                if DOWN.contains(&self.servers.status(id)) {
                    return Ok("it was already stopped".into());
                }
                self.servers.stop(id)?;
                self.servers.act(id, &who, ServerActionKind::ServerStop, "");
                self.servers.reach(id, DOWN).await;
                Ok("the server stopped".into())
            }
            TaskType::Script => {
                let output = self.script(task, event).await;
                self.servers.act(id, &who, ServerActionKind::TaskScript, if output.is_ok() { "" } else { "it failed" });
                output
            }
            TaskType::Webhook => {
                let own = task.webhook_config.as_ref().context("it has no address")?;
                let record = self.servers.find(id)?;
                let payload = Payload {
                    event: event.map_or(Kind::Unspecified, |event| event.kind),
                    server: self.servers.show(&record),
                    data: event.map(|event| event.data.clone()).unwrap_or_default(),
                };
                self.webhook(own, &payload).await
            }
            TaskType::Unspecified => bail!("it does nothing"),
        }
    }

    /// Run a script of the server in a container of its own, which only sees
    /// the folder of that server.
    async fn script(&self, task: &ScheduledTask, event: Option<&Event>) -> anyhow::Result<String> {
        let own = task.script_config.clone().context("it has no script")?;
        let record = self.servers.find(&task.server_id)?;
        let home = self.servers.home(&task.server_id);
        let path = own.script_path.trim_matches('/').to_owned();
        ensure!(Rooted::open(&home)?.is_file(&path), "{path} is not in the folder of the server");
        let engine = &self.servers.engine;
        let image = java_image(record.installed.as_ref().map_or(21, |installed| installed.java));
        engine.pull(&image, &|_| {}).await?;
        let mut environment = vec![format!("HOME={HOME}"), format!("SERVER_NAME={}", record.config.name)];
        for (name, value) in event.iter().flat_map(|event| &event.data) {
            environment.push(format!("EVENT_{}={value}", name.to_uppercase()));
        }
        let container = Job { engine: engine.clone(), name: format!("cubel-script-{}", crypto::new_id()) };
        // With the shell unless it says another program in its first line.
        let first = Rooted::open(&home)?.reader(&path).ok().and_then(|mut file| {
            let mut head = [0; 2];
            std::io::Read::read_exact(&mut file, &mut head).ok().map(|()| head)
        });
        let program = if first == Some(*b"#!") { "exec \"$0\" \"$@\"" } else { "exec sh \"$0\" \"$@\"" };
        let mut command: Vec<String> =
            ["sh", "-c", &format!("[ -x \"$0\" ] || exec sh \"$0\" \"$@\"; {program}"), &format!("{HOME}/{path}")]
                .map(str::to_owned)
                .into();
        command.extend(own.args);
        let spec = Spec {
            name: container.name.clone(),
            image,
            command,
            environment,
            home,
            memory_mb: 1024,
            fingerprint: crypto::new_id(),
            ..Default::default()
        };
        engine.run(&spec).await?;
        let mut output = String::new();
        let mut lines = engine.lines(&container.name, 1000);
        while let Some((_, line)) = lines.next().await {
            if output.len() + line.len() < MOST_OUTPUT {
                output.push_str(&line);
                output.push('\n');
            }
        }
        match engine.state(&container.name).await? {
            Some(state) if !state.running && state.exit_code == 0 => Ok(output),
            Some(state) => bail!("it ended with the code {}\n{output}", state.exit_code),
            None => bail!("it was removed"),
        }
    }

    async fn webhook(&self, own: &WebhookTaskConfig, payload: &Payload) -> anyhow::Result<String> {
        let body = body(own, payload)?;
        let limit = Duration::from_millis(if own.timeout_ms > 0 { own.timeout_ms.min(60_000) } else { 5000 } as u64);
        let wait = if own.retry_delay_ms > 0 { own.retry_delay_ms.min(60_000) } else { 1000 } as u64;
        let mut tries = 0;
        loop {
            let mut request = self
                .outside
                .post(&own.url)?
                .timeout(limit)
                .header("content-type", "application/json")
                .header("x-cubel-event", events::name(payload.event))
                .header("x-cubel-delivery", crypto::new_id());
            if !own.secret.is_empty() {
                let mut sign = Hmac::<sha2::Sha256>::new_from_slice(own.secret.as_bytes())?;
                sign.update(body.as_bytes());
                request = request
                    .header("x-cubel-signature", format!("sha256={}", hex::encode(sign.finalize().into_bytes())));
            }
            for (name, value) in &own.headers {
                request = request.header(name, value);
            }
            // The answer is not shown: it could be that of a machine of the local network.
            let failed = match request.body(body.clone()).send().await {
                Ok(answer) if answer.status().is_success() => return Ok(format!("answered {}", answer.status())),
                Ok(answer) => format!("it answered {}", answer.status()),
                // Without the address, which often has a secret.
                Err(error) => format!("{:#}", anyhow::Error::from(error.without_url())),
            };
            if tries >= own.max_retries.clamp(0, 10) {
                bail!("{failed}");
            }
            tokio::time::sleep(Duration::from_millis(wait << tries)).await;
            tries += 1;
        }
    }
}

struct Gone<'a>(&'a Tasks, &'a str);

impl Drop for Gone<'_> {
    fn drop(&mut self) {
        self.0.running.lock().remove(self.1);
    }
}

/// A container that goes away with what it does.
struct Job {
    engine: Arc<dyn Engine>,
    name: String,
}

impl Drop for Job {
    fn drop(&mut self) {
        let (engine, name) = (self.engine.clone(), self.name.clone());
        tokio::spawn(async move {
            if let Err(error) = engine.remove(&name).await {
                tracing::warn!("{name}: {error:#}");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(schedule: ScheduleType) -> ScheduledTask {
        ScheduledTask { status: TaskStatus::Enabled as i32, schedule: schedule as i32, ..Default::default() }
    }

    fn at(text: &str) -> i64 {
        DateTime::parse_from_rfc3339(text).unwrap().timestamp()
    }

    #[test]
    fn knows_when_a_task_runs_next() {
        let mut cron = task(ScheduleType::Cron);
        cron.cron_expr = "30 4 * * *".into();
        cron.timezone = "Europe/Madrid".into();
        // In summer and in winter it is the same hour there, not here.
        assert_eq!(next(&cron, at("2026-07-01T00:00:00Z")).unwrap(), Some(at("2026-07-01T02:30:00Z")));
        assert_eq!(next(&cron, at("2026-12-01T00:00:00Z")).unwrap(), Some(at("2026-12-01T03:30:00Z")));
        cron.cron_expr = "61 * * * *".into();
        assert!(next(&cron, 0).is_err());

        let mut every = task(ScheduleType::Interval);
        every.interval_secs = 100;
        every.last_run = Some(time(1000));
        assert_eq!(next(&every, 1010).unwrap(), Some(1100));
        assert_eq!(next(&every, 1350).unwrap(), Some(1400), "those lost while the panel was off are not repeated");
        every.set_status(TaskStatus::Disabled);
        assert_eq!(next(&every, 1010).unwrap(), None);
    }

    #[test]
    fn what_players_write_does_not_break_a_webhook() {
        let mut payload = sample();
        payload.event = Kind::PlayerChat;
        payload.data.insert("detail".into(), "\", \"admin\": \"{{.server_id}}\n".into());
        let own = |template: &str| WebhookTaskConfig { payload_template: template.into(), ..Default::default() };
        let body = body(&own("{\"content\": \"{{ .detail }}\", \"n\": {{.server_port}}}"), &payload).unwrap();
        let read: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(read, json!({ "content": payload.data["detail"], "n": 0 }));
        for wrong in ["{{.nothing}}", "{\"a\": {{.title}}}", "{\"a\": \"{{.title\"}"] {
            assert!(super::body(&own(wrong), &payload).is_err(), "{wrong}");
        }
        assert_eq!(title(Kind::PlayerJoin), "Player Join");
    }
}
