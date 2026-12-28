//! Mods and plugins of a server: the jars in its folder.

use super::files::explain;
use crate::{
    accounts::{Accounts, time},
    connect::{Code, Context, Error, Result, Service},
    crypto, jar,
    meta::LOADERS,
    proto::*,
    rooted::{Rooted, join},
    rpc::mod_service as call,
    servers::Servers,
    transfers::{Transfers, place},
};
use axum::Router;
use parking_lot::Mutex;
use std::{collections::HashMap, io, sync::Arc};

/// What the name of a jar that the loader must not see ends with.
const OFF: &str = ".disabled";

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
            // The one that was turned off with that name, if any.
            let _ = files.remove(&join(folder, &format!("{}{OFF}", received.name)));
            // Two versions of a mod do not let the server start.
            let about = about.unwrap_or_default();
            let old = mods.iter().filter(|own| {
                own.enabled && own.file_name != received.name && !about.id.is_empty() && own.mod_id == about.id
            });
            let mut superseded = Vec::new();
            for old in old {
                turn(files, folder, &old.file_name, false)?;
                superseded.push(old.file_name.clone());
            }
            Ok(superseded)
        });
        let superseded = added.await?;
        let own = self.one(&request.server_id, id).await?;
        Ok(ImportUploadedModResponse { r#mod: Some(own), message: "mod added".into(), superseded })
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

fn turn(files: &Rooted, folder: &str, name: &str, on: bool) -> Result<()> {
    let new = if on { name.trim_end_matches(OFF).to_owned() } else { format!("{name}{OFF}") };
    files.rename(&join(folder, name), &join(folder, &new)).map_err(explain)
}
