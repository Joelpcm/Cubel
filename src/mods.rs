//! Mods and plugins of a server: the jars in its folder.

use crate::{
    accounts::time,
    api::explain,
    catalog::Remote,
    connect::{Code, Error, Result},
    crypto,
    install::{OWN, Sum},
    jar,
    meta::LOADERS,
    packs::outside,
    proto::*,
    rooted::{Rooted, join},
    servers::Servers,
    transfers::plain_name,
};
use parking_lot::Mutex;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
};

/// What the name of a jar that the loader must not see ends with.
pub const OFF: &str = ".disabled";
const MOST_NEEDED: usize = 50;

/// Reading a jar is slow and they hardly change: by server, name, size and date.
pub(crate) type Known = HashMap<(String, String, u64, i64), jar::About>;

/// The folder where the mods of a server go.
pub fn folder_of(server: &Server) -> Result<&'static str> {
    let loader = LOADERS.iter().find(|own| own.loader == server.mod_loader());
    loader
        .map(|own| own.folder)
        .filter(|folder| !folder.is_empty())
        .ok_or_else(|| Error::new(Code::FailedPrecondition, "this kind of server has no mods or plugins"))
}

pub fn id_of(name: &str) -> String {
    // The same when it is turned off.
    crypto::sha256_hex(name.strip_suffix(OFF).unwrap_or(name))[..16].to_owned()
}

fn read(server: &str, files: &Rooted, folder: &str, known: &Mutex<Known>) -> io::Result<Vec<Mod>> {
    let entries = match files.entries(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut found = Vec::new();
    for entry in entries {
        let plain = entry.name.strip_suffix(OFF).unwrap_or(&entry.name);
        if !entry.file || !plain.to_lowercase().ends_with(".jar") {
            continue;
        }
        let key = (server.to_owned(), plain.to_owned(), entry.size, entry.modified);
        let about = known.lock().get(&key).cloned();
        let about = match about {
            Some(about) => about,
            None => {
                let jar = files.reader(&join(folder, &entry.name))?;
                let about = jar::about(io::BufReader::new(jar)).unwrap_or_default();
                let mut known = known.lock();
                if known.len() > 20_000 {
                    known.clear();
                }
                known.insert(key, about.clone());
                about
            }
        };
        let display_name = if about.name.is_empty() { plain[..plain.len() - 4].to_owned() } else { about.name };
        found.push(Mod {
            id: id_of(plain),
            server_id: server.to_owned(),
            enabled: plain == entry.name,
            file_name: entry.name,
            display_name,
            version: about.version,
            mod_id: about.id,
            file_size: entry.size as i64,
            uploaded_at: Some(time(entry.modified)),
            updated_at: Some(time(entry.modified)),
            server: None,
        });
    }
    found.sort_by_key(|own| own.display_name.to_lowercase());
    Ok(found)
}

/// Do something with the mods of a server, away from what cannot wait.
pub async fn with<T: Send + 'static>(
    servers: &Servers,
    id: &str,
    run: impl FnOnce(&Rooted, &str, &[Mod]) -> Result<T> + Send + 'static,
) -> Result<T> {
    let folder = folder_of(&servers.find(id)?.config)?;
    let (files, known, id) = (servers.files(id)?, servers.mods.clone(), id.to_owned());
    let task = tokio::task::spawn_blocking(move || {
        let mods = read(&id, &files, folder, &known).map_err(explain)?;
        run(&files, folder, &mods)
    });
    task.await.map_err(Error::internal)?
}

/// What an installation did, by the names of the files.
#[derive(Debug, Default)]
pub struct Added {
    pub file: String,
    pub needed: Vec<String>,
    pub superseded: Vec<String>,
}

/// Install a mod of Modrinth with those that it needs and are not there.
/// Without a version, the newest one. If it has to be a certain mod, nothing
/// is kept unless the file is.
pub async fn install(servers: &Servers, server: &str, id: &str, version: &str, be: Option<&str>) -> Result<Added> {
    let config = servers.find(server)?.config;
    let (folder, loader) = (folder_of(&config)?, config.mod_loader());
    let files = servers.files(server)?;
    let catalog = &servers.packs.catalog;
    let mut wanted = VecDeque::from([id.to_owned()]);
    let mut seen = HashSet::new();
    let mut chosen: Vec<(String, Remote)> = Vec::new();
    while let Some(id) = wanted.pop_front() {
        if !seen.insert(id.clone()) {
            continue;
        }
        if seen.len() > MOST_NEEDED {
            return Err(Error::new(Code::FailedPrecondition, "it needs too many other mods"));
        }
        let version = if chosen.is_empty() && !version.is_empty() {
            Some(catalog.version("modrinth", "", &id, version).await.map_err(outside)?)
        } else {
            catalog.newest_mod(&id, &config.mc_version, loader).await.map_err(outside)?
        };
        let file = version.as_ref().and_then(|version| version.file.clone());
        let (Some(version), Some(file)) = (version, file) else {
            let what = if chosen.is_empty() { "it".to_owned() } else { format!("{id}, which it needs,") };
            let message = format!("{what} has no version for Minecraft {} and this loader", config.mc_version);
            return Err(Error::new(Code::FailedPrecondition, message));
        };
        plain_name(&file.name)?;
        wanted.extend(version.needs);
        seen.insert(version.project);
        chosen.push((id, file));
    }
    let mut answer = Added::default();
    for (index, (_, file)) in chosen.iter().enumerate() {
        let path = join(folder, &file.name);
        // First next to it, to know what it is before the loader sees it.
        let coming = format!("{OWN}/coming.{}.jar", crypto::new_id());
        let sum = Some(Sum::Sha1(&file.sha1));
        let done = servers.installer.download(&file.url, sum, &files, &coming, &|_| {}).await;
        done.map_err(outside)?;
        if let (0, Some(be)) = (index, be) {
            let about =
                files.reader(&coming).ok().map(|jar| jar::provides(io::BufReader::new(jar))).unwrap_or_default();
            if !about.iter().any(|own| own == be) {
                files.remove(&coming).map_err(explain)?;
                return Err(Error::new(Code::FailedPrecondition, format!("{} is not {be}", file.name)));
            }
        }
        let (name, first) = (file.name.clone(), index == 0);
        let placed = with(servers, server, move |files, folder, mods| {
            let about = files.reader(&coming).ok().and_then(|jar| jar::about(io::BufReader::new(jar)));
            let about = about.unwrap_or_default();
            // What it needs may be there already, in the version that somebody chose.
            if !first && mods.iter().any(|own| own.enabled && !about.id.is_empty() && own.mod_id == about.id) {
                files.remove(&coming).map_err(explain)?;
                return Ok(None);
            }
            files.create_folder(folder).map_err(explain)?;
            let _ = files.remove(&path);
            files.rename(&coming, &path).map_err(explain)?;
            supersede(files, folder, mods, &name, &about.id).map(Some)
        });
        if let Some(superseded) = placed.await? {
            answer.superseded.extend(superseded);
            if !first {
                answer.needed.push(file.name.clone());
            }
        }
    }
    answer.file = chosen.into_iter().next().map(|(_, file)| file.name).unwrap_or_default();
    Ok(answer)
}

/// Turn off the other versions of a mod: with two the server does not start.
pub fn supersede(files: &Rooted, folder: &str, mods: &[Mod], name: &str, id: &str) -> Result<Vec<String>> {
    // The one that was turned off with that name, if any.
    let _ = files.remove(&join(folder, &format!("{name}{OFF}")));
    let old = mods.iter().filter(|own| own.enabled && own.file_name != name && !id.is_empty() && own.mod_id == id);
    let mut superseded = Vec::new();
    for old in old {
        turn(files, folder, &old.file_name, false)?;
        superseded.push(old.file_name.clone());
    }
    Ok(superseded)
}

pub fn turn(files: &Rooted, folder: &str, name: &str, on: bool) -> Result<()> {
    let new = if on { name.trim_end_matches(OFF).to_owned() } else { format!("{name}{OFF}") };
    files.rename(&join(folder, name), &join(folder, &new)).map_err(explain)
}
