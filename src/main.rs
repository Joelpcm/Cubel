use anyhow::Result;
use cubel::{
    api,
    engine::{self, Engine},
    versions::Versions,
};
use tracing_subscriber::EnvFilter;

/// Only this machine: there are no accounts yet.
const ADDRESS: &str = "127.0.0.1:8080";

#[tokio::main]
async fn main() -> Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let engine = Engine::connect(&engine::default_socket()).await?;
    tracing::info!("using Podman {} without root", engine.version().await?);

    let router = api::router(api::Minecraft { versions: Versions::new()? });
    let listener = tokio::net::TcpListener::bind(ADDRESS).await?;
    tracing::info!("listening on http://{ADDRESS}");
    axum::serve(listener, router).with_graceful_shutdown(async { drop(tokio::signal::ctrl_c().await) }).await?;
    Ok(())
}
