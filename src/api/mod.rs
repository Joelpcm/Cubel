//! Services of the API.

mod auth;
mod minecraft;
mod roles;
mod users;

use crate::{accounts::Accounts, connect, versions::Versions};
use axum::Router;
use std::sync::Arc;

pub fn router(accounts: &Arc<Accounts>, versions: Versions) -> Router {
    connect::api([
        auth::router(accounts),
        users::router(accounts),
        roles::router(accounts),
        minecraft::router(accounts, versions),
    ])
}
