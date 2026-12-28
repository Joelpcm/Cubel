//! Services of the API.

use crate::{
    connect::{self, Code, Error, Result, Service},
    proto::{GetMinecraftVersionsRequest, GetMinecraftVersionsResponse, MinecraftVersion},
    versions::Versions,
};
use std::sync::Arc;

pub struct Minecraft {
    pub versions: Versions,
}

impl Minecraft {
    async fn versions(self: Arc<Self>, _: GetMinecraftVersionsRequest) -> Result<GetMinecraftVersionsResponse> {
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

pub fn router(minecraft: Minecraft) -> axum::Router {
    let minecraft = Service::new("MinecraftService", minecraft).method("GetMinecraftVersions", Minecraft::versions);
    connect::api([minecraft.router()])
}
