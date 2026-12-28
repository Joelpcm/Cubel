//! What Minecraft offers.

use crate::{
    accounts::Accounts,
    connect::{Code, Context, Error, Result, Service},
    install,
    meta::LOADERS,
    proto::*,
    rpc::minecraft_service as call,
    servers::Servers,
    versions::{JAVAS, Versions},
};
use axum::Router;
use std::sync::Arc;

struct Minecraft {
    versions: Arc<Versions>,
}

pub fn router(accounts: &Arc<Accounts>, servers: &Arc<Servers>) -> Router {
    Service::new(accounts, Minecraft { versions: servers.installer.versions.clone() })
        .method(call::GetMinecraftVersions, Minecraft::versions)
        .method(call::GetModLoaders, Minecraft::loaders)
        .method(call::GetDockerImages, Minecraft::javas)
        .router()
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

    async fn loaders(self: Arc<Self>, _: Context, _: GetModLoadersRequest) -> Result<GetModLoadersResponse> {
        let loaders = LOADERS.iter().map(|own| ModLoaderInfo {
            name: own.name.into(),
            display_name: own.label.into(),
            description: own.description.into(),
            supports_mods: own.folder == "mods",
            supports_plugins: own.folder == "plugins",
            category: own.category as i32,
            provisionable: install::installs(own.loader),
            loader: own.loader as i32,
            mods_directory: own.folder.into(),
        });
        Ok(GetModLoadersResponse { modloaders: loaders.collect() })
    }

    /// The versions of Java. Without choosing, each server gets the one it needs.
    async fn javas(self: Arc<Self>, _: Context, _: GetDockerImagesRequest) -> Result<GetDockerImagesResponse> {
        let images = JAVAS.iter().rev().map(|java| DockerImage {
            tag: format!("java{java}"),
            display_name: format!("Java {java}"),
            description: install::java_image(*java),
            recommended: false,
        });
        Ok(GetDockerImagesResponse { images: images.collect() })
    }
}
