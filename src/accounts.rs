//! Accounts: who is asking and whether they may.

use crate::{
    Timestamp,
    access::{self, ALL, Access},
    config,
    connect::{Code, Error, Result},
    crypto,
    db::{self, Db, now},
    limiter::Limiter,
    proto::{AuthProvider, Permission, Role, RoleSource, User},
    rpc::{ActionType, ObjectScope, ResourceType, Rule},
};
use parking_lot::{Mutex, RwLock};
use rusqlite::{OptionalExtension, Row, Transaction, params};
use std::{path::Path, sync::Arc};

pub const ADMIN: &str = "admin";
pub const ANONYMOUS: &str = "anonymous";
const USER: &str = "user";

/// What API tokens start with. The second one is that of the versions in Go.
const TOKEN_PREFIXES: [&str; 2] = ["cb_", "dp_"];

pub const MIN_SESSION: i64 = 300;
pub const MAX_SESSION: i64 = 400 * 86400;

/// How somebody proved who they are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Via {
    Session,
    ApiToken,
    Nothing,
}

#[derive(Clone, Debug)]
pub struct Caller {
    pub user: User,
    pub access: Access,
    pub via: Via,
}

impl Caller {
    /// Passwords and tokens are only managed after signing in: a token that
    /// leaks must not be able to make others that outlive it.
    pub fn require_session(&self) -> Result<&User> {
        match self.via {
            Via::Session => Ok(&self.user),
            _ => Err(Error::new(Code::PermissionDenied, "sign in with your account to do that")),
        }
    }
}

pub struct Accounts {
    pub db: Db,
    pub limiter: Limiter,
    pub trust_proxy: bool,
    pub oidc: Option<config::Oidc>,
    settings: RwLock<config::Accounts>,
    /// The hash of the code that creates the first account.
    setup: Mutex<Option<String>>,
    recovery: Mutex<Option<String>>,
}

pub fn time(seconds: i64) -> Timestamp {
    Timestamp { seconds, nanos: 0 }
}

impl Accounts {
    pub fn new(
        db: Db,
        mut settings: config::Accounts,
        oidc: Option<config::Oidc>,
        trust_proxy: bool,
    ) -> anyhow::Result<Arc<Self>> {
        db.with(|tx| {
            seed(tx)?;
            for (key, value) in [
                ("auth.local", &mut settings.local),
                ("auth.registration", &mut settings.registration),
                ("auth.anonymous", &mut settings.anonymous),
            ] {
                if let Some(saved) = db::setting(tx, key)? {
                    *value = saved == "true";
                }
            }
            if let Some(saved) = db::setting(tx, "auth.session_seconds")? {
                settings.session_seconds = saved.parse()?;
            }
            anyhow::Ok(())
        })?;
        anyhow::ensure!(settings.local || oidc.is_some(), "without passwords or OIDC nobody could sign in");
        settings.session_seconds = settings.session_seconds.clamp(MIN_SESSION, MAX_SESSION);
        Ok(Arc::new(Self {
            db,
            limiter: Limiter::default(),
            trust_proxy,
            oidc,
            setup: Mutex::default(),
            settings: RwLock::new(settings),
            recovery: Mutex::default(),
        }))
    }

    pub fn settings(&self) -> config::Accounts {
        self.settings.read().clone()
    }

    pub fn save_settings(&self, new: config::Accounts) -> Result<()> {
        self.db.with(|tx| {
            db::set_setting(tx, "auth.local", &new.local.to_string())?;
            db::set_setting(tx, "auth.registration", &new.registration.to_string())?;
            db::set_setting(tx, "auth.anonymous", &new.anonymous.to_string())?;
            db::set_setting(tx, "auth.session_seconds", &new.session_seconds.to_string())
        })?;
        *self.settings.write() = new;
        Ok(())
    }

    /// Who is behind a token, or behind none.
    pub fn caller(&self, token: Option<&str>) -> Result<Caller> {
        let refused = || Error::new(Code::Unauthenticated, "sign in first");
        let Some(token) = token else {
            if !self.settings.read().anonymous {
                return Err(refused());
            }
            let user = User {
                id: ANONYMOUS.into(),
                username: ANONYMOUS.into(),
                auth_provider: AuthProvider::Anonymous as i32,
                is_active: true,
                roles: vec![ANONYMOUS.into()],
                ..Default::default()
            };
            let permissions = self.db.with(|tx| match role_id(tx, ANONYMOUS)? {
                Some(role) => role_permissions(tx, &role),
                None => Ok(Vec::new()),
            })?;
            return Ok(Caller { user, access: Access::new(permissions), via: Via::Nothing });
        };

        let hash = crypto::sha256_hex(token);
        let via =
            if TOKEN_PREFIXES.iter().any(|prefix| token.starts_with(prefix)) { Via::ApiToken } else { Via::Session };
        self.db.with(|tx| {
            let owner: Option<String> = match via {
                Via::ApiToken => {
                    // Often enough for the list of tokens, without writing on every call.
                    tx.execute(
                        "UPDATE api_tokens SET last_used_at = ?2
                         WHERE token_hash = ?1 AND coalesce(last_used_at, 0) < ?2 - 60",
                        params![hash, now()],
                    )?;
                    let query = "SELECT user_id FROM api_tokens
                                 WHERE token_hash = ?1 AND (expires_at IS NULL OR expires_at > ?2)";
                    tx.query_row(query, params![hash, now()], |row| row.get(0)).optional()?
                }
                _ => {
                    let query = "SELECT user_id FROM sessions WHERE token_hash = ?1 AND expires_at > ?2";
                    tx.query_row(query, params![hash, now()], |row| row.get(0)).optional()?
                }
            };
            let user = owner.map(|id| find_user(tx, &id)).transpose()?.flatten();
            let user = user.filter(|user| user.is_active).ok_or_else(refused)?;
            let access = Access::new(user_permissions(tx, &user.id)?);
            Ok(Caller { user, access, via })
        })
    }

    /// The server that something belongs to.
    fn owner(&self, id: &str, scope: ObjectScope) -> Result<String> {
        let table = match scope {
            ObjectScope::Task => "tasks",
            ObjectScope::TaskExecution => "executions",
            ObjectScope::Module => "modules",
            _ => return Err(Error::new(Code::NotFound, "not found")),
        };
        let found: Option<String> = self.db.with(|tx| {
            tx.query_row(&format!("SELECT server_id FROM {table} WHERE id = ?1"), [id], |row| row.get(0)).optional()
        })?;
        found.ok_or_else(|| Error::new(Code::NotFound, "not found"))
    }

    /// Check the rule of a method.
    pub fn admit(&self, caller: &Caller, rule: Rule, object: &str) -> Result<()> {
        let Rule::Needs { resource, action, scope, collection } = rule else {
            return Ok(());
        };
        let owner;
        let object = match (object, scope) {
            ("", _) => ALL,
            // It asks for every object, which is not the name of one.
            (ALL, _) => return Err(Error::new(Code::InvalidArgument, "that is not an id")),
            (id, ObjectScope::Unspecified) => id,
            (id, scope) => {
                owner = self.owner(id, scope)?;
                // A module of the whole panel.
                if owner.is_empty() { ALL } else { &owner }
            }
        };
        if caller.access.allows(resource, action, object) || (collection && caller.access.allows_some(resource, action))
        {
            Ok(())
        } else {
            Err(Error::new(Code::PermissionDenied, "you do not have permission to do that"))
        }
    }

    /// A new code for creating the first account, if there is none yet. Without
    /// it, whoever found the panel first would own it.
    pub fn new_setup_code(&self) -> Result<Option<String>> {
        if !self.settings.read().local || self.db.with(has_users)? {
            return Ok(None);
        }
        let code = crypto::new_code();
        *self.setup.lock() = Some(crypto::sha256_hex(&code));
        Ok(Some(code))
    }

    pub fn is_setup_code(&self, code: &str) -> bool {
        self.setup.lock().as_deref() == Some(&crypto::sha256_hex(code.trim().to_uppercase()))
    }

    /// Start a session. The token is only known by who receives it.
    pub fn open_session(&self, user: &str) -> Result<(String, i64)> {
        let token = crypto::new_secret();
        let expires = now() + self.settings.read().session_seconds;
        self.db.with(|tx| {
            tx.execute("DELETE FROM sessions WHERE expires_at <= ?1", [now()])?;
            tx.execute(
                "INSERT INTO sessions VALUES (?1, ?2, ?3, ?4)",
                params![crypto::sha256_hex(&token), user, now(), expires],
            )?;
            tx.execute("UPDATE users SET last_login_at = ?2 WHERE id = ?1", params![user, now()])
        })?;
        Ok((token, expires))
    }

    pub fn close_session(&self, token: &str) -> Result<()> {
        self.db.with(|tx| tx.execute("DELETE FROM sessions WHERE token_hash = ?1", [crypto::sha256_hex(token)]))?;
        Ok(())
    }

    pub fn create_token(&self, user: &str, name: &str, days: Option<i32>) -> Result<(String, String)> {
        let token = format!("{}{}", TOKEN_PREFIXES[0], crypto::new_secret());
        let id = crypto::new_id();
        let expires = days.filter(|days| *days > 0).map(|days| now() + i64::from(days) * 86400);
        self.db.with(|tx| {
            tx.execute(
                "INSERT INTO api_tokens (id, token_hash, user_id, name, created_at, expires_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, crypto::sha256_hex(&token), user, name, now(), expires],
            )
        })?;
        Ok((token, id))
    }

    /// Leave in a file the key that lets the owner of the machine in when
    /// nobody can. Each start makes another one.
    pub fn write_recovery_key(&self, path: &Path) -> anyhow::Result<()> {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let key = crypto::new_secret();
        // Never through a file that was already there, with other permissions.
        match std::fs::remove_file(path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
        writeln!(file, "{key}")?;
        *self.recovery.lock() = Some(crypto::sha256_hex(key));
        Ok(())
    }

    /// Tell the owner of the machine how to create the first account.
    pub fn announce_setup(&self) -> Result<()> {
        if let Some(code) = self.new_setup_code()? {
            tracing::info!("create the first account in the web with this setup code: {code}");
        }
        Ok(())
    }

    /// Remove every account, so that the first one can be created again.
    pub fn recover(&self, key: &str) -> Result<()> {
        // Comparing hashes says nothing about the key through how long it takes.
        let mut recovery = self.recovery.lock();
        if recovery.as_deref() != Some(&crypto::sha256_hex(key.trim())) {
            return Err(Error::new(Code::PermissionDenied, "that is not the recovery key"));
        }
        self.db.with(|tx| tx.execute("DELETE FROM users", []))?;
        self.save_settings(config::Accounts { local: true, ..self.settings() })?;
        *recovery = None;
        tracing::warn!("the recovery key was used: every account was removed");
        self.announce_setup()?;
        Ok(())
    }
}

/// Create the roles that every panel has.
fn seed(tx: &Transaction) -> rusqlite::Result<()> {
    use ActionType::{Command, Read, Restart, Start, Stop};
    use ResourceType::{Files, Modpacks, Mods, ModuleTemplates, Modules, Proxy, ServerProperties, Servers, Tasks};
    let everything = access::on_all(&[ResourceType::Unspecified], &[ActionType::Unspecified]);
    let mut user = access::on_all(
        &[Servers, ServerProperties, Mods, Modpacks, Modules, ModuleTemplates, Files, Tasks, Proxy],
        &[Read],
    );
    user.extend(access::on_all(&[Servers], &[Start, Stop, Restart, Command]));
    // Files and properties hold passwords: strangers do not read them.
    let anonymous = access::on_all(&[Servers, Mods, Modpacks], &[Read]);
    for (name, description, default, permissions) in [
        (ADMIN, "Everything", false, everything),
        (USER, "See everything of the servers, and start, stop and command them", true, user),
        (ANONYMOUS, "Visitors without an account, when they are allowed", false, anonymous),
    ] {
        let id = crypto::new_id();
        let added = tx.execute(
            "INSERT INTO roles VALUES (?1, ?2, ?3, 1, ?4, ?5, ?5) ON CONFLICT DO NOTHING",
            params![id, name, description, default, now()],
        )?;
        if added == 1 {
            set_permissions(tx, &id, &permissions)?;
        }
    }
    Ok(())
}

pub fn set_permissions(tx: &Transaction, role: &str, permissions: &[Permission]) -> rusqlite::Result<()> {
    tx.execute("DELETE FROM permissions WHERE role_id = ?1", [role])?;
    let mut insert = tx.prepare("INSERT INTO permissions VALUES (?1, ?2, ?3, ?4)")?;
    for permission in permissions {
        insert.execute(params![role, permission.resource, permission.action, permission.object_id])?;
    }
    Ok(())
}

fn read_permission(row: &Row) -> rusqlite::Result<Permission> {
    Ok(Permission { resource: row.get(0)?, action: row.get(1)?, object_id: row.get(2)? })
}

pub fn role_permissions(tx: &Transaction, role: &str) -> rusqlite::Result<Vec<Permission>> {
    tx.prepare_cached("SELECT resource, action, object_id FROM permissions WHERE role_id = ?1")?
        .query_map([role], read_permission)?
        .collect()
}

pub fn user_permissions(tx: &Transaction, user: &str) -> rusqlite::Result<Vec<Permission>> {
    tx.prepare_cached(
        "SELECT DISTINCT p.resource, p.action, p.object_id
         FROM permissions p JOIN user_roles u ON u.role_id = p.role_id WHERE u.user_id = ?1",
    )?
    .query_map([user], read_permission)?
    .collect()
}

pub fn role_id(tx: &Transaction, name: &str) -> rusqlite::Result<Option<String>> {
    tx.query_row("SELECT id FROM roles WHERE name = ?1", [name], |row| row.get(0)).optional()
}

/// The ids of some roles, all of which must exist.
pub fn role_ids(tx: &Transaction, names: &[String]) -> Result<Vec<String>> {
    names
        .iter()
        .map(|name| {
            role_id(tx, name)?.ok_or_else(|| Error::new(Code::InvalidArgument, format!("there is no role {name}")))
        })
        .collect()
}

/// The roles that new accounts get.
pub fn default_roles(tx: &Transaction) -> rusqlite::Result<Vec<String>> {
    tx.prepare("SELECT id FROM roles WHERE is_default = 1")?.query_map([], |row| row.get(0))?.collect()
}

pub fn assign(tx: &Transaction, user: &str, roles: &[String], source: RoleSource) -> rusqlite::Result<()> {
    let mut insert = tx.prepare("INSERT INTO user_roles VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING")?;
    for role in roles {
        insert.execute(params![user, role, source as i32])?;
    }
    Ok(())
}

const ROLE: &str = "SELECT id, name, description, is_system, is_default, created_at, updated_at FROM roles";

fn read_role(row: &Row) -> rusqlite::Result<Role> {
    Ok(Role {
        id: row.get(0)?,
        name: row.get(1)?,
        description: row.get(2)?,
        is_system: row.get(3)?,
        is_default: row.get(4)?,
        permissions: Vec::new(),
        created_at: Some(time(row.get(5)?)),
        updated_at: Some(time(row.get(6)?)),
    })
}

pub fn list_roles(tx: &Transaction) -> rusqlite::Result<Vec<Role>> {
    let mut roles: Vec<Role> = tx
        .prepare(&format!("{ROLE} ORDER BY is_system DESC, name"))?
        .query_map([], read_role)?
        .collect::<rusqlite::Result<_>>()?;
    for role in &mut roles {
        role.permissions = role_permissions(tx, &role.id)?;
    }
    Ok(roles)
}

pub fn find_role(tx: &Transaction, id: &str) -> Result<Role> {
    let role = tx.query_row(&format!("{ROLE} WHERE id = ?1"), [id], read_role).optional()?;
    let mut role = role.ok_or_else(|| Error::new(Code::NotFound, "there is no such role"))?;
    role.permissions = role_permissions(tx, id)?;
    Ok(role)
}

const PERSON: &str = "SELECT id, username, email, provider, active, created_at, updated_at, last_login_at,
    coalesce(oidc_subject, ''), coalesce(oidc_issuer, '') FROM users";

fn read_user(row: &Row) -> rusqlite::Result<User> {
    Ok(User {
        id: row.get(0)?,
        username: row.get(1)?,
        email: row.get(2)?,
        auth_provider: row.get(3)?,
        is_active: row.get(4)?,
        roles: Vec::new(),
        created_at: Some(time(row.get(5)?)),
        updated_at: Some(time(row.get(6)?)),
        last_login: row.get::<_, Option<i64>>(7)?.map(time),
        oidc_subject: row.get(8)?,
        oidc_issuer: row.get(9)?,
    })
}

fn role_names(tx: &Transaction, user: &str) -> rusqlite::Result<Vec<String>> {
    tx.prepare_cached(
        "SELECT r.name FROM roles r JOIN user_roles u ON u.role_id = r.id WHERE u.user_id = ?1 ORDER BY r.name",
    )?
    .query_map([user], |row| row.get(0))?
    .collect()
}

pub fn find_user(tx: &Transaction, id: &str) -> rusqlite::Result<Option<User>> {
    let user = tx.prepare_cached(&format!("{PERSON} WHERE id = ?1"))?.query_row([id], read_user).optional()?;
    user.map(|user| Ok(User { roles: role_names(tx, id)?, ..user })).transpose()
}

pub fn list_users(tx: &Transaction) -> rusqlite::Result<Vec<User>> {
    let users: Vec<User> = tx
        .prepare(&format!("{PERSON} ORDER BY created_at DESC, username"))?
        .query_map([], read_user)?
        .collect::<rusqlite::Result<_>>()?;
    users.into_iter().map(|user| Ok(User { roles: role_names(tx, &user.id)?, ..user })).collect()
}

pub fn has_users(tx: &Transaction) -> rusqlite::Result<bool> {
    tx.query_row("SELECT EXISTS (SELECT 1 FROM users)", [], |row| row.get(0))
}

/// A new account with a password, already checked and hashed.
pub fn insert_local(tx: &Transaction, username: &str, email: &str, hash: &str) -> Result<String> {
    let id = crypto::new_id();
    let added = tx.execute(
        "INSERT INTO users (id, username, provider, email, password_hash, created_at, updated_at)
         VALUES (?1, ?2, ?3, nullif(?4, ''), ?5, ?6, ?6) ON CONFLICT DO NOTHING",
        params![id, username, AuthProvider::Local as i32, email.trim(), hash, now()],
    )?;
    if added == 1 { Ok(id) } else { Err(Error::new(Code::AlreadyExists, "that user name is taken")) }
}

/// Whether an active administrator exists, maybe only among those who sign in one way.
pub fn has_admin(tx: &Transaction, provider: Option<AuthProvider>) -> rusqlite::Result<bool> {
    tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM users u JOIN user_roles a ON a.user_id = u.id
         JOIN roles r ON r.id = a.role_id
         WHERE r.name = ?1 AND u.active = 1 AND u.provider = coalesce(?2, u.provider))",
        params![ADMIN, provider.map(|provider| provider as i32)],
        |row| row.get(0),
    )
}

/// Fail if nobody would be left with the administrator role.
pub fn require_an_admin(tx: &Transaction) -> Result<()> {
    if has_admin(tx, None)? {
        Ok(())
    } else {
        Err(Error::new(Code::FailedPrecondition, "the panel would be left without an active administrator"))
    }
}

pub fn check_username(name: &str) -> Result<()> {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    if (3..=32).contains(&name.len()) && name.chars().all(plain) {
        Ok(())
    } else {
        let message = "the user name needs 3 to 32 letters, digits, dots, dashes or underscores";
        Err(Error::new(Code::InvalidArgument, message))
    }
}

pub fn check_password(password: &str) -> Result<()> {
    match password.chars().count() {
        0..10 => Err(Error::new(Code::InvalidArgument, "the password needs at least 10 characters")),
        10..=256 => Ok(()),
        _ => Err(Error::new(Code::InvalidArgument, "the password is too long")),
    }
}
