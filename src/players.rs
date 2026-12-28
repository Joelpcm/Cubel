//! Who is and was in a server, how they are, and what to do with them.

use crate::{
    connect::{Code, Error, Result},
    proto::{ModLoader, Player, PlayerAction as Action, PlayerStats},
    rooted::Rooted,
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    net::{IpAddr, SocketAddr},
};

const MODES: [&str; 4] = ["survival", "creative", "adventure", "spectator"];
const MOST_TEXT: usize = 200;
/// Before what it is worth, after the name of the player.
const DATA: &str = " has the following entity data: ";

/// Whether it was made by Floodgate for somebody who plays Bedrock.
pub fn is_bedrock(uuid: &str) -> bool {
    uuid.starts_with("00000000-0000-0000-")
}

/// Names end in a command: nothing that could add to it.
pub fn is_name(name: &str) -> bool {
    (1..=32).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || "_.*+-".contains(c))
}

/// What goes before a command, so that plugins such as Essentials, which
/// replace some of them, do not change what it does.
pub fn prefix(loader: ModLoader) -> &'static str {
    match loader {
        ModLoader::Paper | ModLoader::Folia | ModLoader::Purpur => "minecraft:",
        _ => "",
    }
}

/// Read the answer to `list uuids`: `... online: joel (uuid), ana (uuid)`.
pub fn read_list(answer: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for (at, _) in answer.match_indices(" (") {
        let name = answer[..at].rsplit([' ', ',', ':', '\n', ')']).next().unwrap_or_default();
        let uuid = answer[at + 2..].split(')').next().unwrap_or_default();
        if is_name(name) && uuid.len() == 36 && uuid.bytes().all(|byte| byte.is_ascii_hexdigit() || byte == b'-') {
            found.push((name.to_owned(), uuid.to_lowercase()));
        }
    }
    found
}

/// The questions about everybody inside at once, for `read_stats`.
pub const QUESTIONS: [&str; 7] = [
    "execute as @a run data get entity @s Health",
    "execute as @a run data get entity @s foodLevel",
    "execute as @a run data get entity @s XpLevel",
    "execute as @a run data get entity @s playerGameType",
    "execute as @a run data get entity @s Dimension",
    "execute as @a run data get entity @s Pos",
    "execute as @a run attribute @s minecraft:max_health get",
];
/// The last one before 1.21.2.
pub const OLD_QUESTION: &str = "execute as @a run attribute @s minecraft:generic.max_health get";

/// The name that comes last in a text, and where it starts. Teams may write
/// something around it.
fn last_name<'a>(text: &str, names: &'a [String]) -> Option<(&'a str, usize)> {
    let found = names.iter().filter_map(|name| {
        let at = text.rfind(name.as_str())?;
        (text.len() - at - name.len() <= 64).then_some((name.as_str(), at))
    });
    // `joel` is also in `joel2`: the one that ends later, and then the longest.
    found.max_by_key(|(name, at)| (at + name.len(), name.len()))
}

/// Answers come one after another without anything between them.
fn split_data<'a>(answer: &str, names: &'a [String]) -> HashMap<&'a str, String> {
    let mut found = HashMap::new();
    let mut owner: Option<&str> = None;
    let mut rest = answer;
    while let Some(at) = rest.find(DATA) {
        let next = last_name(&rest[..at], names);
        if let Some(owner) = owner {
            found.insert(owner, rest[..next.map_or(at, |(_, start)| start)].to_owned());
        }
        owner = next.map(|(name, _)| name);
        rest = &rest[at + DATA.len()..];
    }
    if let Some(owner) = owner {
        found.insert(owner, rest.to_owned());
    }
    found
}

/// `Value of attribute Max Health for entity joel is 20.0`
fn split_attribute<'a>(answer: &str, names: &'a [String]) -> HashMap<&'a str, f64> {
    let pieces = answer.split(" for entity ").skip(1).filter_map(|piece| {
        let (name, rest) = piece.split_once(" is ")?;
        Some((last_name(name, names)?.0, first_number(rest)?))
    });
    pieces.collect()
}

fn numbers(text: &str) -> impl Iterator<Item = f64> {
    text.split(|c: char| !(c.is_ascii_digit() || "+-.eE".contains(c))).filter_map(|part| part.parse().ok())
}

fn first_number(text: &str) -> Option<f64> {
    numbers(text).next()
}

/// Read the answers to `QUESTIONS`.
pub fn read_stats(names: &[String], answers: &[String]) -> HashMap<String, PlayerStats> {
    let mut data = answers.iter().take(6).map(|answer| split_data(answer, names));
    let mut next = || data.next().unwrap_or_default();
    let (health, food, level, mode, dimension, position) = (next(), next(), next(), next(), next(), next());
    let most = answers.get(6).map(|answer| split_attribute(answer, names)).unwrap_or_default();
    let mut found = HashMap::new();
    for name in names.iter().map(String::as_str) {
        let number = |of: &HashMap<&str, String>| of.get(name).and_then(|text| first_number(text));
        let Some(health) = number(&health) else { continue };
        let place: Vec<f64> = position.get(name).map(|text| numbers(text).take(3).collect()).unwrap_or_default();
        let place = |at: usize| place.get(at).copied().unwrap_or_default();
        let stats = PlayerStats {
            health,
            max_health: most.get(name).copied().unwrap_or_default(),
            food: number(&food).unwrap_or_default() as i32,
            level: number(&level).unwrap_or_default() as i32,
            gamemode: number(&mode).and_then(|mode| MODES.get(mode as usize)).unwrap_or(&"").to_string(),
            dimension: dimension.get(name).and_then(|text| text.split('"').nth(1)).unwrap_or_default().to_owned(),
            x: place(0),
            y: place(1),
            z: place(2),
        };
        found.insert(name.to_owned(), stats);
    }
    found
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Listed {
    uuid: String,
    name: String,
    reason: String,
}

/// Writes down in a player that they are in a list, and why.
type Mark = fn(&mut Player, &str);

/// Those inside, and everybody in the files of the server.
pub fn known(files: &Rooted, level: &str, inside: Vec<Player>) -> Vec<Player> {
    let mut all: BTreeMap<String, Player> =
        inside.into_iter().map(|player| (player.uuid.clone(), Player { online: true, ..player })).collect();
    let marks: [(&str, Mark); 4] = [
        ("usercache.json", |_, _| {}),
        ("ops.json", |player, _| player.operator = true),
        ("whitelist.json", |player, _| player.whitelisted = true),
        ("banned-players.json", |player, reason| {
            player.banned = true;
            player.ban_reason = reason.into();
        }),
    ];
    for (file, mark) in marks {
        let raw = files.read(file, 16 << 20).unwrap_or_default();
        for one in serde_json::from_slice::<Vec<Listed>>(&raw).unwrap_or_default() {
            let uuid = one.uuid.to_lowercase();
            if !one.name.is_empty() && uuid.len() == 36 && uuid.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
                let new = || Player { name: one.name.clone(), uuid: uuid.clone(), ..Default::default() };
                mark(all.entry(uuid.clone()).or_insert_with(new), &one.reason);
            }
        }
    }
    // Minecraft 26.1 moved them.
    let folders = [format!("{level}/players/data"), format!("{level}/playerdata")];
    let folder = folders.into_iter().find(|folder| files.is_folder(folder));
    let mut all: Vec<Player> = all.into_values().collect();
    for player in &mut all {
        let Some(folder) = &folder else { break };
        let path = format!("{folder}/{}.dat", player.uuid);
        let Ok(at) = files.modified(&path) else { continue };
        player.last_seen = Some(crate::accounts::time(at));
        player.bedrock = is_bedrock(&player.uuid);
        if player.stats.is_none() {
            player.stats = files.read(&path, 16 << 20).ok().and_then(|raw| crate::nbt::read(&raw).ok()).map(saved);
        }
    }
    all.sort_by_key(|player| {
        let seen = player.last_seen.as_ref().map_or(0, |at| at.seconds);
        (!player.online, if player.online { 0 } else { -seen }, player.name.to_lowercase())
    });
    all
}

/// How somebody was when their data was last saved.
fn saved(data: Value) -> PlayerStats {
    let number = |key: &str| data[key].as_f64().unwrap_or_default();
    let place = |at: usize| data["Pos"][at].as_f64().unwrap_or_default();
    let dimension = match &data["Dimension"] {
        Value::String(name) => name.clone(),
        Value::Number(old) => match old.as_i64() {
            Some(-1) => "minecraft:the_nether".into(),
            Some(1) => "minecraft:the_end".into(),
            _ => "minecraft:overworld".into(),
        },
        _ => String::new(),
    };
    PlayerStats {
        health: number("Health"),
        food: number("foodLevel") as i32,
        level: number("XpLevel") as i32,
        gamemode: data["playerGameType"].as_u64().and_then(|mode| MODES.get(mode as usize)).unwrap_or(&"").to_string(),
        dimension,
        x: place(0),
        y: place(1),
        z: place(2),
        ..Default::default()
    }
}

/// The command that does something to a player.
pub fn command(loader: ModLoader, action: Action, name: &str, uuid: &str, value: &str) -> Result<String> {
    let wrong = |what: &str| Err(Error::new(Code::InvalidArgument, what));
    let value = value.trim();
    if !is_name(name) {
        return wrong("that is not the name of a player");
    }
    if value.chars().count() > MOST_TEXT || value.chars().any(|c| c.is_control() || c == '§') {
        return wrong("the text must be one line of up to 200 characters");
    }
    // Floodgate keeps the white list of Bedrock, by their real names.
    if is_bedrock(uuid) && matches!(action, Action::WhitelistAdd | Action::WhitelistRemove) {
        let verb = if action == Action::WhitelistAdd { "add" } else { "remove" };
        return Ok(format!("fwhitelist {verb} {}", name.trim_start_matches(['.', '*', '+'])));
    }
    let command = match action {
        Action::Message if value.is_empty() => return wrong("the message is empty"),
        Action::Message => format!("tell {name} {value}"),
        Action::Kick => format!("kick {name} {value}"),
        Action::Ban => format!("ban {name} {value}"),
        Action::Pardon => format!("pardon {name}"),
        Action::Op => format!("op {name}"),
        Action::Deop => format!("deop {name}"),
        Action::WhitelistAdd => format!("whitelist add {name}"),
        Action::WhitelistRemove => format!("whitelist remove {name}"),
        Action::Gamemode if !MODES.contains(&value) => return wrong("there is no such game mode"),
        Action::Gamemode => format!("gamemode {value} {name}"),
        Action::Heal => format!("effect give {name} minecraft:instant_health 1 20"),
        Action::Feed => format!("effect give {name} minecraft:saturation 1 20"),
        Action::Teleport if !is_name(value) => return wrong("choose the player to go to"),
        Action::Teleport => format!("tp {name} {value}"),
        Action::Kill => format!("kill {name}"),
        Action::Unspecified => return wrong("choose what to do"),
    };
    Ok(format!("{}{}", prefix(loader), command.trim_end()))
}

/// Whether an answer says that it did not work.
pub fn failed(answer: &str) -> bool {
    const SIGNS: [&str; 13] = [
        "no player was found",
        "that player does not exist",
        "unknown or incomplete command",
        "unknown command",
        "incorrect argument",
        "nothing changed",
        "could not",
        "is not banned",
        "expected ",
        "no entity was found",
        "target has no",
        "invalid name",
        "player not found",
    ];
    let answer = answer.to_lowercase();
    SIGNS.iter().any(|sign| answer.contains(sign))
}

/// From `joel[/192.168.1.50:51234] logged in with entity id 5 at ...`
pub fn login(line: &str) -> Option<(String, SocketAddr)> {
    let before = line.split_once("] logged in with entity id")?.0;
    let (name, address) = before.rsplit_once("[/")?;
    let name = name.rsplit(' ').next()?;
    // Those of IPv6 come without brackets.
    let (ip, port) = address.rsplit_once(':')?;
    let ip: IpAddr = ip.trim_matches(['[', ']']).split('%').next()?.parse().ok()?;
    is_name(name).then_some((name.to_owned(), SocketAddr::new(ip.to_canonical(), port.parse().ok()?)))
}

/// The milliseconds of each connection to a port, which the system measures
/// all the time: from `ss -Htin`.
pub fn read_pings(said: &str) -> HashMap<SocketAddr, f64> {
    let mut found = HashMap::new();
    let mut current = None;
    for line in said.lines() {
        if !line.starts_with([' ', '\t']) {
            current = line.split_whitespace().rfind(|word| word.contains(':')).and_then(|peer| {
                let (ip, port) = peer.rsplit_once(':')?;
                let ip: IpAddr = ip.trim_matches(['[', ']']).split('%').next()?.parse().ok()?;
                Some(SocketAddr::new(ip.to_canonical(), port.parse().ok()?))
            });
        }
        let round = line.split_whitespace().find_map(|word| word.strip_prefix("rtt:")?.split('/').next()?.parse().ok());
        if let (Some(peer), Some(round)) = (current, round) {
            found.insert(peer, round);
            current = None;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_who_is_inside_and_how() {
        let list = "There are 2 of a max of 20 players online: joel (0B1C7A3E-0000-4000-8000-000000000001), \
                    joel2 (0b1c7a3e-0000-4000-8000-000000000002)";
        let players = read_list(list);
        assert_eq!(players[0], ("joel".into(), "0b1c7a3e-0000-4000-8000-000000000001".into()));
        let names: Vec<String> = players.into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["joel", "joel2"]);
        assert!(read_list("There are 0 of a max of 20 players online: ").is_empty());

        let two = |one: &str, other: &str| {
            format!("joel has the following entity data: {one}[Admin] joel2 has the following entity data: {other}")
        };
        let answers = [
            two("20.0f", "13.5f"),
            // Without anything between them.
            "joel has the following entity data: 20joel2 has the following entity data: 7".to_owned(),
            two("30", "0"),
            two("0", "1"),
            two("\"minecraft:overworld\"", "\"minecraft:the_nether\""),
            two("[1.5d, 64.0d, -20.25d]", "[1.0E-4d, 1.0d, 2.0d]"),
            "Value of attribute Max Health for entity joel is 20.0Value of attribute Max Health for entity [Admin] joel2 is 40.0"
                .to_owned(),
        ];
        let stats = read_stats(&names, &answers);
        let (one, other) = (&stats["joel"], &stats["joel2"]);
        assert_eq!((one.health, one.max_health, one.food, one.level), (20.0, 20.0, 20, 30));
        assert_eq!((one.gamemode.as_str(), one.x, one.y, one.z), ("survival", 1.5, 64.0, -20.25));
        assert_eq!((other.health, other.max_health, other.food), (13.5, 40.0, 7));
        assert_eq!((other.gamemode.as_str(), other.dimension.as_str()), ("creative", "minecraft:the_nether"));
        assert_eq!(other.x, 0.0001);
        assert!(read_stats(&names, &["Unknown command".into()]).is_empty());
    }

    #[test]
    fn commands_cannot_do_something_else() {
        let on = |action, name: &str, value: &str| command(ModLoader::Paper, action, name, "", value);
        assert_eq!(on(Action::Kick, "joel", "").unwrap(), "minecraft:kick joel");
        assert_eq!(on(Action::Gamemode, "joel", "creative").unwrap(), "minecraft:gamemode creative joel");
        assert!(on(Action::Kick, "@a", "").is_err() && on(Action::Kick, "joel", "a\nstop").is_err());
        assert!(on(Action::Teleport, "joel", "@r").is_err() && on(Action::Gamemode, "joel", "god").is_err());
        let bedrock = "00000000-0000-0000-0009-000000000001";
        let added = command(ModLoader::Paper, Action::WhitelistAdd, ".Ana", bedrock, "").unwrap();
        assert_eq!(added, "fwhitelist add Ana");
    }

    #[test]
    fn knows_the_ping_of_each_one() {
        let line =
            "[10:00:00] [Server thread/INFO]: joel[/192.168.1.50:51234] logged in with entity id 5 at (1.0, 2.0)";
        let (name, address) = login(line).unwrap();
        assert_eq!((name.as_str(), address.to_string().as_str()), ("joel", "192.168.1.50:51234"));
        assert_eq!(login(&line.replace("192.168.1.50", "0:0:0:0:0:ffff:c0a8:132")).unwrap().1, address);
        assert!(login("[10:00:00] [Server thread/INFO]: <joel> logged in with entity id").is_none());
        let said = "0 0 [::ffff:192.168.1.2]:25565 [::ffff:192.168.1.50]:51234 \n\t cubic rto:204 rtt:3.5/1.2 mss:1448\n\
                    0 0 192.168.1.2:25565 10.0.0.1:80\n\t cubic\n";
        assert_eq!(read_pings(said), HashMap::from([(address, 3.5)]));
    }
}
