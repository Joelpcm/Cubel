use anyhow::{Context, Result, bail};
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
    old::{self, Old},
    packs::Packs,
    servers::Servers,
    support::{Journal, RELEASES, SOURCES, Support},
    tasks::Tasks,
    tls::{self, Tls},
    transfers::Transfers,
    versions::Versions,
};
use std::{os::unix::fs::DirBuilderExt, sync::Arc, time::Duration};
use tokio::signal::unix::{SignalKind, signal};
use tracing_subscriber::{EnvFilter, Layer, fmt, layer::SubscriberExt, util::SubscriberInitExt};

const LOOK_FOR_UPDATES: Duration = Duration::from_secs(6 * 3600);

const HELP: &str = "\
cubel                                        start the panel
cubel import <data> [<backups>] [--move]     bring what Cubel 0.0.x had
cubel --version

It is configured with variables such as CUBEL_SERVER_PORT and
CUBEL_STORAGE_DATA_DIR. The import copies the files, unless it is told to move
them, and needs a panel without accounts or servers.";

fn old_place(arguments: impl Iterator<Item = String>) -> Result<Old> {
    let (flags, mut paths): (Vec<_>, Vec<_>) = arguments.partition(|own| own.starts_with('-'));
    if paths.is_empty() || paths.len() > 2 || flags.iter().any(|flag| flag != "--move") {
        bail!("{HELP}");
    }
    let backups = (paths.len() == 2).then(|| paths.remove(1).into());
    Ok(Old { data: paths.remove(0).into(), backups, take: !flags.is_empty() })
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut arguments = std::env::args().skip(1);
    let order = match arguments.next().as_deref() {
        None => None,
        Some("--version" | "-V") => {
            println!("cubel {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Some("import") => Some(old_place(arguments)?),
        Some("--help" | "-h") => {
            println!("{HELP}");
            return Ok(());
        }
        Some(other) => bail!("there is no order {other}\n\n{HELP}"),
    };
    let config = Config::from_env()?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&config.data_dir)
        .with_context(|| format!("could not create {}", config.data_dir.display()))?;
    if let Some(old) = order {
        let db = Db::open(&config.data_dir.join("panel.db"))?;
        let accounts = Accounts::new(db, config.accounts, config.oidc, config.trust_proxy)?;
        let done = old::import(&old, &accounts, &config.data_dir).await?;
        println!(
            "Brought {} accounts, {} servers, {} tasks and {} backups.",
            done.accounts,
            done.servers.len(),
            done.tasks,
            done.backups
        );
        for note in done.notes {
            println!("- {note}");
        }
        return Ok(());
    }
    let journal = Journal::open(&config.data_dir.join("logs"))?;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let file = fmt::layer().with_ansi(false).with_writer(journal.clone());
    let layers = fmt::layer().and_then(file).with_filter(filter);
    tracing_subscriber::registry().with(layers).init();

    let podman = Podman::connect(&engine::default_socket()).await?;
    tracing::info!("using Podman {} without root", podman.version().await?);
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
    let support = Support::new(&servers, &transfers, journal, &config.data_dir, SOURCES, RELEASES)?;
    let tasks = Tasks::new(accounts.clone(), servers.clone())?;
    let modules = Modules::new(&servers, &config.data_dir)?;
    let bot = Discord::new(&servers, DISCORD)?;
    let tls = config.https.then(|| Tls::open(&config.data_dir)).transpose()?;
    let parts = Parts {
        accounts,
        servers: servers.clone(),
        tasks: tasks.clone(),
        transfers,
        modules: modules.clone(),
        faces: Faces::new()?,
        bot: bot.clone(),
        support: support.clone(),
        tls: tls.clone(),
    };
    let (router, proxy) = api::router(&parts, config.listen.port());
    // Before the servers, to hear what happens to them.
    tasks.begin();
    servers.resume().await?;
    proxy.begin().await;
    modules.begin().await?;
    bot.begin();
    support.diagnose("startup");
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
    let scheme = if tls.is_some() { "https" } else { "http" };
    tracing::info!("listening on {scheme}://{}", config.listen);
    let mut terminated = signal(SignalKind::terminate())?;
    let stop = async move {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminated.recv() => {}
        }
    };
    tls::serve(listener, router, tls, config.trust_proxy, stop).await?;
    modules.close().await?;
    servers.close().await?;
    Ok(())
}
