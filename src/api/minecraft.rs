//! What Minecraft offers.

use crate::{
    accounts::Accounts,
    connect::{Code, Context, Error, Result, Service},
    proto::{GetMinecraftVersionsRequest, GetMinecraftVersionsResponse, MinecraftVersion},
    rpc::minecraft_service as call,
    versions::Versions,
};
use axum::Router;
use std::sync::Arc;

struct Minecraft {
    versions: Versions,
}

pub fn router(accounts: &Arc<Accounts>, versions: Versions) -> Router {
    Service::new(accounts, Minecraft { versions }).method(call::GetMinecraftVersions, Minecraft::versions).router()
}

impl Minecraft {
    async fn versions(
        self: Arc<Self>,
        _: Context,
        _: GetMinecraftVersionsRequest,
    ) -> Result<GetMinecraftVersionsResponse> {
        let manifest = self.versions.manifest().await.map_err(|error| {
            tracing::error!("could not get the versions of Minecraft: {error:#}");
            Error::new(Code::Unavailable, "could not get the versions of Minecraft")
        })?;
        let versions = manifest.versions.iter().map(|version| MinecraftVersion {
            id: version.id.clone(),
            r#type: version.kind.clone(),
            release_time: version.release_time.clone(),
            url: version.url.clone(),
        });
        Ok(GetMinecraftVersionsResponse { versions: versions.collect(), latest: manifest.latest.release.clone() })
    }
}
