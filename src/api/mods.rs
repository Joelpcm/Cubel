//! Mods and plugins of a server: the jars in its folder.

use super::files::explain;
use crate::{
    accounts::{Accounts, time},
    catalog::{Remote, Search},
    connect::{Code, Context, Error, Result, Service},
    crypto,
    install::{OWN, Sum},
    jar,
    meta::LOADERS,
    packs::outside,
    proto::*,
    rooted::{Rooted, join},
    rpc::mod_service as call,
    servers::Servers,
    transfers::{Transfers, place, plain_name},
};
use axum::Router;
use parking_lot::Mutex;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
    sync::Arc,
};

/// What the name of a jar that the loader must not see ends with.
const OFF: &str = ".disabled";
const PAGE: usize = 20;
const MOST_NEEDED: usize = 50;

/// Reading a jar is slow and they hardly change: by server, name, size and date.
type Known = HashMap<(String, String, u64, i64), jar::About>;

struct Mods {
    servers: Arc<Servers>,
    transfers: Arc<Transfers>,
    known: Arc<Mutex<Known>>,
}

pub fn router(accounts: &Arc<Accounts>, servers: &Arc<Servers>, transfers: &Arc<Transfers>) -> Router {
    let mods = Mods { servers: servers.clone(), transfers: transfers.clone(), known: Arc::default() };
    Service::new(accounts, mods)
        .method(call::ListMods, Mods::list)
        .method(call::GetMod, Mods::get)
        .method(call::ImportUploadedMod, Mods::import)
        .method(call::InstallMod, Mods::install)
        .method(call::SearchMods, Mods::search)
        .method(call::UpdateMod, Mods::update)
        .method(call::DeleteMod, Mods::delete)
        .router()
}

fn missing() -> Error {
    Error::new(Code::NotFound, "there is no such mod")
}

/// The folder where the mods of a server go.
pub fn folder_of(server: &Server) -> Result<&'static str> {
    let loader = LOADERS.iter().find(|own| own.loader == server.mod_loader());
    loader
        .map(|own| own.folder)
        .filter(|folder| !folder.is_empty())
        .ok_or_else(|| Error::new(Code::FailedPrecondition, "this kind of server has no mods or plugins"))
}

fn id_of(name: &str) -> String {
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

impl Mods {
    async fn with<T: Send + 'static>(
        &self,
        id: &str,
        run: impl FnOnce(&Rooted, &str, &[Mod]) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let folder = folder_of(&self.servers.find(id)?.config)?;
        let (files, known, id) = (self.servers.files(id)?, self.known.clone(), id.to_owned());
        let task = tokio::task::spawn_blocking(move || {
            let mods = read(&id, &files, folder, &known).map_err(explain)?;
            run(&files, folder, &mods)
        });
        task.await.map_err(Error::internal)?
    }

    async fn one(&self, server: &str, id: String) -> Result<Mod> {
        self.with(server, move |_, _, mods| mods.iter().find(|own| own.id == id).cloned().ok_or_else(missing)).await
    }

    async fn list(self: Arc<Self>, _: Context, request: ListModsRequest) -> Result<ListModsResponse> {
        Ok(ListModsResponse { mods: self.with(&request.server_id, |_, _, mods| Ok(mods.to_vec())).await? })
    }

    async fn get(self: Arc<Self>, _: Context, request: GetModRequest) -> Result<GetModResponse> {
        Ok(GetModResponse { r#mod: Some(self.one(&request.server_id, request.mod_id).await?) })
    }

    async fn import(
        self: Arc<Self>,
        cx: Context,
        request: ImportUploadedModRequest,
    ) -> Result<ImportUploadedModResponse> {
        folder_of(&self.servers.find(&request.server_id)?.config)?;
        let received = self.transfers.take(&cx.caller()?.user.id, &request.upload_session_id)?;
        if !received.name.to_lowercase().ends_with(".jar") {
            return Err(Error::new(Code::InvalidArgument, "mods and plugins are .jar files"));
        }
        let id = id_of(&received.name);
        let added = self.with(&request.server_id, move |files, folder, mods| {
            let about = std::fs::File::open(&received.path).ok().and_then(|jar| jar::about(io::BufReader::new(jar)));
            place(&received.path, files, &join(folder, &received.name))?;
            supersede(files, folder, mods, &received.name, &about.unwrap_or_default().id)
        });
        let superseded = added.await?;
        let own = self.one(&request.server_id, id).await?;
        Ok(ImportUploadedModResponse { r#mod: Some(own), message: "mod added".into(), superseded })
    }

    async fn search(self: Arc<Self>, _: Context, request: SearchModsRequest) -> Result<SearchModsResponse> {
        let config = self.servers.find(&request.server_id)?.config;
        let search = Search {
            query: &request.query,
            mc_version: &config.mc_version,
            offset: (request.page.max(1) as usize - 1).saturating_mul(PAGE),
            limit: PAGE,
            ..Default::default()
        };
        let catalog = &self.servers.packs.catalog;
        let (mods, total) = catalog.mods(config.mod_loader(), search).await.map_err(outside)?;
        Ok(SearchModsResponse { mods, total })
    }

    /// Install a mod of Modrinth with those that it needs and are not there.
    async fn install(self: Arc<Self>, _: Context, request: InstallModRequest) -> Result<InstallModResponse> {
        let config = self.servers.find(&request.server_id)?.config;
        let (folder, loader) = (folder_of(&config)?, config.mod_loader());
        let files = self.servers.files(&request.server_id)?;
        let catalog = &self.servers.packs.catalog;
        let mut wanted = VecDeque::from([request.mod_id.clone()]);
        let mut seen = HashSet::new();
        let mut chosen: Vec<(String, Remote)> = Vec::new();
        while let Some(id) = wanted.pop_front() {
            if !seen.insert(id.clone()) {
                continue;
            }
            if seen.len() > MOST_NEEDED {
                return Err(Error::new(Code::FailedPrecondition, "it needs too many other mods"));
            }
            let version = if chosen.is_empty() && !request.version_id.is_empty() {
                Some(catalog.version("modrinth", "", &id, &request.version_id).await.map_err(outside)?)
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
        let mut answer = InstallModResponse::default();
        for (index, (_, file)) in chosen.iter().enumerate() {
            let path = join(folder, &file.name);
            // First next to it, to know what it is before the loader sees it.
            let coming = format!("{OWN}/coming.{}.jar", crypto::new_id());
            let sum = Some(Sum::Sha1(&file.sha1));
            let done = self.servers.installer.download(&file.url, sum, &files, &coming, &|_| {}).await;
            done.map_err(outside)?;
            let (name, first) = (file.name.clone(), index == 0);
            let placed = self.with(&request.server_id, move |files, folder, mods| {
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
                    answer.dependencies.push(file.name.clone());
                }
            }
        }
        if let Some((_, file)) = chosen.first() {
            answer.r#mod = Some(self.one(&request.server_id, id_of(&file.name)).await?);
        }
        Ok(answer)
    }

    async fn update(self: Arc<Self>, _: Context, request: UpdateModRequest) -> Result<UpdateModResponse> {
        let id = request.mod_id.clone();
        let changed = self.with(&request.server_id, move |files, folder, mods| {
            let own = mods.iter().find(|own| own.id == id).ok_or_else(missing)?;
            match request.enabled {
                Some(enabled) if enabled != own.enabled => turn(files, folder, &own.file_name, enabled),
                _ => Ok(()),
            }
        });
        changed.await?;
        Ok(UpdateModResponse { r#mod: Some(self.one(&request.server_id, request.mod_id).await?) })
    }

    async fn delete(self: Arc<Self>, _: Context, request: DeleteModRequest) -> Result<DeleteModResponse> {
        let removed = self.with(&request.server_id, move |files, folder, mods| {
            let own = mods.iter().find(|own| own.id == request.mod_id).ok_or_else(missing)?;
            files.remove(&join(folder, &own.file_name)).map_err(explain)
        });
        removed.await?;
        Ok(DeleteModResponse { message: "mod deleted".into() })
    }
}

/// Turn off the other versions of a mod: with two the server does not start.
fn supersede(files: &Rooted, folder: &str, mods: &[Mod], name: &str, id: &str) -> Result<Vec<String>> {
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

fn turn(files: &Rooted, folder: &str, name: &str, on: bool) -> Result<()> {
    let new = if on { name.trim_end_matches(OFF).to_owned() } else { format!("{name}{OFF}") };
    files.rename(&join(folder, name), &join(folder, &new)).map_err(explain)
}
