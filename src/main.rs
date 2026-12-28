use anyhow::{Context, Result};
use cubel::{
    accounts::Accounts,
    api,
    config::Config,
    db::Db,
    engine::{self, Engine, Podman},
    install::Installer,
    servers::Servers,
    transfers::Transfers,
    versions::Versions,
};
use std::{net::SocketAddr, os::unix::fs::DirBuilderExt, sync::Arc};
use tokio::signal::unix::{SignalKind, signal};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
    let config = Config::from_env()?;

    let podman = Podman::connect(&engine::default_socket()).await?;
    tracing::info!("using Podman {} without root", podman.version().await?);

    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&config.data_dir)
        .with_context(|| format!("could not create {}", config.data_dir.display()))?;
    // Not the name of the versions in Go, which cannot be read as it is.
    let db = Db::open(&config.data_dir.join("panel.db"))?;
    let accounts = Accounts::new(db, config.accounts, config.oidc, config.trust_proxy)?;
    let key = config.data_dir.join("recovery.key");
    accounts.write_recovery_key(&key)?;
    accounts.announce_setup()?;
    tracing::info!("if nobody can sign in, use the key in {}", key.display());

    let engine: Arc<dyn Engine> = Arc::new(podman);
    let installer = Installer::new(engine.clone(), Arc::new(Versions::new()?))?;
    let servers = Servers::new(accounts.clone(), engine, installer, config.data_dir.join("servers"));
    let transfers = Transfers::new(accounts.clone(), config.data_dir.join("transfers"))?;
    let router = api::router(&accounts, &servers, &transfers);
    servers.resume().await?;
    let listener = tokio::net::TcpListener::bind(config.listen).await?;
    tracing::info!("listening on http://{}", config.listen);
    let mut terminated = signal(SignalKind::terminate())?;
    let stop = async move {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminated.recv() => {}
        }
    };
    axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(stop)
        .await?;
    servers.close().await?;
    Ok(())
}
