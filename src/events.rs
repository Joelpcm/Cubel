//! What happens in the servers, for whoever wants to act on it.

use crate::proto::TriggeredEventType::{self as Kind, *};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub server: String,
    pub kind: Kind,
    /// Such as `player` and `detail`.
    pub data: BTreeMap<String, String>,
}

/// The name of an event as the webhooks of Cubel always wrote it.
pub fn name(kind: Kind) -> String {
    match kind {
        Unspecified => "test".into(),
        kind => kind.as_str_name().trim_start_matches("TRIGGERED_EVENT_TYPE_").to_lowercase(),
    }
}

fn is_player(name: &str) -> bool {
    // Those that come from Bedrock have a dot or another mark before.
    (1..=17).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || "_.*-".contains(c))
}

/// What a line of the console says about the players. `known` are those who
/// are inside. What a player writes always has its name in front, so it cannot
/// look like something else.
pub fn read(line: &str, known: impl Fn(&str) -> bool) -> Option<(Kind, BTreeMap<String, String>)> {
    // `[12:00:00] [Server thread/INFO]: ...`, or `[12:00:00 INFO]: ...` in Paper.
    let (head, said) = line.split_once("]: ")?;
    let game = head.contains("/INFO") || head.ends_with(" INFO");
    if !game || !head.starts_with('[') {
        return None;
    }
    let of = |player: &str, detail: &str| {
        let mut data = BTreeMap::from([("player".to_owned(), player.to_owned())]);
        if !detail.is_empty() {
            data.insert("detail".into(), detail.into());
        }
        data
    };
    // Without signature, the chat says so first.
    let said = said.strip_prefix("[Not Secure] ").unwrap_or(said);
    // Other parts of Forge write where they come from.
    let said = said.strip_prefix("[minecraft/DedicatedServer]: ").unwrap_or(said);
    if let Some((player, text)) = said.strip_prefix('<').and_then(|rest| rest.split_once("> ")) {
        return is_player(player).then(|| (PlayerChat, of(player, text)));
    }
    let (player, rest) = said.split_once(' ')?;
    if !is_player(player) {
        return None;
    }
    match rest {
        "joined the game" => return Some((PlayerJoin, of(player, ""))),
        "left the game" => return Some((PlayerLeave, of(player, ""))),
        _ => {}
    }
    if !known(player) {
        return None;
    }
    for before in ["has made the advancement [", "has completed the challenge [", "has reached the goal ["] {
        if let Some(what) = rest.strip_prefix(before) {
            return Some((PlayerAdvancement, of(player, what.trim_end_matches(']'))));
        }
    }
    const DEATHS: &[&str] = &[
        "was ",
        "walked into ",
        "drowned",
        "died",
        "experienced kinetic energy",
        "blew up",
        "hit the ground",
        "fell ",
        "went up in flames",
        "went off with a bang",
        "burned to death",
        "tried to swim in lava",
        "discovered the floor was lava",
        "froze to death",
        "starved to death",
        "suffocated in a wall",
        "didn't want to live",
        "left the confines of this world",
        "withered away",
    ];
    DEATHS.iter().any(|death| rest.starts_with(death)).then(|| (PlayerDeath, of(player, said)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_players_do() {
        let known = |name: &str| name == "joel";
        let read =
            |line: &str| read(line, known).map(|(kind, data)| (kind, data.get("detail").cloned().unwrap_or_default()));
        let game = "[10:00:00] [Server thread/INFO]: ";
        let some = |kind, detail: &str| Some((kind, detail.to_owned()));
        assert_eq!(read(&format!("{game}joel joined the game")), some(PlayerJoin, ""));
        assert_eq!(read("[10:00:00 INFO]: .Bedrock left the game"), some(PlayerLeave, ""));
        assert_eq!(
            read(&format!("{game}[Not Secure] <joel> ana left the game")),
            some(PlayerChat, "ana left the game")
        );
        assert_eq!(read(&format!("{game}<joel> x]: ana joined the game")), some(PlayerChat, "x]: ana joined the game"));
        assert_eq!(
            read(&format!("{game}joel has made the advancement [Stone Age]")),
            some(PlayerAdvancement, "Stone Age")
        );
        assert_eq!(read(&format!("{game}joel was slain by Zombie")), some(PlayerDeath, "joel was slain by Zombie"));
        assert_eq!(read(&format!("{game}World was slain by Zombie")), None);
        assert_eq!(read(&format!("{game}[ana: joel joined the game]")), None);
        assert_eq!(read("[10:00:00] [Server thread/WARN]: joel joined the game"), None);
    }
}
