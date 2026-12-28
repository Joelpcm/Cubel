//! Services of the API.

mod auth;
mod discord;
mod files;
mod minecraft;
mod modpacks;
mod mods;
mod modules;
mod outside;
mod players;
mod proxy;
mod roles;
mod servers;
mod support;
mod tasks;
mod users;
mod ws;

pub(crate) use files::explain;

use crate::{
    accounts::Accounts,
    connect,
    discord::Discord,
    faces::Faces,
    modules::Modules,
    oidc,
    proxy::Proxy,
    servers::Servers,
    support::Support,
    tasks::Tasks,
    tls::{self, Tls},
    transfers::Transfers,
};
use axum::Router;
use std::sync::Arc;

/// What the services of the API talk to.
pub struct Parts {
    pub accounts: Arc<Accounts>,
    pub servers: Arc<Servers>,
    pub tasks: Arc<Tasks>,
    pub transfers: Arc<Transfers>,
    pub modules: Arc<Modules>,
    pub faces: Arc<Faces>,
    pub bot: Arc<Discord>,
    pub support: Arc<Support>,
    /// None when somebody turned HTTPS off.
    pub tls: Option<Arc<Tls>>,
}

pub fn router(parts: &Parts, port: u16) -> (Router, Arc<Proxy>) {
    let Parts { accounts, servers, tasks, transfers, modules, faces, bot, support, tls } = parts;
    // The proxy also serves everything here, itself included.
    let late = proxy::Late::default();
    let api = connect::api([
        auth::router(accounts),
        users::router(accounts),
        roles::router(accounts),
        minecraft::router(accounts, servers),
        servers::router(accounts, servers, transfers),
        modpacks::router(accounts, servers, transfers),
        tasks::router(accounts, servers, tasks, transfers),
        files::router(accounts, servers, transfers),
        mods::router(accounts, servers, transfers),
        modules::router(accounts, servers, modules),
        proxy::router(accounts, servers, &late),
        players::router(accounts, servers, faces.clone()),
        discord::router(accounts, bot),
        support::router(accounts, servers, support, transfers),
    ]);
    let api = api
        .merge(ws::router(accounts, servers))
        .merge(outside::router(accounts, servers))
        .merge(tls::routes(tls.clone()));
    let web = match &accounts.oidc {
        Some(config) => api.merge(oidc::router(accounts, config)),
        None => api,
    };
    let proxy = Proxy::new(servers.clone(), port, web.clone(), tls.clone());
    modules.meet(&proxy);
    proxy.meet(modules);
    support.meet(&proxy);
    let _ = late.set(Arc::downgrade(&proxy));
    (web, proxy)
}
