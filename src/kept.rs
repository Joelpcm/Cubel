//! Values that the owner of a server changed in the settings of its mods, to
//! put them back when a new version of the modpack replaces the files.

use crate::{
    connect::{Code, Error, Result},
    leaves::{self, format_of},
    rooted::Rooted,
};
use rusqlite::{Transaction, params};
use std::collections::BTreeMap;

const MOST_FILE: u64 = 2 << 20;
const MOST_KEPT: i64 = 2000;
const MOST_FILES: usize = 10_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    pub file: String,
    pub key: String,
    pub value: String,
}

pub fn list(tx: &Transaction, server: &str) -> rusqlite::Result<Vec<Kept>> {
    tx.prepare("SELECT file, key, value FROM kept_settings WHERE server_id = ?1 ORDER BY file, key")?
        .query_map([server], |row| Ok(Kept { file: row.get(0)?, key: row.get(1)?, value: row.get(2)? }))?
        .collect()
}

pub fn keep(tx: &Transaction, server: &str, kept: &Kept) -> Result<()> {
    let count: i64 =
        tx.query_row("SELECT count(*) FROM kept_settings WHERE server_id = ?1", [server], |row| row.get(0))?;
    if count >= MOST_KEPT {
        return Err(Error::new(Code::ResourceExhausted, "too many settings are kept already"));
    }
    tx.execute(
        "INSERT INTO kept_settings VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (server_id, file, key) DO UPDATE SET value = excluded.value",
        params![server, kept.file, kept.key, kept.value],
    )?;
    Ok(())
}

/// Stop keeping one. The file goes on as it is.
pub fn forget(tx: &Transaction, server: &str, file: &str, key: &str) -> rusqlite::Result<usize> {
    tx.execute("DELETE FROM kept_settings WHERE server_id = ?1 AND file = ?2 AND key = ?3", [server, file, key])
}

/// Whether the settings of a mod are there. The files of the game and of the
/// panel have their own places.
pub fn is_settings(path: &str) -> bool {
    format_of(path).is_some() && path.contains('/') && !path.starts_with('.')
}

/// What changed between two versions of a file.
pub fn edits(path: &str, before: &[u8], after: &[u8]) -> Vec<Kept> {
    let read = |raw| std::str::from_utf8(raw).ok();
    let changed = (|| {
        let format = format_of(path).filter(|_| is_settings(path))?;
        // A file with a mistake is saved as it is, without learning from it.
        leaves::changed(format, read(before)?, read(after)?).ok()
    })();
    let changed = changed.unwrap_or_default().into_iter();
    changed.map(|(key, value)| Kept { file: path.to_owned(), key, value }).collect()
}

fn read(files: &Rooted, path: &str) -> std::io::Result<String> {
    String::from_utf8(files.read(path, MOST_FILE)?)
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "it is not a file of text"))
}

/// The values of a file.
pub fn values(files: &Rooted, path: &str) -> std::io::Result<Vec<Kept>> {
    let wrong = |what: String| std::io::Error::new(std::io::ErrorKind::InvalidInput, what);
    let format = format_of(path).ok_or_else(|| wrong("that kind of file is not supported".into()))?;
    let found = leaves::leaves(format, &read(files, path)?).map_err(|error| wrong(error.to_string()))?;
    Ok(found.into_iter().map(|leaf| Kept { file: path.to_owned(), key: leaf.key, value: leaf.value }).collect())
}

/// Put the values back. Returns how many are in place, and what to tell the
/// owner about the rest.
pub fn apply(files: &Rooted, kept: &[Kept]) -> (usize, Vec<String>) {
    let mut by_file: BTreeMap<&str, Vec<(String, String)>> = BTreeMap::new();
    for one in kept {
        by_file.entry(&one.file).or_default().push((one.key.clone(), one.value.clone()));
    }
    let (mut applied, mut problems) = (0, Vec::new());
    for (path, wanted) in by_file {
        let done = (|| {
            let text = read(files, path)?;
            let format = format_of(path).ok_or_else(|| anyhow::anyhow!("that kind of file is not supported"))?;
            let (new, failed) = leaves::set(format, &text, &wanted)?;
            if new != text {
                files.write(path, new.as_bytes())?;
            }
            anyhow::Ok(failed)
        })();
        match done {
            Ok(failed) => {
                applied += wanted.len() - failed.len();
                problems.extend(failed.into_iter().map(|(key, why)| format!("{path}, {key}: {why}")));
            }
            Err(error) => problems.push(format!("{path}: {error}")),
        }
    }
    (applied, problems)
}

/// The files with settings of a server.
pub fn find(files: &Rooted) -> Vec<String> {
    const OTHER: &[&str] = &[
        "mods",
        "logs",
        "libraries",
        "versions",
        "crash-reports",
        "resourcepacks",
        "shaderpacks",
        "cache",
        "bundler",
        "world",
    ];
    fn look(files: &Rooted, folder: &str, found: &mut Vec<String>) {
        let Ok(entries) = files.entries(folder) else { return };
        // The world of the game.
        if entries.iter().any(|entry| entry.name == "level.dat") {
            return;
        }
        for entry in entries {
            let path = crate::rooted::join(folder, &entry.name);
            if found.len() >= MOST_FILES || entry.name.starts_with('.') || OTHER.contains(&path.as_str()) {
                continue;
            }
            if entry.folder {
                look(files, &path, found);
            } else if entry.file && entry.size <= MOST_FILE && is_settings(&path) {
                found.push(path);
            }
        }
    }
    let mut found = Vec::new();
    look(files, "", &mut found);
    found
}
