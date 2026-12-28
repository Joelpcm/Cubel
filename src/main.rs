use anyhow::{Context, Result};
use cubel::{
    accounts::Accounts,
    api::{self, Parts},
    catalog::Catalog,
    config::Config,
    db::Db,
    discord::{DISCORD, Discord},
    engine::{self, Engine, Podman},
    faces::Faces,
    install::Installer,
    modules::Modules,
    packs::Packs,
    servers::Servers,
    tasks::Tasks,
    transfers::Transfers,
    versions::Versions,
};
use std::{net::SocketAddr, os::unix::fs::DirBuilderExt, sync::Arc, time::Duration};
use tokio::signal::unix::{SignalKind, signal};
use tracing_subscriber::EnvFilter;

const LOOK_FOR_UPDATES: Duration = Duration::from_secs(6 * 3600);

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
    let packs = Packs::new(accounts.clone(), Catalog::new()?, config.data_dir.join("modpacks"))?;
    let servers = Servers::new(accounts.clone(), engine, installer, packs, &config.data_dir)?;
    let transfers = Transfers::new(accounts.clone(), config.data_dir.join("transfers"))?;
    let tasks = Tasks::new(accounts.clone(), servers.clone())?;
    let modules = Modules::new(&servers, &config.data_dir)?;
    let bot = Discord::new(&servers, DISCORD)?;
    let parts = Parts {
        accounts,
        servers: servers.clone(),
        tasks: tasks.clone(),
        transfers,
        modules: modules.clone(),
        faces: Faces::new()?,
        bot: bot.clone(),
    };
    let (router, proxy) = api::router(&parts, config.listen.port());
    // Before the servers, to hear what happens to them.
    tasks.begin();
    servers.resume().await?;
    proxy.begin().await;
    modules.begin().await?;
    bot.begin();
    tokio::spawn({
        let servers = servers.clone();
        async move {
            loop {
                if let Err(error) = servers.look_for_updates().await {
                    tracing::warn!("updates of the modpacks: {error:#}");
                }
                tokio::time::sleep(LOOK_FOR_UPDATES).await;
            }
        }
    });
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
    modules.close().await?;
    servers.close().await?;
    Ok(())
}
