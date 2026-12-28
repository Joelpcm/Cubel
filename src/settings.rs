//! Settings of a server: what can be chosen, and how it becomes files and
//! arguments of the game. The list itself is written in the protocol.

use crate::{
    connect::{Code, Error, Result},
    meta::{CATEGORIES, Kind, SETTINGS, Setting},
    proto::{PropertyCategory, Server, ServerProperty},
};
use std::{
    collections::BTreeMap,
    path::{Component, Path},
};

/// Those that somebody chose. The rest keep what the game or the panel says.
pub type Settings = BTreeMap<String, String>;

/// Where the game listens inside its container.
pub const GAME_PORT: u16 = 25565;

/// It belongs to the panel, not to each server.
pub const KEY: &str = "cfApiKey";

const TOO_LONG: usize = 64 << 10;

fn find(key: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|setting| setting.key == key)
}

/// The value of a setting, or its default.
pub fn text<'a>(settings: &'a Settings, key: &str) -> &'a str {
    debug_assert!(find(key).is_some(), "there is no setting {key}");
    settings.get(key).map_or_else(|| find(key).map_or("", |setting| setting.default), String::as_str)
}

pub fn flag(settings: &Settings, key: &str) -> bool {
    text(settings, key) == "true"
}

pub fn number(settings: &Settings, key: &str) -> u64 {
    text(settings, key).parse().unwrap_or_default()
}

/// Apply what somebody chose. An empty value goes back to the default.
pub fn update(settings: &mut Settings, updates: impl IntoIterator<Item = (String, String)>) -> Result<()> {
    let wrong =
        |setting: &Setting, what: &str| Err(Error::new(Code::InvalidArgument, format!("{}: {what}", setting.label)));
    for (key, value) in updates {
        let setting = find(&key).filter(|setting| !setting.system);
        let setting =
            setting.ok_or_else(|| Error::new(Code::InvalidArgument, format!("there is no setting {key} to change")))?;
        if value.is_empty() {
            settings.remove(&key);
            continue;
        }
        let value = match setting.kind {
            Kind::Flag => match value.to_lowercase().as_str() {
                value @ ("true" | "false") => value.to_owned(),
                _ => return wrong(setting, "it must be true or false"),
            },
            Kind::Number => match value.trim().parse::<i32>() {
                Ok(number) => number.to_string(),
                Err(_) => return wrong(setting, "it must be a number"),
            },
            Kind::Text if value.len() > TOO_LONG => return wrong(setting, "it is too long"),
            Kind::Text if !setting.choices.is_empty() && !setting.choices.contains(&value.as_str()) => {
                return wrong(setting, "it is not one of the choices");
            }
            Kind::Text => value,
        };
        settings.insert(key, value);
    }
    Ok(())
}

/// The settings as the web shows them. `file` is the `server.properties` of
/// the game, and passwords are only for those who can change them.
pub fn categories(settings: &Settings, file: &str, passwords: bool) -> Vec<PropertyCategory> {
    let property = |setting: &Setting| {
        let hidden = setting.input == "password" && !passwords;
        let default = Some(setting.prop).filter(|prop| !prop.is_empty()).and_then(|prop| in_file(file, prop));
        let default = default.or_else(|| Some(setting.default.to_owned()).filter(|default| !default.is_empty()));
        ServerProperty {
            key: setting.key.into(),
            label: setting.label.into(),
            value: settings.get(setting.key).filter(|_| !hidden).cloned().unwrap_or_default(),
            default_value: default.filter(|_| !hidden),
            r#type: setting.input.into(),
            description: setting.description.into(),
            required: setting.required,
            system: setting.system,
            ephemeral: setting.ephemeral,
            env_var: if setting.env.is_empty() { setting.prop } else { setting.env }.into(),
            options: setting.choices.iter().map(|choice| choice.to_string()).collect(),
        }
    };
    let categories = CATEGORIES.iter().map(|(slug, label)| PropertyCategory {
        name: label.to_string(),
        properties: SETTINGS.iter().filter(|setting| setting.category == *slug).map(property).collect(),
    });
    categories.filter(|category| !category.properties.is_empty()).collect()
}

/// Forget what only counts for one start.
pub fn forget_ephemeral(settings: &mut Settings) -> bool {
    let before = settings.len();
    settings.retain(|key, _| !find(key).is_some_and(|setting| setting.ephemeral));
    settings.len() != before
}

/// The key and the value of a line of `server.properties`.
fn pair(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if line.starts_with(['#', '!']) {
        return None;
    }
    line.split_once('=').map(|(key, value)| (key.trim(), value.trim()))
}

pub fn in_file(file: &str, prop: &str) -> Option<String> {
    let mut values = file.lines().filter_map(pair).filter(|(key, _)| *key == prop);
    values.next_back().map(|(_, value)| unescape(value))
}

/// The changes that make a new server follow the `server.properties` that it
/// brings, and how many players it says. What the panel does not decide stays
/// in the file as it is.
pub fn imported(file: &str) -> (Settings, i32) {
    let there = SETTINGS.iter().filter(|setting| !setting.system && in_file(file, setting.prop).is_some());
    // Empty forgets what new servers begin with.
    let mut own: Settings = there.map(|setting| (setting.key.to_owned(), String::new())).collect();
    let level = in_file(file, "level-name").filter(|level| {
        !level.is_empty() && Path::new(level).components().all(|part| matches!(part, Component::Normal(_)))
    });
    own.insert("level".into(), level.unwrap_or_else(|| "world".into()));
    let players = in_file(file, "max-players").and_then(|players| players.parse().ok());
    (own, players.unwrap_or_default())
}

fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match (c, if c == '\\' { chars.next() } else { None }) {
            (_, Some('n')) => out.push('\n'),
            (_, Some('t')) => out.push('\t'),
            (_, Some('u')) => {
                let code: String = chars.by_ref().take(4).collect();
                out.extend(u32::from_str_radix(&code, 16).ok().and_then(char::from_u32));
            }
            (_, Some(other)) => out.push(other),
            (c, None) => out.push(c),
        }
    }
    out
}

/// A value never becomes another line of the file.
fn escape(value: &str, unicode: bool) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c if unicode && !c.is_ascii() => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    out.push_str(&format!("\\u{unit:04X}"));
                }
            }
            c => out.push(c),
        }
    }
    out
}

/// `server.properties` with what the panel decides, keeping the rest of it.
pub fn server_properties(old: &str, server: &Server, settings: &Settings, password: &str) -> String {
    let mut wanted: BTreeMap<&str, String> = BTreeMap::new();
    for setting in SETTINGS.iter().filter(|setting| !setting.prop.is_empty()) {
        if let Some(value) = settings.get(setting.key) {
            wanted.insert(setting.prop, value.clone());
        }
    }
    for (key, value) in text(settings, "customServerProperties").lines().filter_map(pair) {
        wanted.insert(key, unescape(value));
    }
    wanted.insert("max-players", server.max_players.to_string());
    // The port outside the container is the one that changes.
    wanted.insert("server-port", GAME_PORT.to_string());
    wanted.remove("server-ip");
    // The panel asks things that way. Nobody else reaches it.
    wanted.insert("enable-rcon", "true".into());
    wanted.insert("rcon.port", crate::rcon::PORT.to_string());
    wanted.insert("rcon.password", password.into());
    wanted.insert("broadcast-rcon-to-ops", text(settings, "broadcastRconToOps").into());
    if flag(settings, "enableAutopause") {
        // The game thinks that it hung while it was frozen, and ends itself.
        wanted.insert("max-tick-time", "-1".into());
    }

    let unicode = flag(settings, "serverPropertiesEscapeUnicode");
    let mut out = String::new();
    for line in old.lines() {
        match pair(line) {
            Some(("server-ip", _)) => {}
            Some((key, _)) if wanted.contains_key(key) => {}
            _ => {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    for (key, value) in wanted {
        out.push_str(&format!("{key}={}\n", escape(&value, unicode)));
    }
    out
}

/// The known flags of Aikar for the garbage collector of Java.
const AIKAR: &[&str] = &[
    "-XX:+UseG1GC",
    "-XX:+ParallelRefProcEnabled",
    "-XX:MaxGCPauseMillis=200",
    "-XX:+UnlockExperimentalVMOptions",
    "-XX:+DisableExplicitGC",
    "-XX:+AlwaysPreTouch",
    "-XX:G1HeapWastePercent=5",
    "-XX:G1MixedGCCountTarget=4",
    "-XX:InitiatingHeapOccupancyPercent=15",
    "-XX:G1MixedGCLiveThresholdPercent=90",
    "-XX:G1RSetUpdatingPauseTimePercent=5",
    "-XX:SurvivorRatio=32",
    "-XX:+PerfDisableSharedMem",
    "-XX:MaxTenuringThreshold=1",
];

/// What goes before the jar.
pub fn java_arguments(server: &Server, settings: &Settings, java: u32) -> Vec<String> {
    let mut out = vec![format!("-Xms{}M", server.memory_min), format!("-Xmx{}M", server.memory_max)];
    let mut add = |flags: &[&str]| out.extend(flags.iter().map(|flag| flag.to_string()));
    if flag(settings, "useZgcFlags") && java >= 17 {
        add(&["-XX:+UseZGC", "-XX:+AlwaysPreTouch", "-XX:+DisableExplicitGC", "-XX:+PerfDisableSharedMem"]);
        // From Java 23 it is the only way.
        if java == 21 {
            add(&["-XX:+ZGenerational"]);
        }
    } else if flag(settings, "useAikarFlags") {
        add(AIKAR);
        add(if server.memory_max > 12 << 10 {
            &[
                "-XX:G1NewSizePercent=40",
                "-XX:G1MaxNewSizePercent=50",
                "-XX:G1HeapRegionSize=16M",
                "-XX:G1ReservePercent=15",
            ]
        } else {
            &[
                "-XX:G1NewSizePercent=30",
                "-XX:G1MaxNewSizePercent=40",
                "-XX:G1HeapRegionSize=8M",
                "-XX:G1ReservePercent=20",
            ]
        });
    }
    if flag(settings, "useSimdFlags") && java >= 17 {
        add(&["--add-modules=jdk.incubator.vector"]);
    }
    if flag(settings, "useFlareFlags") {
        add(&["-XX:+UnlockDiagnosticVMOptions", "-XX:+DebugNonSafepoints"]);
    }
    for option in text(settings, "jvmDdOpts").split([',', ' ']).filter(|option| !option.is_empty()) {
        out.push(format!("-D{}", option.trim_start_matches("-D")));
    }
    // Last, so that they win.
    for key in ["jvmXxOpts", "jvmOpts"] {
        out.extend(text(settings, key).split_whitespace().map(str::to_owned));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chosen(pairs: &[(&str, &str)]) -> Settings {
        let mut settings = Settings::new();
        update(&mut settings, pairs.iter().map(|(key, value)| (key.to_string(), value.to_string()))).unwrap();
        settings
    }

    #[test]
    fn keeps_what_the_panel_does_not_know() {
        let old = "#Minecraft server properties\nserver-port=1\nserver-ip=10.0.0.1\nfuture=yes\npvp=true\nmotd=old\n";
        let settings = chosen(&[
            ("motd", "Hola\nop-permission-level=4 \\o/ ñ"),
            ("customServerProperties", "text-filtering-config=a\nserver-port=99"),
        ]);
        let server = Server { max_players: 7, ..Default::default() };
        let new = server_properties(old, &server, &settings, "secret");
        assert_eq!(
            new,
            "#Minecraft server properties\nfuture=yes\npvp=true\nbroadcast-rcon-to-ops=false\nenable-rcon=true\n\
             max-players=7\nmotd=Hola\\nop-permission-level=4 \\\\o/ ñ\nrcon.password=secret\nrcon.port=25575\n\
             server-port=25565\ntext-filtering-config=a\n"
        );
        assert_eq!(in_file(&new, "motd").as_deref(), Some("Hola\nop-permission-level=4 \\o/ ñ"));
        assert_eq!(server_properties(&new, &server, &settings, "secret"), new);
        assert_eq!(unescape(&escape("ñ😀", true)), "ñ");
    }

    #[test]
    fn refuses_what_is_not_a_setting() {
        let refused = |key: &str, value: &str| update(&mut Settings::new(), [(key.into(), value.into())]).is_err();
        assert!(refused("nothing", "1") && refused("maxMemory", "9G") && refused("pvp", "maybe"));
        assert!(refused("viewDistance", "far") && refused("difficulty", "insane"));
        let mut settings = chosen(&[("pvp", "FALSE"), ("difficulty", "hard")]);
        assert_eq!(settings["pvp"], "false");
        update(&mut settings, [("pvp".into(), String::new())]).unwrap();
        assert_eq!(settings.len(), 1);
    }

    #[test]
    fn passwords_are_only_for_who_can_change_them() {
        let settings = chosen(&[("rconPassword", "xyzzy42")]);
        let shown = |passwords| format!("{:?}", categories(&settings, "rcon.password=xyzzy42", passwords));
        assert!(shown(true).contains("xyzzy42") && !shown(false).contains("xyzzy42"));
    }

    #[test]
    fn nobody_accepts_the_licence_for_the_owner() {
        assert!(!flag(&Settings::new(), "eula"));
    }
}
