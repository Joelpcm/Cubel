//! Services of the API.

mod auth;
mod files;
mod minecraft;
mod modpacks;
mod mods;
mod roles;
mod servers;
mod tasks;
mod users;
mod ws;

use crate::{accounts::Accounts, connect, oidc, servers::Servers, tasks::Tasks, transfers::Transfers};
use axum::Router;
use std::sync::Arc;

pub fn router(
    accounts: &Arc<Accounts>,
    servers: &Arc<Servers>,
    tasks: &Arc<Tasks>,
    transfers: &Arc<Transfers>,
) -> Router {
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
    ]);
    let api = api.merge(ws::router(accounts, servers));
    match &accounts.oidc {
        Some(config) => api.merge(oidc::router(accounts, config)),
        None => api,
    }
}
