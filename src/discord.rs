//! A bot of the owner that joins their Discord with the servers: the chat goes
//! both ways, it tells what happens, and it obeys some commands. It connects to
//! Discord, so nothing has to be open to Internet.

use crate::{
    connect::{Code, Error, Result as Answer},
    db,
    events::Event,
    modules::HIDDEN,
    players,
    proto::{
        DiscordPlace, DiscordSettings, DiscordState, Server, ServerActionKind as Kind, ServerStatus as Status,
        TriggeredEventType as Happens,
    },
    servers::Servers,
};
use anyhow::{Context, Result, bail, ensure};
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use parking_lot::Mutex;
use reqwest::{Client, Method, header};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{sync::broadcast::error::RecvError, sync::watch, task::JoinSet, time::MissedTickBehavior};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{Message, protocol::Role},
};

pub const DISCORD: &str = "https://discord.com/api/v10";
const SETTINGS: &str = "discord";
/// The channels that the bot made, and its message with the state of all.
const MADE: &str = "discord.made";
const BOARD: &str = "discord.board";
/// Servers, their messages, and what these say.
const INTENTS: u32 = 1 | 1 << 9 | 1 << 15;
/// See channels, write, embed links, read what was said, and manage channels
/// and webhooks.
const PERMISSIONS: u64 = 0x10 | 0x400 | 0x800 | 0x4000 | 0x1_0000 | 0x2000_0000;
const MOST_CHAT: usize = 200;
const MOST_MESSAGE: usize = 1900;
const LOOK: Duration = Duration::from_secs(30);
/// Discord only lets a bot change a channel twice in ten minutes.
const BETWEEN_TOPICS: Duration = Duration::from_secs(330);
const TEXT_CHANNEL: i64 = 0;
const CATEGORY: i64 = 4;

/// Something that trying again does not solve.
#[derive(Debug)]
struct Fatal(&'static str);

impl std::fmt::Display for Fatal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Fatal {}

#[derive(Clone, Debug)]
pub struct State {
    pub state: DiscordState,
    pub problem: String,
    pub bot: Bot,
}

#[derive(Clone, Debug, Default)]
pub struct Bot {
    pub id: String,
    pub name: String,
}

impl Bot {
    pub fn invite(&self) -> String {
        match self.id.as_str() {
            "" => String::new(),
            id => format!(
                "https://discord.com/oauth2/authorize?client_id={id}&scope=bot+applications.commands&permissions={PERMISSIONS}"
            ),
        }
    }
}

pub struct Discord {
    servers: Arc<Servers>,
    client: Client,
    base: String,
    state: Mutex<State>,
    changed: watch::Sender<()>,
}

fn wrong(what: &str) -> Error {
    Error::new(Code::InvalidArgument, what)
}

fn is_id(id: &str) -> bool {
    (1..=20).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_digit())
}

fn load<T: serde::de::DeserializeOwned + Default>(db: &db::Db, key: &str) -> T {
    let raw = db.with(|tx| db::setting(tx, key)).ok().flatten();
    raw.and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default()
}

fn store(db: &db::Db, key: &str, value: &impl serde::Serialize) -> Answer<()> {
    let raw = serde_json::to_string(value).map_err(Error::internal)?;
    Ok(db.with(|tx| db::set_setting(tx, key, &raw))?)
}

impl Discord {
    pub fn new(servers: &Arc<Servers>, base: &str) -> Result<Arc<Self>> {
        let client = Client::builder()
            .user_agent(concat!("DiscordBot (https://github.com/Joelpcm/Cubel, ", env!("CARGO_PKG_VERSION"), ")"))
            // The conversation of the bot begins as a request of the old kind.
            .http1_only()
            .connect_timeout(Duration::from_secs(20))
            .build()?;
        let state = State { state: DiscordState::Off, problem: String::new(), bot: Bot::default() };
        let changed = watch::Sender::new(());
        Ok(Arc::new(Self { servers: servers.clone(), client, base: base.into(), state: Mutex::new(state), changed }))
    }

    fn db(&self) -> &db::Db {
        &self.servers.accounts.db
    }

    fn kept(&self) -> DiscordSettings {
        let kept: Option<DiscordSettings> = load(self.db(), SETTINGS);
        kept.unwrap_or_else(|| DiscordSettings {
            make_channels: true,
            category: "Minecraft".into(),
            chat: true,
            joins: true,
            deaths: true,
            advancements: true,
            states: true,
            presence: true,
            ..Default::default()
        })
    }

    /// The settings without the token, and with the channels of today.
    pub fn show(&self) -> DiscordSettings {
        let mut own = self.kept();
        if !own.token.is_empty() {
            own.token = HIDDEN.into();
        }
        let made: HashMap<String, String> = load(self.db(), MADE);
        let all = self.servers.list().unwrap_or_default();
        own.channels = all
            .iter()
            .map(|record| {
                let id = &record.config.id;
                let mut own = own.channels.iter().find(|own| own.server_id == *id).cloned().unwrap_or_default();
                own.server_id = id.clone();
                if own.channel_id.is_empty() {
                    own.channel_id = made.get(id).cloned().unwrap_or_default();
                }
                own
            })
            .collect();
        own
    }

    pub fn state(&self) -> State {
        self.state.lock().clone()
    }

    pub fn keep(&self, mut new: DiscordSettings) -> Answer<DiscordSettings> {
        let old = self.kept();
        new.token = new.token.trim().to_owned();
        if new.token == HIDDEN {
            new.token = old.token;
        }
        if new.token.len() > 200 || new.token.chars().any(|c| !c.is_ascii_graphic()) {
            return Err(wrong("that is not the token of a bot"));
        }
        new.category = new.category.trim().to_owned();
        if new.category.is_empty() {
            new.category = "Minecraft".into();
        }
        if new.category.chars().count() > 100 {
            return Err(wrong("the name of the category is too long"));
        }
        let ids = [&new.guild_id, &new.board_channel].into_iter().chain(new.channels.iter().map(|own| &own.channel_id));
        if ids.into_iter().any(|id| !id.is_empty() && !is_id(id)) {
            return Err(wrong("choose the Discord and its channels from the lists"));
        }
        if new.enabled && (new.token.is_empty() || new.guild_id.is_empty()) {
            return Err(wrong("write the token of the bot and choose a Discord first"));
        }
        // Those that the bot made are kept elsewhere.
        let made: HashMap<String, String> = load(self.db(), MADE);
        for own in &mut new.channels {
            if made.get(&own.server_id) == Some(&own.channel_id) {
                own.channel_id.clear();
            }
        }
        if new.guild_id != old.guild_id {
            // Those of the other one are not here.
            store(self.db(), MADE, &HashMap::<String, String>::new())?;
            store(self.db(), BOARD, &(String::new(), String::new(), String::new()))?;
        }
        new.channels.retain(|own| own.off || !own.channel_id.is_empty());
        store(self.db(), SETTINGS, &new)?;
        self.changed.send_replace(());
        Ok(self.show())
    }

    /// The bot of a token, where it is, and the channels of one of them.
    pub async fn places(&self, token: &str, guild: &str) -> Result<(Bot, Vec<DiscordPlace>, Vec<DiscordPlace>)> {
        let token = if token.is_empty() || token == HIDDEN { self.kept().token } else { token.trim().to_owned() };
        ensure!(!token.is_empty(), "write the token of the bot first");
        let rest = Rest { client: self.client.clone(), base: self.base.clone(), token };
        let bot = rest.bot().await?;
        let list = |all: &Value, wanted: &dyn Fn(&Value) -> bool| {
            let all = all.as_array().into_iter().flatten().filter(|one| wanted(one));
            all.map(|one| DiscordPlace { id: word(&one["id"]), name: word(&one["name"]) }).collect::<Vec<_>>()
        };
        let guilds = list(&rest.get("/users/@me/guilds").await?, &|_| true);
        let channels = if guilds.iter().any(|own| own.id == guild) {
            list(&rest.get(&format!("/guilds/{guild}/channels")).await?, &|one| one["type"] == TEXT_CHANNEL)
        } else {
            Vec::new()
        };
        Ok((bot, guilds, channels))
    }

    pub fn begin(self: &Arc<Self>) {
        tokio::spawn(self.clone().live());
    }

    fn is(&self, state: DiscordState, problem: impl Into<String>) {
        let mut own = self.state.lock();
        own.state = state;
        own.problem = problem.into();
    }

    async fn live(self: Arc<Self>) {
        let mut changed = self.changed.subscribe();
        let mut wait = 5;
        loop {
            changed.borrow_and_update();
            let settings = self.kept();
            if !settings.enabled {
                self.is(DiscordState::Off, "");
                let _ = changed.changed().await;
                continue;
            }
            self.is(DiscordState::Connecting, "");
            let began = Instant::now();
            let error = tokio::select! {
                // What it leaves halfway ends with it.
                done = self.clone().talk(settings) => done.err(),
                _ = changed.changed() => continue,
            };
            let Some(error) = error else { continue };
            tracing::warn!("discord: {error:#}");
            if let Some(fatal) = error.downcast_ref::<Fatal>() {
                self.is(DiscordState::Failed, fatal.0);
                let _ = changed.changed().await;
                continue;
            }
            self.is(DiscordState::Connecting, format!("{error:#}"));
            wait = if began.elapsed() > Duration::from_secs(300) { 5 } else { (wait * 2).min(300) };
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(wait)) => {}
                _ = changed.changed() => wait = 5,
            }
        }
    }

    async fn talk(self: Arc<Self>, settings: DiscordSettings) -> Result<()> {
        let rest = Rest { client: self.client.clone(), base: self.base.clone(), token: settings.token.clone() };
        let bot = rest.bot().await?;
        self.state.lock().bot = bot.clone();
        let commands = commands(settings.control);
        let path = format!("/applications/{}/guilds/{}/commands", bot.id, settings.guild_id);
        rest.send(Method::PUT, &path, Some(&commands)).await.map_err(|error| {
            match error.downcast_ref::<Refused>() {
                Some(Refused(403 | 404, _)) => Fatal("the bot is not in that Discord: use its invitation first").into(),
                _ => error,
            }
        })?;
        let (presence, _) = watch::channel(String::new());
        let own = Arc::new(Session {
            discord: self.clone(),
            servers: self.servers.clone(),
            settings,
            rest,
            bot,
            presence,
            hooks: Default::default(),
            topics: Mutex::default(),
        });
        tokio::try_join!(own.clone().listen(), own.tell())?;
        Ok(())
    }
}

fn word(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

#[derive(Debug)]
struct Refused(u16, String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Discord did not accept it ({}): {}", self.0, self.1)
    }
}

impl std::error::Error for Refused {}

/// Requests to Discord.
struct Rest {
    client: Client,
    base: String,
    token: String,
}

impl Rest {
    async fn get(&self, path: &str) -> Result<Value> {
        self.send(Method::GET, path, None).await
    }

    async fn send(&self, method: Method, path: &str, body: Option<&Value>) -> Result<Value> {
        for _ in 0..5 {
            let mut request = self
                .client
                .request(method.clone(), format!("{}{path}", self.base))
                .timeout(Duration::from_secs(30))
                .header(header::AUTHORIZATION, format!("Bot {}", self.token));
            if let Some(body) = body {
                request = request.json(body);
            }
            // Its address may carry the secret of a webhook.
            let answer = request.send().await.map_err(reqwest::Error::without_url)?;
            let status = answer.status().as_u16();
            let said: Value = answer.json().await.unwrap_or_default();
            match status {
                401 => return Err(Fatal("Discord does not know that token: make a new one and write it").into()),
                429 => {
                    let wait = said["retry_after"].as_f64().unwrap_or(5.0).clamp(0.1, 900.0);
                    tokio::time::sleep(Duration::from_secs_f64(wait)).await;
                }
                200..300 => return Ok(said),
                _ => return Err(Refused(status, word(&said["message"])).into()),
            }
        }
        bail!("Discord asks to wait")
    }

    async fn bot(&self) -> Result<Bot> {
        let own = self.get("/applications/@me").await?;
        let me = self.get("/users/@me").await?;
        let id = word(&own["id"]);
        ensure!(is_id(&id), "Discord did not say who the bot is");
        Ok(Bot { id, name: word(&me["username"]) })
    }
}

/// The commands of the bot. Those that change something begin only for who
/// administers that Discord, who can give them to others there.
fn commands(control: bool) -> Value {
    let server = json!({ "type": 3, "name": "server", "description": "Which server", "required": true,
        "autocomplete": true });
    let mut all = vec![
        json!({ "name": "servers", "description": "How the servers are" }),
        json!({ "name": "players", "description": "Who is playing", "options": [server] }),
    ];
    if control {
        for (name, about) in [("start", "Start a server"), ("stop", "Stop a server"), ("restart", "Restart a server")] {
            all.push(json!({ "name": name, "description": about, "options": [server],
                "default_member_permissions": "0" }));
        }
        let command = json!({ "type": 3, "name": "command", "description": "Without the first /", "required": true });
        all.push(json!({ "name": "cmd", "description": "Write a command in the console of a server",
            "options": [server, command], "default_member_permissions": "0" }));
    }
    Value::Array(all)
}

struct Session {
    discord: Arc<Discord>,
    servers: Arc<Servers>,
    settings: DiscordSettings,
    rest: Rest,
    bot: Bot,
    presence: watch::Sender<String>,
    /// The webhook of each channel, to speak as each player.
    hooks: tokio::sync::Mutex<HashMap<String, Option<(String, String)>>>,
    /// What the topic of each channel says and since when.
    topics: Mutex<HashMap<String, (String, Instant)>>,
}

type Socket = WebSocketStream<reqwest::Upgraded>;

/// To go on with a conversation that was cut.
struct Thread {
    id: String,
    address: String,
    /// The last thing that was heard.
    last: Value,
}

enum End {
    GoOn,
    Again,
}

fn plain(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().trim().to_owned()
}

/// Text that Discord shows as it is, without links, mentions or formats.
fn literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if "\\*_~`|<>[]()#@-".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn shorten(text: &str, most: usize) -> String {
    if text.chars().count() <= most { text.to_owned() } else { text.chars().take(most - 1).chain(['…']).collect() }
}

fn state_of(server: &Server) -> (&'static str, &'static str) {
    match server.status() {
        Status::Running => ("🟢", "online"),
        Status::Unhealthy => ("🟠", "it does not answer"),
        Status::Starting | Status::Provisioning => ("🟡", "starting"),
        Status::Stopping => ("🟡", "stopping"),
        Status::Paused => ("🌙", "asleep until somebody joins"),
        Status::Error => ("🔴", "failed"),
        _ => ("⚫", "off"),
    }
}

fn describe(server: &Server) -> String {
    let (mark, state) = state_of(server);
    let mut out = format!("{mark} {state}");
    if matches!(server.status(), Status::Running | Status::Unhealthy) {
        out.push_str(&format!(" · {}/{} playing", server.players_online, server.max_players));
    }
    out.push_str(&format!(" · Minecraft {}", server.mc_version));
    if let (Some(name), true) = (server.proxy_hostnames.first(), server.proxy_port > 0) {
        let port = if server.proxy_port == 25565 { String::new() } else { format!(":{}", server.proxy_port) };
        out.push_str(&format!(" · {name}{port}"));
    }
    out
}

/// What somebody wrote in Discord, as the game shows it.
fn to_game(message: &Value) -> Option<(String, String)> {
    let author = &message["author"];
    let name = [&message["member"]["nick"], &author["global_name"], &author["username"]];
    let name = name.into_iter().find_map(|name| name.as_str()).map(plain).filter(|name| !name.is_empty())?;
    let mut text = word(&message["content"]);
    for who in message["mentions"].as_array().into_iter().flatten() {
        let (id, name) = (word(&who["id"]), word(&who["username"]));
        for mark in [format!("<@{id}>"), format!("<@!{id}>")] {
            text = text.replace(&mark, &format!("@{name}"));
        }
    }
    static EMOJI: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"<a?(:\w+:)\d+>").unwrap());
    text = EMOJI.replace_all(&text, "$1").into_owned();
    let files = message["attachments"].as_array().map_or(0, Vec::len);
    if files > 0 {
        text.push_str(" [file]");
    }
    let text = shorten(&plain(&text), MOST_CHAT);
    (!text.is_empty()).then(|| (shorten(&name, 32), text))
}

impl Session {
    /// Where a server speaks.
    fn channel(&self, server: &str) -> Option<String> {
        let own = self.settings.channels.iter().find(|own| own.server_id == server);
        match own {
            Some(own) if own.off => None,
            Some(own) if !own.channel_id.is_empty() => Some(own.channel_id.clone()),
            _ => load::<HashMap<String, String>>(self.discord.db(), MADE).get(server).cloned(),
        }
    }

    // What comes from Discord.

    async fn listen(self: Arc<Self>) -> Result<()> {
        let mut thread = None;
        loop {
            let address = match &thread {
                Some(Thread { address, .. }) => address.clone(),
                None => word(&self.rest.get("/gateway").await?["url"]),
            };
            match self.conversation(&address, &mut thread).await? {
                End::GoOn if thread.is_some() => {}
                _ => {
                    thread = None;
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
        }
    }

    async fn open(&self, address: &str) -> Result<Socket> {
        // The same, with the names that requests use.
        let address = address.replacen("ws", "http", 1);
        let key = base64::engine::general_purpose::STANDARD.encode(rand::random::<[u8; 16]>());
        let request = self
            .rest
            .client
            .get(format!("{}/?v=10&encoding=json", address.trim_end_matches('/')))
            .header(header::CONNECTION, "Upgrade")
            .header(header::UPGRADE, "websocket")
            .header(header::SEC_WEBSOCKET_VERSION, "13")
            .header(header::SEC_WEBSOCKET_KEY, key);
        let answer = tokio::time::timeout(Duration::from_secs(30), request.send()).await??;
        ensure!(answer.status() == 101, "Discord does not want to talk: {}", answer.status());
        Ok(WebSocketStream::from_raw_socket(answer.upgrade().await?, Role::Client, None).await)
    }

    async fn conversation(self: &Arc<Self>, address: &str, thread: &mut Option<Thread>) -> Result<End> {
        let mut socket = self.open(address).await?;
        let mut last: Value = Value::Null;
        let mut beat = tokio::time::interval(Duration::from_secs(3600));
        beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
        beat.reset();
        let mut heard = true;
        let mut presence = self.presence.subscribe();
        let mut ready = false;
        // They end with the conversation.
        let mut answering = JoinSet::new();
        loop {
            let next = tokio::select! {
                next = socket.next() => next,
                _ = beat.tick() => {
                    if !heard {
                        return Ok(End::GoOn);
                    }
                    heard = false;
                    socket.send(Message::text(json!({ "op": 1, "d": last }).to_string())).await?;
                    continue;
                }
                Ok(()) = presence.changed(), if ready => {
                    let state = presence.borrow_and_update().clone();
                    let activities = if state.is_empty() { json!([]) } else {
                        json!([{ "name": state, "type": 4, "state": state }])
                    };
                    let presence = json!({ "since": null, "activities": activities, "status": "online", "afk": false });
                    socket.send(Message::text(json!({ "op": 3, "d": presence }).to_string())).await?;
                    continue;
                }
                Some(_) = answering.join_next() => continue,
            };
            let said = match next {
                Some(Ok(Message::Text(said))) => said,
                Some(Ok(Message::Close(why))) => return ended(why.map(|why| u16::from(why.code))),
                Some(Ok(_)) => continue,
                Some(Err(_)) | None => return Ok(End::GoOn),
            };
            let said: Value = serde_json::from_str(&said)?;
            if !said["s"].is_null() {
                last = said["s"].clone();
                if let Some(own) = thread {
                    own.last = last.clone();
                }
            }
            let data = &said["d"];
            match said["op"].as_i64() {
                Some(10) => {
                    let every = data["heartbeat_interval"].as_u64().unwrap_or(41_250).clamp(1000, 120_000);
                    beat = tokio::time::interval(Duration::from_millis(every));
                    beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
                    beat.reset();
                    let token = &self.rest.token;
                    let hello = match thread {
                        Some(own) => {
                            last = own.last.clone();
                            json!({ "op": 6, "d": { "token": token, "session_id": own.id, "seq": last } })
                        }
                        None => json!({ "op": 2, "d": { "token": token, "intents": INTENTS,
                            "properties": { "os": "linux", "browser": "Cubel", "device": "Cubel" } } }),
                    };
                    socket.send(Message::text(hello.to_string())).await?;
                }
                Some(11) => heard = true,
                Some(1) => socket.send(Message::text(json!({ "op": 1, "d": last }).to_string())).await?,
                Some(7) => return Ok(End::GoOn),
                Some(9) => return Ok(if data == true { End::GoOn } else { End::Again }),
                Some(0) => match said["t"].as_str() {
                    Some("READY") => {
                        *thread = Some(Thread {
                            id: word(&data["session_id"]),
                            address: word(&data["resume_gateway_url"]),
                            last: last.clone(),
                        });
                        ready = true;
                        self.presence.send_modify(|_| {});
                        self.discord.is(DiscordState::Connected, "");
                    }
                    Some("RESUMED") => {
                        ready = true;
                        self.discord.is(DiscordState::Connected, "");
                    }
                    Some("MESSAGE_CREATE") => self.hear(data, &mut answering),
                    Some("INTERACTION_CREATE") => {
                        let (own, data) = (self.clone(), data.clone());
                        answering.spawn(async move {
                            if let Err(error) = own.obey(&data).await {
                                tracing::warn!("discord: {error:#}");
                            }
                        });
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }

    /// Who invited the bot to another Discord gives orders only there.
    fn is_ours(&self, data: &Value) -> bool {
        data["guild_id"] == self.settings.guild_id.as_str()
    }

    fn hear(self: &Arc<Self>, message: &Value, answering: &mut JoinSet<()>) {
        let robot = message["author"]["bot"] == true || !message["webhook_id"].is_null();
        if robot || !self.settings.chat || !self.is_ours(message) {
            return;
        }
        let channel = word(&message["channel_id"]);
        let Some((name, text)) = to_game(message) else { return };
        let line = json!([{ "text": "[Discord] ", "color": "blue" }, { "text": format!("<{name}> {text}"),
            "color": "white" }]);
        for record in self.servers.list().unwrap_or_default() {
            let id = record.config.id.clone();
            if self.channel(&id).as_ref() != Some(&channel) || self.servers.status(&id) != Status::Running {
                continue;
            }
            let command = format!("{}tellraw @a {line}", players::prefix(record.config.mod_loader()));
            let servers = self.servers.clone();
            answering.spawn(async move {
                if let Err(error) = servers.ask(&id, &[&command]).await {
                    tracing::warn!("discord: the chat did not reach {id}: {error:#}");
                }
            });
        }
    }

    async fn obey(&self, asked: &Value) -> Result<()> {
        if !self.is_ours(asked) {
            return Ok(());
        }
        let data = &asked["data"];
        let option = |name: &str| {
            let all = data["options"].as_array().into_iter().flatten();
            all.into_iter().find(|one| one["name"] == name).map(|one| word(&one["value"])).unwrap_or_default()
        };
        let all = self.servers.list()?;
        let answer = |kind: i32, data: Value| {
            let path = format!("/interactions/{}/{}/callback", word(&asked["id"]), word(&asked["token"]));
            async move { self.rest.send(Method::POST, &path, Some(&json!({ "type": kind, "data": data }))).await }
        };
        let wanted = option("server");
        if asked["type"] == 4 {
            let wanted = wanted.to_lowercase();
            let some = all.iter().map(|one| &one.config).filter(|one| one.name.to_lowercase().contains(&wanted));
            let choices: Vec<_> =
                some.take(25).map(|one| json!({ "name": shorten(&one.name, 100), "value": one.id })).collect();
            answer(8, json!({ "choices": choices })).await?;
            return Ok(());
        }
        if asked["type"] != 2 {
            return Ok(());
        }
        let command = word(&data["name"]);
        if command == "servers" {
            answer(4, json!({ "embeds": [self.board()?] })).await?;
            return Ok(());
        }
        // Only who asked sees these.
        let private = |text: &str| {
            json!({ "content": shorten(text, MOST_MESSAGE), "flags": 64,
            "allowed_mentions": { "parse": [] } })
        };
        // Who writes it without choosing sends the name.
        let found = all.iter().find(|one| one.config.id == wanted || one.config.name.eq_ignore_ascii_case(&wanted));
        let Some(record) = found else {
            answer(4, private("There is no such server.")).await?;
            return Ok(());
        };
        let (id, name) = (&record.config.id, literal(&record.config.name));
        let user = &asked["member"]["user"];
        let who = format!("{} (Discord)", plain(&word(&user["username"])));
        let done = |did: Answer<()>, well: String| match did {
            Ok(()) => well,
            Err(error) => format!("It could not be done: {}.", error.message),
        };
        let text = match command.as_str() {
            "players" => {
                let inside: Vec<_> = self.servers.inside(id).into_keys().map(|name| literal(&name)).collect();
                if inside.is_empty() { format!("Nobody is playing in {name}.") } else { inside.join(", ") }
            }
            _ if !self.settings.control => "The commands are off.".into(),
            "start" => {
                let did = self.servers.start(id);
                if did.is_ok() {
                    self.servers.act(id, &who, Kind::ServerStart, "");
                }
                done(did, format!("{name} is starting."))
            }
            "stop" => {
                let did = self.servers.stop(id);
                if did.is_ok() {
                    self.servers.act(id, &who, Kind::ServerStop, "");
                }
                done(did, format!("{name} is stopping."))
            }
            "restart" => {
                let did = self.servers.restart(id);
                if did.is_ok() {
                    self.servers.act(id, &who, Kind::ServerStop, "to start it again");
                }
                done(did, format!("{name} is starting again."))
            }
            "cmd" => {
                // The game may take more than Discord waits.
                answer(5, json!({ "flags": 64 })).await?;
                let line = plain(&option("command"));
                self.servers.act(id, &who, Kind::CommandRun, shorten(&line, 200));
                let did = self.servers.command(id, &line).await;
                let text = done(did, format!("Written in the console of {name}."));
                let path = format!("/webhooks/{}/{}/messages/@original", self.bot.id, word(&asked["token"]));
                self.rest.send(Method::PATCH, &path, Some(&private(&text))).await?;
                return Ok(());
            }
            _ => return Ok(()),
        };
        answer(4, private(&text)).await?;
        Ok(())
    }

    // What goes to Discord.

    async fn tell(self: Arc<Self>) -> Result<()> {
        let mut events = self.servers.events();
        let mut look = tokio::time::interval(LOOK);
        look.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = look.tick() => self.renew().await?,
                event = events.recv() => {
                    let mut all = match event {
                        Ok(event) => vec![event],
                        Err(RecvError::Lagged(_)) => continue,
                        Err(RecvError::Closed) => return Ok(()),
                    };
                    // Together those that come together.
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    while let Ok(event) = events.try_recv() {
                        all.push(event);
                    }
                    self.announce(&all).await?;
                }
            }
        }
    }

    /// What is said of an event, and as which player.
    fn say(&self, event: &Event) -> Option<(Option<String>, String)> {
        let own = &self.settings;
        let get = |key: &str| event.data.get(key).map(|text| plain(text)).unwrap_or_default();
        let (player, detail) = (get("player"), get("detail"));
        let name = literal(&player);
        let text = match event.kind {
            Happens::PlayerChat if own.chat && own.faces => return Some((Some(player), literal(&detail))),
            Happens::PlayerChat if own.chat => format!("**{name}**: {}", literal(&detail)),
            Happens::PlayerJoin if own.joins => format!("➡️ **{name}** joined"),
            Happens::PlayerLeave if own.joins => format!("⬅️ **{name}** left"),
            Happens::PlayerDeath if own.deaths => format!("💀 {}", literal(&detail)),
            Happens::PlayerAdvancement if own.advancements => format!("🏆 **{name}** has made {}", literal(&detail)),
            Happens::ServerHealthy if own.states => "🟢 The server is ready".into(),
            Happens::ServerStop if own.states && !detail.is_empty() => {
                format!("🔴 The server failed: {}", literal(&detail))
            }
            Happens::ServerStop if own.states => "⚫ The server stopped".into(),
            _ => return None,
        };
        Some((None, text))
    }

    async fn announce(&self, events: &[Event]) -> Result<()> {
        let mut out: Vec<(String, Option<String>, String)> = Vec::new();
        for event in events {
            let Some(channel) = self.channel(&event.server) else { continue };
            let Some((who, text)) = self.say(event) else { continue };
            match out.iter_mut().rev().find(|last| last.0 == channel) {
                Some(last) if last.1 == who && last.2.len() + text.len() < MOST_MESSAGE => {
                    last.2.push('\n');
                    last.2.push_str(&text);
                }
                _ => out.push((channel, who, text)),
            }
        }
        for (channel, who, text) in out {
            if let Err(error) = self.write(&channel, who.as_deref(), &text).await {
                if error.is::<Fatal>() {
                    return Err(error);
                }
                tracing::warn!("discord: {error:#}");
            }
        }
        Ok(())
    }

    async fn write(&self, channel: &str, who: Option<&str>, text: &str) -> Result<()> {
        let mut body = json!({ "content": shorten(text, MOST_MESSAGE), "allowed_mentions": { "parse": [] } });
        if let Some(who) = who {
            if let Some((id, secret)) = self.hook(channel).await {
                body["username"] = who.into();
                body["avatar_url"] = format!("https://mc-heads.net/avatar/{who}/64").into();
                match self.rest.send(Method::POST, &format!("/webhooks/{id}/{secret}"), Some(&body)).await {
                    Ok(_) => return Ok(()),
                    Err(error) => {
                        tracing::warn!("discord: {error:#}");
                        // Somebody may have deleted it.
                        if matches!(error.downcast_ref::<Refused>(), Some(Refused(404, _))) {
                            self.hooks.lock().await.remove(channel);
                        }
                    }
                }
            }
            body = json!({ "content": shorten(&format!("**{}**: {text}", literal(who)), MOST_MESSAGE),
                "allowed_mentions": { "parse": [] } });
        }
        self.rest.send(Method::POST, &format!("/channels/{channel}/messages"), Some(&body)).await?;
        Ok(())
    }

    /// The webhook of the bot in a channel. Nothing if it is not allowed.
    async fn hook(&self, channel: &str) -> Option<(String, String)> {
        let mut hooks = self.hooks.lock().await;
        if let Some(own) = hooks.get(channel) {
            return own.clone();
        }
        let path = format!("/channels/{channel}/webhooks");
        let found = async {
            let all = self.rest.get(&path).await?;
            let own = all.as_array().into_iter().flatten().find(|one| one["application_id"] == self.bot.id.as_str());
            let own = match own {
                Some(own) => own.clone(),
                None => self.rest.send(Method::POST, &path, Some(&json!({ "name": "Cubel" }))).await?,
            };
            anyhow::Ok((word(&own["id"]), word(&own["token"])))
        };
        let own = found.await.inspect_err(|error| tracing::warn!("discord: {error:#}")).ok();
        hooks.insert(channel.to_owned(), own.clone());
        own
    }

    /// Bring what Discord shows up to date with the servers.
    async fn renew(&self) -> Result<()> {
        let done = async {
            self.make_channels().await.context("the channels of the servers")?;
            self.write_topics().await.context("the topics of the channels")?;
            self.write_board().await.context("the message with the state of the servers")
        };
        if let Err(error) = done.await {
            if error.is::<Fatal>() {
                return Err(error);
            }
            // The rest works without it.
            tracing::warn!("discord: {error:#}");
            self.discord.is(DiscordState::Connected, format!("{error:#}"));
        }
        let text = if self.settings.presence {
            let all = self.servers.list()?;
            let playing: i32 = all.iter().map(|record| self.servers.show(record).players_online).sum();
            format!("{playing} playing")
        } else {
            String::new()
        };
        self.presence.send_if_modified(|old| {
            let new = *old != text;
            *old = text;
            new
        });
        Ok(())
    }

    async fn make_channels(&self) -> Result<()> {
        let db = self.discord.db();
        let mut made: HashMap<String, String> = load(db, MADE);
        let all = self.servers.list()?;
        let gone: Vec<String> =
            made.keys().filter(|id| !all.iter().any(|one| one.config.id == **id)).cloned().collect();
        for id in gone {
            let channel = made.remove(&id).unwrap_or_default();
            if self.settings.delete_channels {
                match self.rest.send(Method::DELETE, &format!("/channels/{channel}"), None).await {
                    Err(error) if !matches!(error.downcast_ref(), Some(Refused(404, _))) => return Err(error),
                    _ => {}
                }
            }
            store(db, MADE, &made).map_err(|error| anyhow::anyhow!(error.message))?;
        }
        if !self.settings.make_channels {
            return Ok(());
        }
        let own = |id: &str| self.settings.channels.iter().any(|own| own.server_id == id);
        let missing: Vec<_> =
            all.iter().filter(|one| !made.contains_key(&one.config.id) && !own(&one.config.id)).collect();
        if missing.is_empty() {
            return Ok(());
        }
        let path = format!("/guilds/{}/channels", self.settings.guild_id);
        let there = self.rest.get(&path).await?;
        let mut there = there.as_array().into_iter().flatten();
        let category = there.find(|one| one["type"] == CATEGORY && one["name"] == self.settings.category.as_str());
        let category = match category {
            Some(own) => own["id"].clone(),
            None => {
                let body = json!({ "name": self.settings.category, "type": CATEGORY });
                self.rest.send(Method::POST, &path, Some(&body)).await?["id"].clone()
            }
        };
        for record in missing {
            let body = json!({ "name": shorten(&record.config.name, 100), "type": TEXT_CHANNEL,
                "parent_id": category });
            let new = self.rest.send(Method::POST, &path, Some(&body)).await?;
            made.insert(record.config.id.clone(), word(&new["id"]));
            store(db, MADE, &made).map_err(|error| anyhow::anyhow!(error.message))?;
        }
        Ok(())
    }

    /// Each channel says in its topic how its server is.
    async fn write_topics(&self) -> Result<()> {
        // Only in its own channels: others have a topic that somebody wrote.
        let made: HashMap<String, String> = load(self.discord.db(), MADE);
        for record in self.servers.list()? {
            let Some(channel) = made.get(&record.config.id) else { continue };
            let text = describe(&self.servers.show(&record));
            let old = self.topics.lock().get(channel).cloned();
            if old.is_some_and(|(old, at)| old == text || at.elapsed() < BETWEEN_TOPICS) {
                continue;
            }
            self.topics.lock().insert(channel.clone(), (text.clone(), Instant::now()));
            let (path, body) = (format!("/channels/{channel}"), json!({ "topic": text }));
            match self.rest.send(Method::PATCH, &path, Some(&body)).await {
                Err(error) if matches!(error.downcast_ref(), Some(Refused(404, _))) => {
                    // Somebody deleted it: it is made again.
                    let mut made: HashMap<String, String> = load(self.discord.db(), MADE);
                    made.remove(&record.config.id);
                    store(self.discord.db(), MADE, &made).map_err(|error| anyhow::anyhow!(error.message))?;
                }
                done => drop(done?),
            }
        }
        Ok(())
    }

    fn board(&self) -> Result<Value> {
        let all = self.servers.list()?;
        let fields: Vec<_> = all
            .iter()
            .take(25)
            .map(|record| {
                let server = self.servers.show(record);
                json!({ "name": shorten(&literal(&server.name), 256), "value": literal(&describe(&server)) })
            })
            .collect();
        Ok(json!({ "title": "Servers", "color": 0x3f_a7_6b, "fields": fields }))
    }

    /// One message that always says how the servers are.
    async fn write_board(&self) -> Result<()> {
        let channel = &self.settings.board_channel;
        if channel.is_empty() {
            return Ok(());
        }
        let body = json!({ "embeds": [self.board()?] });
        let (place, message, said): (String, String, String) = load(self.discord.db(), BOARD);
        let new = body.to_string();
        if place == *channel && said == new {
            return Ok(());
        }
        let messages = format!("/channels/{channel}/messages");
        let mut id = message;
        let edited = if place == *channel {
            self.rest.send(Method::PATCH, &format!("{messages}/{id}"), Some(&body)).await.map(drop)
        } else {
            Err(Refused(404, String::new()).into())
        };
        match edited {
            Err(error) if matches!(error.downcast_ref(), Some(Refused(404, _))) => {
                id = word(&self.rest.send(Method::POST, &messages, Some(&body)).await?["id"]);
            }
            done => done?,
        }
        store(self.discord.db(), BOARD, &(channel, id, new)).map_err(|error| anyhow::anyhow!(error.message))
    }
}

/// Why Discord hung up.
fn ended(code: Option<u16>) -> Result<End> {
    Err(match code {
        Some(4004) => Fatal("Discord does not know that token: make a new one and write it"),
        Some(4013 | 4014) => Fatal(
            "turn on Message Content Intent in the page of your bot in Discord (Bot, Privileged Gateway Intents), \
             and save this again",
        ),
        Some(4007 | 4009) => return Ok(End::Again),
        _ => return Ok(End::GoOn),
    }
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_in_the_game_what_somebody_wrote() {
        let message = json!({ "author": { "username": "joel", "global_name": "Joel\nX" }, "member": { "nick": null },
            "content": "hi <@12> <:cat:345>\n\u{7}bye", "mentions": [{ "id": "12", "username": "ana" }],
            "attachments": [{}] });
        assert_eq!(to_game(&message), Some(("Joel X".into(), "hi @ana :cat:  bye [file]".into())));
        assert_eq!(to_game(&json!({ "author": { "username": "joel" }, "content": " " })), None);
        let long = json!({ "author": { "username": "joel" }, "content": "ñ".repeat(500) });
        assert_eq!(to_game(&long).unwrap().1.chars().count(), MOST_CHAT);
    }

    #[test]
    fn knows_when_it_is_useless_to_try_again() {
        assert!(ended(Some(4014)).is_err_and(|error| error.is::<Fatal>()));
        assert!(matches!(ended(Some(4009)), Ok(End::Again)));
        assert!(matches!(ended(None), Ok(End::GoOn)));
    }
}
