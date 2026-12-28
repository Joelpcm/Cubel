//! The values inside settings files, each with its place in the text, so that
//! one can change without touching the rest: neither comments nor order.
//!
//! A value is kept as it is written. Lists count as one value.

use anyhow::{Result, bail, ensure};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Toml,
    Json,
    Yaml,
    Properties,
    /// That of old Forge: `category { S:name=value }`.
    Cfg,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Leaf {
    /// Such as `server.limits.max`. The parts with dots go in quotes.
    pub key: String,
    pub value: String,
    at: Range<usize>,
}

pub fn format_of(path: &str) -> Option<Format> {
    Some(match path.rsplit_once('.')?.1.to_lowercase().as_str() {
        "toml" => Format::Toml,
        "json" | "json5" | "jsonc" => Format::Json,
        "yml" | "yaml" => Format::Yaml,
        "properties" => Format::Properties,
        "cfg" => Format::Cfg,
        _ => return None,
    })
}

pub fn leaves(format: Format, text: &str) -> Result<Vec<Leaf>> {
    let mut out = Out { text, found: Vec::new() };
    match format {
        Format::Toml => {
            let document = toml_edit::Document::parse(text)?;
            toml(document.as_table(), &mut Vec::new(), &mut out);
        }
        Format::Json => {
            let mut json = Json { text, at: 0 };
            json.blank()?;
            ensure!(json.peek() == Some(b'{'), "it is not a list of settings");
            json.object(&mut Vec::new(), &mut out)?;
            json.blank()?;
            ensure!(json.at == text.len(), "it goes on after its end");
        }
        Format::Yaml => yaml(text, &mut out)?,
        Format::Properties => {
            for (at, line) in lines(text) {
                let start = line.len() - line.trim_start().len();
                let body = line.trim();
                if body.is_empty() || body.starts_with(['#', '!']) {
                    continue;
                }
                ensure!(!body.ends_with('\\'), "values of several lines are not supported");
                if let Some(split) = body.find(['=', ':']) {
                    let value = &body[split + 1..];
                    let from = at + start + split + 1 + (value.len() - value.trim_start().len());
                    out.add(&[body[..split].trim_end().to_owned()], from..at + start + body.len());
                }
            }
        }
        Format::Cfg => cfg(text, &mut out)?,
    }
    Ok(out.found)
}

/// Write some values. Returns the new text, and those that could not be
/// written with the reason.
pub fn set(format: Format, text: &str, wanted: &[(String, String)]) -> Result<(String, Vec<(String, String)>)> {
    let mut text = text.to_owned();
    let mut failed = Vec::new();
    for (key, value) in wanted {
        let before = leaves(format, &text)?;
        let Some(leaf) = before.iter().find(|leaf| leaf.key == *key) else {
            failed.push((key.clone(), "it no longer exists".to_owned()));
            continue;
        };
        if leaf.value == *value {
            continue;
        }
        let mut new = text.clone();
        new.replace_range(leaf.at.clone(), value);
        // Nothing but that value may change, whatever it says.
        let fits = leaves(format, &new).is_ok_and(|after| {
            after.len() == before.len()
                && after.iter().zip(&before).all(|(new, old)| {
                    new.key == old.key && new.value == if old.key == *key { value } else { &old.value }.as_str()
                })
        });
        if fits {
            text = new;
        } else {
            failed.push((key.clone(), "that value is not valid there".to_owned()));
        }
    }
    Ok((text, failed))
}

/// The values of `after` that `before` had different.
pub fn changed(format: Format, before: &str, after: &str) -> Result<Vec<(String, String)>> {
    let before = leaves(format, before)?;
    let changed = leaves(format, after)?.into_iter().filter(|new| {
        let old = before.iter().find(|old| old.key == new.key);
        old.is_some_and(|old| old.value != new.value)
    });
    Ok(changed.map(|leaf| (leaf.key, leaf.value)).collect())
}

struct Out<'a> {
    text: &'a str,
    found: Vec<Leaf>,
}

impl Out<'_> {
    fn add(&mut self, path: &[String], at: Range<usize>) {
        let parts: Vec<_> = path
            .iter()
            .map(|part| if part.is_empty() || part.contains(['.', '"']) { format!("{part:?}") } else { part.clone() })
            .collect();
        self.found.push(Leaf { key: parts.join("."), value: self.text[at.clone()].to_owned(), at });
    }
}

/// Each line without its end, and where it begins.
fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut at = 0;
    text.split_inclusive('\n').map(move |line| {
        let start = at;
        at += line.len();
        (start, line.trim_end_matches(['\n', '\r']))
    })
}

fn toml(table: &dyn toml_edit::TableLike, path: &mut Vec<String>, out: &mut Out) {
    for (key, item) in table.iter() {
        path.push(key.to_owned());
        if let Some(array) = item.as_array_of_tables() {
            for (index, table) in array.iter().enumerate() {
                path.push(index.to_string());
                toml(table, path, out);
                path.pop();
            }
        } else if let Some(table) = item.as_table_like() {
            toml(table, path, out);
        } else if let Some(at) = item.span() {
            out.add(path, at);
        }
        path.pop();
    }
}

/// Also with comments, names without quotes and commas at the end, which
/// many mods write.
struct Json<'a> {
    text: &'a str,
    at: usize,
}

impl Json<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    /// Skip blanks and comments.
    fn blank(&mut self) -> Result<()> {
        loop {
            let rest = &self.text[self.at..];
            let trimmed = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
            self.at += rest.len() - trimmed.len();
            if trimmed.starts_with("//") {
                self.at += trimmed.find('\n').unwrap_or(trimmed.len());
            } else if trimmed.starts_with("/*") {
                let end = trimmed.find("*/");
                self.at += end.map(|end| end + 2).ok_or_else(|| anyhow::anyhow!("a comment does not end"))?;
            } else {
                return Ok(());
            }
        }
    }

    fn string(&mut self) -> Result<String> {
        let quote = self.peek();
        let from = self.at + 1;
        self.at = from;
        while let Some(byte) = self.peek() {
            self.at += 1;
            if Some(byte) == quote {
                return Ok(self.text[from..self.at - 1].to_owned());
            }
            if byte == b'\\' {
                self.at += 1;
            }
        }
        bail!("a text does not end")
    }

    fn word(&mut self) -> Result<String> {
        let rest = &self.text[self.at..];
        let end = rest.find(|c: char| c.is_whitespace() || ",:{}[]\"'/".contains(c)).unwrap_or(rest.len());
        ensure!(end > 0, "something is out of place");
        self.at += end;
        Ok(rest[..end].to_owned())
    }

    fn object(&mut self, path: &mut Vec<String>, out: &mut Out) -> Result<()> {
        ensure!(path.len() < 64, "it is too deep");
        self.at += 1;
        loop {
            self.blank()?;
            match self.peek() {
                Some(b'}') => {
                    self.at += 1;
                    return Ok(());
                }
                Some(b'"' | b'\'') => path.push(self.string()?),
                _ => path.push(self.word()?),
            }
            self.blank()?;
            ensure!(self.peek() == Some(b':'), "a name has no value");
            self.at += 1;
            self.blank()?;
            if self.peek() == Some(b'{') {
                self.object(path, out)?;
            } else {
                let from = self.at;
                self.skip(0)?;
                out.add(path, from..self.at);
            }
            path.pop();
            self.blank()?;
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b'}') => {}
                _ => bail!("a comma is missing"),
            }
        }
    }

    /// Any value, without looking inside.
    fn skip(&mut self, depth: usize) -> Result<()> {
        ensure!(depth < 64, "it is too deep");
        let close = match self.peek() {
            Some(b'[') => b']',
            Some(b'{') => b'}',
            Some(b'"' | b'\'') => return self.string().map(drop),
            _ => return self.word().map(drop),
        };
        self.at += 1;
        loop {
            self.blank()?;
            match self.peek() {
                Some(byte) if byte == close => {
                    self.at += 1;
                    return Ok(());
                }
                Some(b',' | b':') => self.at += 1,
                Some(_) => self.skip(depth + 1)?,
                None => bail!("a list does not end"),
            }
        }
    }
}

/// Where a value of one line ends, before its comment.
fn yaml_end(value: &str) -> Result<usize> {
    let mut quote = None;
    let mut open = 0;
    let mut last = ' ';
    let mut end = value.len();
    for (at, c) in value.char_indices() {
        match (quote, c) {
            (Some('"'), _) if last == '\\' => {
                last = ' ';
                continue;
            }
            (Some(q), _) => {
                if c == q {
                    quote = None;
                }
                last = c;
                continue;
            }
            (None, '"' | '\'') if at == 0 || open > 0 => quote = Some(c),
            (None, '[' | '{') if at == 0 || open > 0 => open += 1,
            (None, ']' | '}') if open > 0 => open -= 1,
            (None, '#') if last.is_whitespace() => {
                end = at;
                break;
            }
            _ => {}
        }
        last = c;
    }
    ensure!(quote.is_none() && open == 0, "values of several lines are not supported");
    Ok(value[..end].trim_end().len())
}

fn yaml(text: &str, out: &mut Out) -> Result<()> {
    let all: Vec<_> = lines(text).collect();
    let indent = |line: &str| line.len() - line.trim_start_matches(' ').len();
    let empty = |line: &str| line.trim().is_empty() || line.trim_start().starts_with('#');
    // The names above, each with its indentation.
    let mut above: Vec<(usize, String)> = Vec::new();
    let mut index = 0;
    while index < all.len() {
        let (at, line) = all[index];
        index += 1;
        if empty(line) || matches!(line.trim_end(), "---" | "...") || line.starts_with('%') {
            continue;
        }
        let deep = indent(line);
        let body = &line[deep..];
        ensure!(!body.starts_with('\t'), "it is indented with tabs");
        ensure!(!body.starts_with("- ") && body != "-", "a list out of place");
        let split = match body.chars().next() {
            Some(quote @ ('"' | '\'')) => {
                let end = body[1..].find(quote).map(|end| end + 2);
                end.filter(|end| body[*end..].starts_with(':'))
            }
            _ => body.find(": ").or_else(|| body.trim_end().strip_suffix(':').map(str::len)),
        };
        let Some(split) = split else { bail!("the line {index} is not a setting") };
        let name = body[..split].trim_matches(['"', '\'']).to_owned();
        above.retain(|(own, _)| *own < deep);
        above.push((deep, name));
        let path: Vec<_> = above.iter().map(|(_, name)| name.clone()).collect();

        let rest = &body[split + 1..];
        let value = rest.trim_start();
        let from = at + deep + split + 1 + (rest.len() - value.len());
        let long = yaml_end(value)?;
        let next = all[index..].iter().position(|(_, line)| !empty(line)).map(|next| index + next);
        let block = value.starts_with(['|', '>']);
        let list = long == 0
            && next.is_some_and(|next| {
                let line = all[next].1;
                indent(line) >= deep && (line.trim_start().starts_with("- ") || line.trim() == "-")
            });
        if block || list {
            // Everything under it, until something as shallow as its name.
            let mut end = if block { from + value.len() } else { from + long };
            while index < all.len() {
                let (at, line) = all[index];
                let own = indent(line);
                if !line.trim().is_empty() {
                    if own < deep || (own == deep && !(list && line.trim_start().starts_with('-'))) {
                        break;
                    }
                    end = at + line.len();
                }
                index += 1;
            }
            out.add(&path, from..end);
        } else if long > 0 || next.is_none_or(|next| indent(all[next].1) <= deep) {
            // A text may go on in the lines below.
            let goes_on = long > 0 && next.is_some_and(|next| indent(all[next].1) > deep);
            ensure!(!goes_on, "values of several lines are not supported");
            out.add(&path, from..from + long);
        }
    }
    Ok(())
}

fn cfg(text: &str, out: &mut Out) -> Result<()> {
    let mut path: Vec<String> = Vec::new();
    let mut list: Option<usize> = None;
    for (at, line) in lines(text) {
        let start = at + line.len() - line.trim_start().len();
        let body = line.trim();
        if let Some(from) = list {
            if body == ">" {
                out.add(&path, from..start + 1);
                path.pop();
                list = None;
            }
            continue;
        }
        if body.is_empty() || body.starts_with(['#', '~']) {
            continue;
        }
        if body == "}" {
            ensure!(path.pop().is_some(), "a category closes twice");
        } else if let Some(name) = body.strip_suffix('{') {
            path.push(name.trim().trim_matches('"').to_owned());
        } else if let Some(split) = body.find('=') {
            path.push(body[..split].trim().to_owned());
            out.add(&path, start + split + 1..start + body.len());
            path.pop();
        } else if let Some(name) = body.strip_suffix('<') {
            path.push(name.trim().to_owned());
            list = Some(start + body.len() - 1);
        } else {
            bail!("there is a line that is not a setting: {body}");
        }
    }
    ensure!(path.is_empty() && list.is_none(), "a category does not end");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Change some values, and see that only they changed.
    fn check(format: Format, text: &str, edits: &[(&str, &str, &str)]) {
        for (key, old, new) in edits {
            let found = leaves(format, text).unwrap();
            let leaf = found.iter().find(|leaf| leaf.key == *key).unwrap_or_else(|| panic!("no {key} in {found:#?}"));
            assert_eq!(leaf.value, *old, "{key}");
            let (after, failed) = set(format, text, &[(key.to_string(), new.to_string())]).unwrap();
            assert!(failed.is_empty(), "{failed:?}");
            assert_eq!(after.len(), text.len() + new.len() - old.len());
            assert_eq!(changed(format, text, &after).unwrap(), [(key.to_string(), new.to_string())]);
        }
    }

    #[test]
    fn each_format() {
        check(
            Format::Toml,
            "# top\na = 1 # one\n[server.\"x.y\"]\n  list = [1,\n 2]\nname = \"b # c\"\n[[rule]]\nid=1\n[[rule]]\nid=2\n",
            &[
                ("a", "1", "22"),
                ("server.\"x.y\".list", "[1,\n 2]", "[]"),
                ("rule.1.id", "2", "'z'"),
                ("server.\"x.y\".name", "\"b # c\"", "true"),
            ],
        );
        check(
            Format::Json,
            "{ // hi\n \"a\": {\"b\": 1.5, c: 'x//y'}, /* , */ \"d\": [1, {\"e\": 2}], \"f\": \"q\\\"}\", }\n",
            &[
                ("a.b", "1.5", "2"),
                ("a.c", "'x//y'", "null"),
                ("d", "[1, {\"e\": 2}]", "[]"),
                ("f", "\"q\\\"}\"", "\"\""),
            ],
        );
        check(
            Format::Yaml,
            "a: 1 # one\nb:\n  c: 'x # y'\n  d:\n  - 1\n  - 2\n  e: |\n    text\n    more\n  f: [1, 2]\ng:\nh: http://a:80/#b\n",
            &[
                ("a", "1", "2"),
                ("b.c", "'x # y'", "z"),
                ("b.e", "|\n    text\n    more", "none"),
                ("b.f", "[1, 2]", "[]"),
                ("h", "http://a:80/#b", "x"),
            ],
        );
        check(
            Format::Properties,
            "#c\r\nmotd = a=b\r\npvp=true\r\nempty=\r\n",
            &[("motd", "a=b", "c"), ("pvp", "true", "false"), ("empty", "", "x")],
        );
        check(
            Format::Cfg,
            "# c\n\"my mod\" {\n    B:on=true\n    S:list <\n        a\n        b\n     >\n    sub {\n        I:n=3\n    }\n}\n",
            &[
                ("my mod.B:on", "true", "false"),
                ("my mod.sub.I:n", "3", "44"),
                ("my mod.S:list", "<\n        a\n        b\n     >", "<\n >"),
            ],
        );
    }

    #[test]
    fn a_value_cannot_become_another_setting() {
        for (format, text, value) in [
            (Format::Toml, "a = 1\n", "1\nb = 2"),
            (Format::Json, "{\"a\": 1}", "1, \"b\": 2"),
            (Format::Yaml, "a: 1\n", "1\nb: 2"),
            (Format::Properties, "a=1\n", "1\nb=2"),
            (Format::Cfg, "x {\nI:a=1\n}\n", "1\n}\ny {"),
            (Format::Toml, "a = 1\n", "not toml"),
        ] {
            let key = if format == Format::Cfg { "x.I:a" } else { "a" };
            let (after, failed) = set(format, text, &[(key.into(), value.into())]).unwrap();
            assert_eq!((after.as_str(), failed.len()), (text, 1), "{format:?}");
        }
        let (_, failed) = set(Format::Toml, "a = 1\n", &[("gone".into(), "1".into())]).unwrap();
        assert_eq!(failed[0].0, "gone");
    }
}
