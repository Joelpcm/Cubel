//! The mods and plugins of a server, for the web.

use super::files::explain;
use crate::{
    accounts::Accounts,
    catalog::Search,
    connect::{Code, Context, Error, Result, Service},
    doctor, jar,
    mods::{self, folder_of, id_of, supersede, turn},
    packs::outside,
    proto::*,
    rooted::{Rooted, join},
    rpc::mod_service as call,
    servers::Servers,
    transfers::{Transfers, place},
};
use axum::Router;
use std::{io, sync::Arc};

const PAGE: usize = 20;

struct Mods {
    servers: Arc<Servers>,
    transfers: Arc<Transfers>,
}

pub fn router(accounts: &Arc<Accounts>, servers: &Arc<Servers>, transfers: &Arc<Transfers>) -> Router {
    let mods = Mods { servers: servers.clone(), transfers: transfers.clone() };
    Service::new(accounts, mods)
        .method(call::ListMods, Mods::list)
        .method(call::GetMod, Mods::get)
        .method(call::ImportUploadedMod, Mods::import)
        .method(call::InstallMod, Mods::install)
        .method(call::SearchMods, Mods::search)
        .method(call::UpdateMod, Mods::update)
        .method(call::DeleteMod, Mods::delete)
        .method(call::UndoRepair, Mods::undo)
        .router()
}

fn missing() -> Error {
    Error::new(Code::NotFound, "there is no such mod")
}

impl Mods {
    async fn with<T: Send + 'static>(
        &self,
        id: &str,
        run: impl FnOnce(&Rooted, &str, &[Mod]) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        mods::with(&self.servers, id, run).await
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

    async fn install(self: Arc<Self>, _: Context, request: InstallModRequest) -> Result<InstallModResponse> {
        let server = &request.server_id;
        let done = mods::install(&self.servers, server, &request.mod_id, &request.version_id, None).await?;
        let own = self.one(server, id_of(&done.file)).await?;
        Ok(InstallModResponse { r#mod: Some(own), dependencies: done.needed, superseded: done.superseded })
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

    async fn undo(self: Arc<Self>, _: Context, request: UndoRepairRequest) -> Result<UndoRepairResponse> {
        self.servers.find(&request.server_id)?;
        Ok(UndoRepairResponse { undone: doctor::undo(&self.servers, &request.server_id).await? })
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
