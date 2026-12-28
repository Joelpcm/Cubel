//! Services of the API.

mod auth;
mod files;
mod minecraft;
mod modpacks;
mod mods;
mod modules;
mod players;
mod proxy;
mod roles;
mod servers;
mod tasks;
mod users;
mod ws;

pub(crate) use mods::folder_of;

use crate::{
    accounts::Accounts, connect, faces::Faces, modules::Modules, oidc, proxy::Proxy, servers::Servers, tasks::Tasks,
    transfers::Transfers,
};
use axum::Router;
use std::sync::Arc;

pub fn router(
    accounts: &Arc<Accounts>,
    servers: &Arc<Servers>,
    tasks: &Arc<Tasks>,
    transfers: &Arc<Transfers>,
    modules: &Arc<Modules>,
    faces: Arc<Faces>,
    port: u16,
) -> (Router, Arc<Proxy>) {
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
        players::router(accounts, servers, faces),
    ]);
    let api = api.merge(ws::router(accounts, servers));
    let web = match &accounts.oidc {
        Some(config) => api.merge(oidc::router(accounts, config)),
        None => api,
    };
    let proxy = Proxy::new(servers.clone(), port, web.clone());
    modules.meet(&proxy);
    proxy.meet(modules);
    let _ = late.set(Arc::downgrade(&proxy));
    (web, proxy)
}
