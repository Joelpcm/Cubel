//! Accounts of other people.

use crate::{
    accounts::{self, Accounts},
    connect::{Code, Context, Error, Result, Service},
    crypto,
    db::now,
    proto::*,
    rpc::user_service as call,
};
use axum::Router;
use rusqlite::{Transaction, params};
use std::sync::Arc;

struct Users {
    accounts: Arc<Accounts>,
}

pub fn router(accounts: &Arc<Accounts>) -> Router {
    Service::new(accounts, Users { accounts: accounts.clone() })
        .method(call::ListUsers, Users::list)
        .method(call::GetUser, Users::get)
        .method(call::CreateUser, Users::create)
        .method(call::UpdateUser, Users::update)
        .method(call::DeleteUser, Users::delete)
        .router()
}

fn find(tx: &Transaction, id: &str) -> Result<User> {
    accounts::find_user(tx, id)?.ok_or_else(|| Error::new(Code::NotFound, "there is no such user"))
}

impl Users {
    async fn list(self: Arc<Self>, _: Context, _: ListUsersRequest) -> Result<ListUsersResponse> {
        Ok(ListUsersResponse { users: self.accounts.db.with(accounts::list_users)? })
    }

    async fn get(self: Arc<Self>, _: Context, request: GetUserRequest) -> Result<GetUserResponse> {
        Ok(GetUserResponse { user: Some(self.accounts.db.with(|tx| find(tx, &request.id))?) })
    }

    async fn create(self: Arc<Self>, cx: Context, request: CreateUserRequest) -> Result<CreateUserResponse> {
        let caller = cx.caller()?;
        accounts::check_username(&request.username)?;
        accounts::check_password(&request.password)?;
        let hash = crypto::hash_password(request.password).await?;
        let user = self.accounts.db.with(|tx| {
            let id = accounts::insert_local(tx, &request.username, &request.email, &hash)?;
            let mut roles = accounts::role_ids(tx, &request.roles)?;
            for role in &roles {
                caller.access.require_all(&accounts::role_permissions(tx, role)?)?;
            }
            if roles.is_empty() {
                roles = accounts::default_roles(tx)?;
            }
            accounts::assign(tx, &id, &roles, RoleSource::Local)?;
            find(tx, &id)
        })?;
        tracing::info!("{} created the account {}", caller.user.username, user.username);
        Ok(CreateUserResponse { user: Some(user) })
    }

    async fn update(self: Arc<Self>, cx: Context, request: UpdateUserRequest) -> Result<UpdateUserResponse> {
        let caller = cx.caller()?;
        let user = self.accounts.db.with(|tx| {
            let old = find(tx, &request.id)?;
            caller.access.require_all(&accounts::user_permissions(tx, &old.id)?)?;
            let active = request.is_active.unwrap_or(old.is_active);
            let email = request.email.as_deref().map(str::trim).or(old.email.as_deref());
            tx.execute(
                "UPDATE users SET email = nullif(?2, ''), active = ?3, updated_at = ?4 WHERE id = ?1",
                params![old.id, email, active, now()],
            )?;
            if !active {
                tx.execute("DELETE FROM sessions WHERE user_id = ?1", [&old.id])?;
            }
            // The message cannot tell "no roles" from "leave them alone".
            if !request.roles.is_empty() {
                let wanted = accounts::role_ids(tx, &request.roles)?;
                let current: Vec<String> = tx
                    .prepare("SELECT role_id FROM user_roles WHERE user_id = ?1")?
                    .query_map([&old.id], |row| row.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                for role in current.iter().filter(|role| !wanted.contains(role)) {
                    tx.execute("DELETE FROM user_roles WHERE user_id = ?1 AND role_id = ?2", [&old.id, role])?;
                }
                accounts::assign(tx, &old.id, &wanted, RoleSource::Local)?;
                caller.access.require_all(&accounts::user_permissions(tx, &old.id)?)?;
            }
            accounts::require_an_admin(tx)?;
            find(tx, &old.id)
        })?;
        tracing::info!("{} changed the account {}", caller.user.username, user.username);
        Ok(UpdateUserResponse { user: Some(user) })
    }

    async fn delete(self: Arc<Self>, cx: Context, request: DeleteUserRequest) -> Result<DeleteUserResponse> {
        let caller = cx.caller()?;
        if caller.user.id == request.id {
            return Err(Error::new(Code::FailedPrecondition, "you cannot delete your own account"));
        }
        let user = self.accounts.db.with(|tx| {
            let user = find(tx, &request.id)?;
            caller.access.require_all(&accounts::user_permissions(tx, &user.id)?)?;
            tx.execute("DELETE FROM users WHERE id = ?1", [&user.id])?;
            accounts::require_an_admin(tx)?;
            Ok::<_, Error>(user)
        })?;
        tracing::info!("{} deleted the account {}", caller.user.username, user.username);
        Ok(DeleteUserResponse { message: "user deleted".into() })
    }
}
