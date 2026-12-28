//! Services of the API.

mod auth;
mod minecraft;
mod roles;
mod servers;
mod users;
mod ws;

use crate::{accounts::Accounts, connect, oidc, servers::Servers};
use axum::Router;
use std::sync::Arc;

pub fn router(accounts: &Arc<Accounts>, servers: &Arc<Servers>) -> Router {
    let api = connect::api([
        auth::router(accounts),
        users::router(accounts),
        roles::router(accounts),
        minecraft::router(accounts, servers),
        servers::router(accounts, servers),
    ]);
    let api = api.merge(ws::router(accounts, servers));
    match &accounts.oidc {
        Some(config) => api.merge(oidc::router(accounts, config)),
        None => api,
    }
}
