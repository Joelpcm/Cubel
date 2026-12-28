//! Roles and what each one may do.

use crate::{
    access,
    accounts::{self, ADMIN, Accounts},
    connect::{Code, Context, Error, Result, Service},
    crypto,
    db::now,
    proto::*,
    rpc::{ActionType, RULES, ResourceType, Rule, SCOPES, role_service as call},
    servers,
};
use axum::Router;
use rusqlite::{OptionalExtension, Transaction, params};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

struct Roles {
    accounts: Arc<Accounts>,
}

pub fn router(accounts: &Arc<Accounts>) -> Router {
    Service::new(accounts, Roles { accounts: accounts.clone() })
        .method(call::ListRoles, Roles::list)
        .method(call::GetRole, Roles::get)
        .method(call::CreateRole, Roles::create)
        .method(call::UpdateRole, Roles::update)
        .method(call::DeleteRole, Roles::delete)
        .method(call::GetPermissionMatrix, Roles::matrix)
        .method(call::UpdatePermissions, Roles::update_permissions)
        .router()
}

fn check_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if (1..=64).contains(&name.chars().count()) && !name.chars().any(char::is_control) {
        Ok(name)
    } else {
        Err(Error::new(Code::InvalidArgument, "the role needs a name of up to 64 characters"))
    }
}

/// Whether another role has that name.
fn check_free(tx: &Transaction, name: &str, own: &str) -> Result<()> {
    let taken = tx.query_row("SELECT 1 FROM roles WHERE name = ?1 AND id <> ?2", [name, own], |_| Ok(())).optional()?;
    match taken {
        Some(()) => Err(Error::new(Code::AlreadyExists, "there is already a role with that name")),
        None => Ok(()),
    }
}

fn changeable(tx: &Transaction, id: &str) -> Result<Role> {
    let role = accounts::find_role(tx, id)?;
    if role.is_system {
        return Err(Error::new(Code::PermissionDenied, "that role is part of the panel"));
    }
    Ok(role)
}

impl Roles {
    /// What permissions can name: for now everything that they name is a server.
    fn objects(&self) -> Result<Vec<ScopeableObject>> {
        let servers = self.accounts.db.with(servers::list)?;
        let mut objects = Vec::new();
        for (resource, kind) in SCOPES.iter().filter(|(_, kind)| *kind == ResourceType::Servers) {
            objects.extend(servers.iter().map(|record| ScopeableObject {
                id: record.config.id.clone(),
                name: record.config.name.clone(),
                resource: *resource as i32,
                scope_source: *kind as i32,
            }));
        }
        Ok(objects)
    }

    async fn list(self: Arc<Self>, _: Context, _: ListRolesRequest) -> Result<ListRolesResponse> {
        Ok(ListRolesResponse { roles: self.accounts.db.with(accounts::list_roles)? })
    }

    async fn get(self: Arc<Self>, _: Context, request: GetRoleRequest) -> Result<GetRoleResponse> {
        Ok(GetRoleResponse { role: Some(self.accounts.db.with(|tx| accounts::find_role(tx, &request.id))?) })
    }

    async fn create(self: Arc<Self>, cx: Context, request: CreateRoleRequest) -> Result<CreateRoleResponse> {
        let caller = cx.caller()?;
        let name = check_name(&request.name)?;
        let permissions = access::normalize(request.permissions)?;
        caller.access.require_all(&permissions)?;
        let id = crypto::new_id();
        let role = self.accounts.db.with(|tx| {
            check_free(tx, name, &id)?;
            tx.execute(
                "INSERT INTO roles VALUES (?1, ?2, ?3, 0, ?4, ?5, ?5)",
                params![id, name, request.description, request.is_default, now()],
            )?;
            accounts::set_permissions(tx, &id, &permissions)?;
            accounts::find_role(tx, &id)
        })?;
        Ok(CreateRoleResponse { role: Some(role) })
    }

    async fn update(self: Arc<Self>, cx: Context, request: UpdateRoleRequest) -> Result<UpdateRoleResponse> {
        let caller = cx.caller()?;
        let role = self.accounts.db.with(|tx| {
            let old = changeable(tx, &request.id)?;
            // Making it the default gives it to everybody who comes.
            caller.access.require_all(&old.permissions)?;
            let name = check_name(request.name.as_deref().filter(|name| !name.is_empty()).unwrap_or(&old.name))?;
            check_free(tx, name, &old.id)?;
            tx.execute(
                "UPDATE roles SET name = ?2, description = ?3, is_default = ?4, updated_at = ?5 WHERE id = ?1",
                params![
                    old.id,
                    name,
                    request.description.as_ref().unwrap_or(&old.description),
                    request.is_default.unwrap_or(old.is_default),
                    now()
                ],
            )?;
            accounts::find_role(tx, &old.id)
        })?;
        Ok(UpdateRoleResponse { role: Some(role) })
    }

    async fn delete(self: Arc<Self>, cx: Context, request: DeleteRoleRequest) -> Result<DeleteRoleResponse> {
        let caller = cx.caller()?;
        self.accounts.db.with(|tx| {
            let role = changeable(tx, &request.id)?;
            caller.access.require_all(&role.permissions)?;
            tx.execute("DELETE FROM roles WHERE id = ?1", [&role.id])?;
            Ok::<_, Error>(())
        })?;
        Ok(DeleteRoleResponse { message: "role deleted".into() })
    }

    async fn matrix(self: Arc<Self>, _: Context, _: GetPermissionMatrixRequest) -> Result<GetPermissionMatrixResponse> {
        // What can be granted is what some method asks for.
        let mut actions: BTreeMap<i32, BTreeSet<i32>> = BTreeMap::new();
        for (_, rule) in RULES {
            if let Rule::Needs { resource, action, .. } = rule {
                actions.entry(*resource as i32).or_default().insert(*action as i32);
            }
        }
        let roles = self.accounts.db.with(accounts::list_roles)?;
        Ok(GetPermissionMatrixResponse {
            resource_actions: actions
                .into_iter()
                .map(|(resource, actions)| ResourceActions { resource, actions: actions.into_iter().collect() })
                .collect(),
            role_permissions: roles
                .into_iter()
                .map(|role| (role.name, RolePermissions { permissions: role.permissions }))
                .collect(),
            available_objects: self.objects()?,
        })
    }

    async fn update_permissions(
        self: Arc<Self>,
        cx: Context,
        request: UpdatePermissionsRequest,
    ) -> Result<UpdatePermissionsResponse> {
        let caller = cx.caller()?;
        let permissions = access::normalize(request.permissions)?;
        if request.role_name.eq_ignore_ascii_case(ADMIN) {
            return Err(Error::new(Code::PermissionDenied, "administrators can always do everything"));
        }
        // Visitors never prove who they are: they may only look.
        if request.role_name.eq_ignore_ascii_case(accounts::ANONYMOUS)
            && permissions.iter().any(|permission| permission.action != ActionType::Read as i32)
        {
            return Err(Error::new(Code::PermissionDenied, "visitors without an account can only look"));
        }
        self.accounts.db.with(|tx| {
            let id = accounts::role_id(tx, &request.role_name)?;
            let id = id.ok_or_else(|| Error::new(Code::NotFound, "there is no such role"))?;
            caller.access.require_all(&accounts::role_permissions(tx, &id)?)?;
            caller.access.require_all(&permissions)?;
            accounts::set_permissions(tx, &id, &permissions)?;
            Ok::<_, Error>(())
        })?;
        Ok(UpdatePermissionsResponse { message: "permissions updated".into() })
    }
}
