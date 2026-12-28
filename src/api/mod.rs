//! Services of the API.

mod auth;
mod minecraft;
mod roles;
mod users;

use crate::{accounts::Accounts, connect, oidc, versions::Versions};
use axum::Router;
use std::sync::Arc;

pub fn router(accounts: &Arc<Accounts>, versions: Versions) -> Router {
    let api = connect::api([
        auth::router(accounts),
        users::router(accounts),
        roles::router(accounts),
        minecraft::router(accounts, versions),
    ]);
    match &accounts.oidc {
        Some(config) => api.merge(oidc::router(accounts, config)),
        None => api,
    }
}
