//! Modpacks to choose from.

use crate::{
    accounts::Accounts,
    catalog::{Search, Version, loader_name},
    connect::{Code, Context, Error, Result, Service},
    db::now,
    packs::outside,
    proto,
    proto::*,
    rpc::modpack_service as call,
    servers::Servers,
    transfers::Transfers,
};
use axum::Router;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

const PAGE: i32 = 20;

struct Modpacks {
    accounts: Arc<Accounts>,
    servers: Arc<Servers>,
    transfers: Arc<Transfers>,
}

pub fn router(accounts: &Arc<Accounts>, servers: &Arc<Servers>, transfers: &Arc<Transfers>) -> Router {
    let api = Modpacks { accounts: accounts.clone(), servers: servers.clone(), transfers: transfers.clone() };
    Service::new(accounts, api)
        .method(call::SearchModpacks, Modpacks::search)
        .method(call::GetModpack, Modpacks::get)
        .method(call::GetModpackByUrl, Modpacks::at)
        .method(call::ImportUploadedModpack, Modpacks::import)
        .method(call::DeleteModpack, Modpacks::delete)
        .method(call::ToggleFavorite, Modpacks::toggle)
        .method(call::ListFavorites, Modpacks::favorites)
        .method(call::GetIndexerStatus, Modpacks::status)
        .method(call::GetModpackConfig, Modpacks::config)
        .method(call::GetModpackVersions, Modpacks::versions)
        .router()
}

impl Modpacks {
    fn marked(&self, cx: &Context) -> Result<HashSet<String>> {
        let user = &cx.caller()?.user.id;
        self.accounts.db.with(|tx| {
            let mut found = tx.prepare("SELECT pack_id FROM favorites WHERE user_id = ?1")?;
            Ok(found.query_map([user], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
        })
    }

    fn mark(&self, cx: &Context, packs: &mut [IndexedModpack]) -> Result<()> {
        let marked = self.marked(cx)?;
        for pack in packs {
            pack.is_favorited = marked.contains(&pack.id);
        }
        Ok(())
    }

    async fn find(&self, id: &str) -> Result<IndexedModpack> {
        self.servers.packs.find(id).await.map_err(outside)
    }

    async fn search(self: Arc<Self>, cx: Context, request: SearchModpacksRequest) -> Result<SearchModpacksResponse> {
        let size = if request.page_size > 0 { request.page_size.min(50) } else { PAGE };
        let page = request.page.max(1);
        let packs = &self.servers.packs;
        let (mut found, total) = if request.indexer == "upload" {
            let query = request.query.to_lowercase();
            let mut all = packs.uploaded()?;
            all.retain(|pack| {
                pack.name.to_lowercase().contains(&query)
                    && (request.game_version.is_empty() || pack.mc_version == request.game_version)
                    && (request.mod_loader.is_empty() || pack.mod_loaders.contains(&request.mod_loader.to_lowercase()))
            });
            let total = all.len() as i32;
            let first = (page as usize - 1).saturating_mul(size as usize);
            (all.into_iter().skip(first).take(size as usize).collect(), total)
        } else {
            let search = Search {
                query: &request.query,
                mc_version: &request.game_version,
                loader: &request.mod_loader,
                offset: (page as usize - 1).saturating_mul(size as usize),
                limit: size as usize,
            };
            packs.catalog.packs(&request.indexer, &packs.key()?, search).await.map_err(outside)?
        };
        self.mark(&cx, &mut found)?;
        Ok(SearchModpacksResponse { modpacks: found, total, page, page_size: size })
    }

    async fn get(self: Arc<Self>, cx: Context, request: GetModpackRequest) -> Result<GetModpackResponse> {
        let mut own = [self.find(&request.id).await?];
        self.mark(&cx, &mut own)?;
        Ok(GetModpackResponse { modpack: own.into_iter().next() })
    }

    async fn at(self: Arc<Self>, cx: Context, request: GetModpackByUrlRequest) -> Result<GetModpackByUrlResponse> {
        let packs = &self.servers.packs;
        let mut own = [packs.catalog.pack_at(&packs.key()?, &request.url).await.map_err(outside)?];
        self.mark(&cx, &mut own)?;
        Ok(GetModpackByUrlResponse { modpack: own.into_iter().next() })
    }

    async fn import(
        self: Arc<Self>,
        cx: Context,
        request: ImportUploadedModpackRequest,
    ) -> Result<ImportUploadedModpackResponse> {
        let received = self.transfers.take(&cx.caller()?.user.id, &request.upload_session_id)?;
        let packs = self.servers.packs.clone();
        let added = tokio::task::spawn_blocking(move || packs.add(&received.path, &request.name, &request.description));
        let pack = added.await.map_err(Error::internal)?.map_err(outside)?;
        Ok(ImportUploadedModpackResponse { modpack: Some(pack), message: "modpack added".into() })
    }

    async fn delete(self: Arc<Self>, _: Context, request: DeleteModpackRequest) -> Result<DeleteModpackResponse> {
        self.servers.packs.remove(&request.id).map_err(outside)?;
        Ok(DeleteModpackResponse { message: "modpack deleted".into() })
    }

    async fn toggle(self: Arc<Self>, cx: Context, request: ToggleFavoriteRequest) -> Result<ToggleFavoriteResponse> {
        let user = cx.caller()?.user.id.clone();
        let removed = self
            .accounts
            .db
            .with(|tx| tx.execute("DELETE FROM favorites WHERE user_id = ?1 AND pack_id = ?2", [&user, &request.id]))?;
        if removed == 0 {
            // Kept whole, to show them all without asking for each one.
            let mut own = self.find(&request.id).await?;
            own.description.clear();
            own.updated_at = Some(crate::accounts::time(now()));
            let data = serde_json::to_string(&own).map_err(Error::internal)?;
            self.accounts.db.with(|tx| {
                // Visitors without an account have nowhere to keep it.
                let known: bool =
                    tx.query_row("SELECT EXISTS (SELECT 1 FROM users WHERE id = ?1)", [&user], |row| row.get(0))?;
                if !known {
                    return Err(Error::new(Code::PermissionDenied, "sign in to keep favorites"));
                }
                tx.execute("INSERT OR REPLACE INTO favorites VALUES (?1, ?2, ?3)", [&user, &own.id, &data])?;
                Ok(())
            })?;
        }
        Ok(ToggleFavoriteResponse { is_favorited: removed == 0, message: String::new() })
    }

    async fn favorites(self: Arc<Self>, cx: Context, _: ListFavoritesRequest) -> Result<ListFavoritesResponse> {
        let user = &cx.caller()?.user.id;
        let all: Vec<String> = self.accounts.db.with(|tx| {
            let mut found = tx.prepare("SELECT data FROM favorites WHERE user_id = ?1 ORDER BY rowid DESC")?;
            found.query_map([user], |row| row.get(0))?.collect::<rusqlite::Result<_>>()
        })?;
        let modpacks = all.iter().filter_map(|data| serde_json::from_str(data).ok()).map(|mut own: IndexedModpack| {
            own.is_favorited = true;
            own
        });
        Ok(ListFavoritesResponse { modpacks: modpacks.collect() })
    }

    async fn status(self: Arc<Self>, _: Context, _: GetIndexerStatusRequest) -> Result<GetIndexerStatusResponse> {
        let packs = &self.servers.packs;
        let uploaded = packs.uploaded()?.len() as i32;
        let available = [("modrinth", true), ("curseforge", !packs.key()?.is_empty()), ("upload", uploaded > 0)];
        Ok(GetIndexerStatusResponse {
            indexers_available: available.into_iter().map(|(name, there)| (name.to_owned(), there)).collect(),
            total_modpacks: uploaded,
            modpacks_by_indexer: HashMap::from([("upload".to_owned(), uploaded)]),
        })
    }

    /// What the form of a new server begins with.
    async fn config(self: Arc<Self>, _: Context, request: GetModpackConfigRequest) -> Result<GetModpackConfigResponse> {
        let own = self.find(&request.id).await?;
        let version = self.servers.packs.choose(&request.id, "").await.map_err(outside)?;
        let loader = version.loaders.first().map(|loader| loader_name(*loader)).unwrap_or_default();
        let config = [
            ("name", own.name),
            ("description", own.summary),
            ("mod_loader", loader),
            ("mc_version", version.mc_versions.first().cloned().unwrap_or_default()),
            ("modpack_version_id", version.id),
            ("memory", "6144".to_owned()),
        ];
        let config = config.into_iter().map(|(name, value)| (name.to_owned(), value)).collect();
        Ok(GetModpackConfigResponse { config })
    }

    async fn versions(
        self: Arc<Self>,
        _: Context,
        request: GetModpackVersionsRequest,
    ) -> Result<GetModpackVersionsResponse> {
        let loader = crate::catalog::loader_of(&request.mod_loader);
        let mut all = self.servers.packs.versions(&request.id).await.map_err(outside)?;
        all.retain(|own: &Version| {
            (request.game_version.is_empty() || own.mc_versions.contains(&request.game_version))
                && loader.is_none_or(|loader| own.loaders.contains(&loader))
        });
        let versions = all.into_iter().enumerate().map(|(index, own)| proto::Version {
            id: own.id,
            display_name: own.name,
            release_type: own.kind as i32,
            file_date: own.date,
            sort_index: index as i32,
            version_number: own.number,
        });
        Ok(GetModpackVersionsResponse { versions: versions.collect() })
    }
}
