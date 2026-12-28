//! What can come next in a command, from the help of the game itself. Mods and
//! plugins that add commands to it are there too.

use crate::proto::CommandToken;

/// The question for a command that is being written, and the words that are
/// already whole.
pub fn question(command: &str) -> (String, Vec<&str>) {
    let command = command.trim_start();
    let command = command.strip_prefix('/').unwrap_or(command);
    let end = command.rfind(' ').map_or(0, |at| at + 1);
    let whole: Vec<&str> = command[..end].split_whitespace().collect();
    (format!("help {}", whole.join(" ")).trim_end().to_owned(), whole)
}

/// The parts of `<target> [<reason> ...] (a|b)`, without breaking those that
/// go together.
fn parts(usage: &str) -> Vec<&str> {
    let (mut found, mut depth, mut start) = (Vec::new(), 0usize, 0);
    for (at, c) in usage.char_indices() {
        match c {
            '[' | '(' | '<' => depth += 1,
            ']' | ')' | '>' => depth = depth.saturating_sub(1),
            ' ' if depth == 0 => {
                found.push(&usage[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    found.push(&usage[start..]);
    found.retain(|part| !part.is_empty());
    found
}

/// What could be written after the whole words, beginning as the last one.
pub fn tokens(help: &str, command: &str, inside: &[String]) -> Vec<CommandToken> {
    const MOST: usize = 100;
    let (_, whole) = question(command);
    let last = command.trim_start().trim_start_matches('/').rsplit(' ').next().unwrap_or_default().to_lowercase();
    let mut found: Vec<CommandToken> = Vec::new();
    let mut add = |token: CommandToken| {
        let fits = token.is_argument && !token.is_player || token.text.to_lowercase().starts_with(&last);
        if fits && found.len() < MOST && !found.iter().any(|other| other.text == token.text) {
            found.push(token);
        }
    };
    // The remote console joins the lines, but each one begins the same.
    for line in help.split(['/', '\n']) {
        let parts = parts(line.trim());
        // The game writes the whole words again, with the values they have.
        let Some(mut part) = parts.get(whole.len()).copied() else { continue };
        if !whole.iter().zip(&parts).take(1).all(|(own, other)| own.eq_ignore_ascii_case(other)) {
            continue;
        }
        let is_optional = part.starts_with('[');
        part = part.strip_prefix('[').and_then(|part| part.strip_suffix(']')).unwrap_or(part);
        let choices = part.strip_prefix('(').and_then(|part| part.strip_suffix(')')).unwrap_or(part);
        for choice in choices.split('|').filter(|choice| !["...", "->", ""].contains(choice)) {
            // Such as `[<reason> ...]`.
            let choice = choice.split(' ').next().unwrap_or(choice);
            let is_argument = choice.starts_with('<');
            let one = CommandToken { is_optional, ..Default::default() };
            if is_argument {
                let name = choice.trim_matches(['<', '>']);
                if ["player", "target", "name", "entity", "entities", "victim"].iter().any(|own| name.contains(own)) {
                    for player in inside {
                        add(CommandToken { text: player.clone(), is_player: true, is_argument, ..one.clone() });
                    }
                }
            }
            let is_static = !is_argument && !whole.is_empty();
            add(CommandToken { text: choice.to_owned(), is_argument, is_static, ..one });
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_can_come_next() {
        let inside = ["joel".to_owned(), "ana".to_owned()];
        let texts = |help: &str, command: &str| -> Vec<String> {
            tokens(help, command, &inside).into_iter().map(|token| token.text).collect()
        };
        let all =
            "/advancement (grant|revoke)/ban <targets> [<reason>]/time (add|query|set)/tell -> msg/tp -> teleport";
        assert_eq!(question("/ti").0, "help");
        assert_eq!(texts(all, "/t"), ["time", "tell", "tp"]);
        assert_eq!(question("time se").0, "help time");
        assert_eq!(texts("/time (add|query|set)", "time s"), ["set"]);
        assert_eq!(texts("/ban <targets> [<reason>]", "ban "), ["joel", "ana", "<targets>"]);
        assert_eq!(texts("/ban <targets> [<reason>]", "ban a"), ["ana", "<targets>"]);
        let next = tokens("/ban joel [<reason> ...]", "ban joel ", &inside);
        assert_eq!((next.len(), next[0].text.as_str(), next[0].is_optional), (1, "<reason>", true));
        assert!(texts("Unknown command or insufficient permissions", "nothing ").is_empty());
    }
}
