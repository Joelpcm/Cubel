//! Signing in, invitations and tokens.

use crate::{
    accounts::{self, ADMIN, Accounts, MAX_SESSION, MIN_SESSION, time},
    config,
    connect::{Code, Context, Error, Result, Service},
    crypto,
    db::now,
    proto::*,
    rpc::auth_service as call,
};
use axum::Router;
use rusqlite::{OptionalExtension, Row, Transaction, params};
use std::sync::Arc;

struct Auth {
    accounts: Arc<Accounts>,
}

pub fn router(accounts: &Arc<Accounts>) -> Router {
    Service::new(accounts, Auth { accounts: accounts.clone() })
        .method(call::GetAuthStatus, Auth::status)
        .method(call::Login, Auth::login)
        .method(call::Logout, Auth::logout)
        .method(call::Register, Auth::register)
        .method(call::GetCurrentUser, Auth::current)
        .method(call::ChangePassword, Auth::change_password)
        .method(call::GetOidcLoginUrl, Auth::oidc_url)
        .method(call::GetAuthConfig, Auth::config)
        .method(call::UpdateAuthSettings, Auth::update_settings)
        .method(call::CreateInvite, Auth::create_invite)
        .method(call::ListInvites, Auth::list_invites)
        .method(call::GetInvite, Auth::get_invite)
        .method(call::DeleteInvite, Auth::delete_invite)
        .method(call::ValidateInvite, Auth::validate_invite)
        .method(call::CreateApiToken, Auth::create_token)
        .method(call::ListApiTokens, Auth::list_tokens)
        .method(call::DeleteApiToken, Auth::delete_token)
        .method(call::UseRecoveryKey, Auth::use_recovery_key)
        .router()
}

impl Auth {
    async fn status(self: Arc<Self>, _: Context, _: GetAuthStatusRequest) -> Result<GetAuthStatusResponse> {
        let settings = self.accounts.settings();
        Ok(GetAuthStatusResponse {
            local_auth_enabled: settings.local,
            oidc_enabled: self.accounts.oidc.is_some(),
            allow_registration: settings.local && settings.registration,
            first_user_setup: settings.local && !self.accounts.db.with(accounts::has_users)?,
            anonymous_access_enabled: settings.anonymous,
        })
    }

    async fn login(self: Arc<Self>, cx: Context, request: LoginRequest) -> Result<LoginResponse> {
        if !self.accounts.settings().local {
            return Err(Error::new(Code::FailedPrecondition, "signing in with a password is turned off"));
        }
        let attempt = self.accounts.limiter.attempt(cx.address, &format!("user {}", request.username))?;
        let found: Option<(String, String)> = self.accounts.db.with(|tx| {
            tx.query_row(
                "SELECT id, password_hash FROM users WHERE username = ?1 AND provider = ?2 AND active = 1",
                params![request.username, AuthProvider::Local as i32],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
        })?;
        let (id, hash) = found.unzip();
        let old = hash.as_deref().is_some_and(crypto::is_old);
        let valid = crypto::verify_password(request.password.clone(), hash).await?;
        let Some(id) = id.filter(|_| valid) else {
            tracing::warn!("wrong user name or password from {}", cx.address);
            return Err(Error::new(Code::Unauthenticated, "wrong user name or password"));
        };
        attempt.succeeded();
        if old {
            let hash = crypto::hash_password(request.password).await?;
            self.accounts
                .db
                .with(|tx| tx.execute("UPDATE users SET password_hash = ?2 WHERE id = ?1", params![id, hash]))?;
        }
        let (token, expires) = self.accounts.open_session(&id)?;
        let user = self.accounts.db.with(|tx| accounts::find_user(tx, &id))?;
        Ok(LoginResponse { token, user, expires_at: Some(time(expires)) })
    }

    async fn logout(self: Arc<Self>, cx: Context, _: LogoutRequest) -> Result<LogoutResponse> {
        if let Some(token) = &cx.token {
            self.accounts.close_session(token)?;
        }
        Ok(LogoutResponse { message: "signed out".into() })
    }

    async fn register(self: Arc<Self>, cx: Context, request: RegisterRequest) -> Result<RegisterResponse> {
        let settings = self.accounts.settings();
        let closed = || Error::new(Code::PermissionDenied, "this panel does not accept new accounts");
        if !settings.local {
            return Err(closed());
        }
        let code = request.invite_code.filter(|code| !code.is_empty());
        let target = code.as_deref().map_or("registration".to_owned(), |code| format!("invite {code}"));
        let attempt = self.accounts.limiter.attempt(cx.address, &target)?;

        // The first account is the administrator: only for who can read the
        // log of the panel, whatever invitations remain from before.
        let first = !self.accounts.db.with(accounts::has_users)?;
        let invite = if first {
            if !code.as_deref().is_some_and(|code| self.accounts.is_setup_code(code)) {
                let message = "the first account needs the setup code that the log of the panel shows";
                return Err(Error::new(Code::PermissionDenied, message));
            }
            None
        } else {
            self.accounts.db.with(|tx| match &code {
                Some(code) => usable_invite(tx, code)?
                    .map(Some)
                    .ok_or_else(|| Error::new(Code::NotFound, "that invitation is not valid any more")),
                None if settings.registration => Ok(None),
                None => Err(closed()),
            })?
        };
        if let Some((_, Some(hash))) = &invite {
            let pin = request.invite_pin.filter(|pin| !pin.is_empty());
            let pin = pin.ok_or_else(|| Error::new(Code::InvalidArgument, "that invitation needs its PIN"))?;
            if !crypto::verify_password(pin, Some(hash.clone())).await? {
                return Err(Error::new(Code::PermissionDenied, "wrong PIN"));
            }
        }
        accounts::check_username(&request.username)?;
        accounts::check_password(&request.password)?;
        let hash = crypto::hash_password(request.password).await?;

        // Everything is checked again: somebody else may have been faster.
        let user = self.accounts.db.with(|tx| {
            if first == accounts::has_users(tx)? {
                return Err(closed());
            }
            let id = accounts::insert_local(tx, &request.username, &request.email, &hash)?;
            let mut roles = Vec::new();
            if let Some((invite, _)) = &invite {
                let used = tx.execute(
                    "UPDATE invites SET use_count = use_count + 1
                     WHERE id = ?1 AND (max_uses = 0 OR use_count < max_uses)",
                    [invite],
                )?;
                if used == 0 {
                    return Err(Error::new(Code::NotFound, "that invitation is not valid any more"));
                }
                roles = tx
                    .prepare("SELECT role_id FROM invite_roles WHERE invite_id = ?1")?
                    .query_map([invite], |row| row.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
            }
            let source = if roles.is_empty() { RoleSource::Local } else { RoleSource::Invite };
            if first {
                roles = accounts::role_ids(tx, &[ADMIN.into()])?;
            } else if roles.is_empty() {
                roles = accounts::default_roles(tx)?;
            }
            accounts::assign(tx, &id, &roles, source)?;
            Ok(accounts::find_user(tx, &id)?)
        })?;
        attempt.succeeded();
        tracing::info!("new account: {}", request.username);
        Ok(RegisterResponse { user })
    }

    async fn current(self: Arc<Self>, cx: Context, _: GetCurrentUserRequest) -> Result<GetCurrentUserResponse> {
        let caller = cx.caller()?;
        Ok(GetCurrentUserResponse {
            user: Some(caller.user.clone()),
            permissions: caller.access.permissions().to_vec(),
        })
    }

    async fn change_password(
        self: Arc<Self>,
        cx: Context,
        request: ChangePasswordRequest,
    ) -> Result<ChangePasswordResponse> {
        let user = cx.caller()?.require_session()?;
        let attempt = self.accounts.limiter.attempt(cx.address, &format!("user {}", user.username))?;
        let hash: Option<String> = self
            .accounts
            .db
            .with(|tx| tx.query_row("SELECT password_hash FROM users WHERE id = ?1", [&user.id], |row| row.get(0)))?;
        if hash.is_none() {
            return Err(Error::new(Code::FailedPrecondition, "this account does not use a password"));
        }
        if !crypto::verify_password(request.old_password, hash).await? {
            return Err(Error::new(Code::PermissionDenied, "that is not your current password"));
        }
        attempt.succeeded();
        accounts::check_password(&request.new_password)?;
        let hash = crypto::hash_password(request.new_password).await?;
        let current = cx.token.as_deref().map(crypto::sha256_hex);
        self.accounts.db.with(|tx| {
            tx.execute(
                "UPDATE users SET password_hash = ?2, updated_at = ?3 WHERE id = ?1",
                params![user.id, hash, now()],
            )?;
            // Whoever knew the old one is out.
            tx.execute("DELETE FROM sessions WHERE user_id = ?1 AND token_hash IS NOT ?2", params![user.id, current])
        })?;
        Ok(ChangePasswordResponse { message: "password changed".into() })
    }

    async fn oidc_url(self: Arc<Self>, _: Context, _: GetOidcLoginUrlRequest) -> Result<GetOidcLoginUrlResponse> {
        if self.accounts.oidc.is_none() {
            return Err(Error::new(Code::FailedPrecondition, "OIDC is not configured"));
        }
        Ok(GetOidcLoginUrlResponse { login_url: crate::oidc::LOGIN.into() })
    }

    fn describe_config(&self) -> Result<GetAuthConfigResponse> {
        let settings = self.accounts.settings();
        Ok(GetAuthConfigResponse {
            local_auth_enabled: settings.local,
            allow_registration: settings.registration,
            anonymous_access: settings.anonymous,
            session_timeout: settings.session_seconds.try_into().unwrap_or(i32::MAX),
            first_user_setup: settings.local && !self.accounts.db.with(accounts::has_users)?,
            oidc_enabled: self.accounts.oidc.is_some(),
            oidc_issuer_uri: self.accounts.oidc.as_ref().map(|oidc| oidc.issuer.clone()),
            oidc_client_id: self.accounts.oidc.as_ref().map(|oidc| oidc.client_id.clone()),
            oidc_redirect_url: self.accounts.oidc.as_ref().map(|oidc| oidc.redirect_url.clone()),
            oidc_scopes: self.accounts.oidc.as_ref().map(|oidc| oidc.scopes.clone()).unwrap_or_default(),
            oidc_role_claim: self.accounts.oidc.as_ref().map(|oidc| oidc.role_claim.clone()),
        })
    }

    async fn config(self: Arc<Self>, _: Context, _: GetAuthConfigRequest) -> Result<GetAuthConfigResponse> {
        self.describe_config()
    }

    async fn update_settings(
        self: Arc<Self>,
        _: Context,
        request: UpdateAuthSettingsRequest,
    ) -> Result<UpdateAuthSettingsResponse> {
        let old = self.accounts.settings();
        let new = config::Accounts {
            local: request.local_auth_enabled.unwrap_or(old.local),
            registration: request.allow_registration.unwrap_or(old.registration),
            anonymous: request.anonymous_access.unwrap_or(old.anonymous),
            session_seconds: request.session_timeout.map_or(old.session_seconds, i64::from),
        };
        if !(MIN_SESSION..=MAX_SESSION).contains(&new.session_seconds) {
            return Err(Error::new(Code::InvalidArgument, "sessions last from 5 minutes to 400 days"));
        }
        // Passwords stay until an administrator can sign in without them.
        if !new.local && old.local {
            let other_way = self.accounts.oidc.is_some()
                && self.accounts.db.with(|tx| accounts::has_admin(tx, Some(AuthProvider::Oidc)))?;
            if !other_way {
                let message = "without passwords, no administrator could sign in";
                return Err(Error::new(Code::FailedPrecondition, message));
            }
        }
        self.accounts.save_settings(new)?;
        Ok(UpdateAuthSettingsResponse { config: Some(self.describe_config()?) })
    }

    async fn create_invite(self: Arc<Self>, cx: Context, request: CreateInviteRequest) -> Result<CreateInviteResponse> {
        let caller = cx.caller()?;
        if request.max_uses < 0 {
            return Err(Error::new(Code::InvalidArgument, "the number of uses cannot be negative"));
        }
        let pin = match request.pin.filter(|pin| !pin.is_empty()) {
            Some(pin) => Some(crypto::hash_password(pin).await?),
            None => None,
        };
        let hours = request.expires_in_hours.filter(|hours| *hours > 0);
        let expires = hours.map(|hours| now() + i64::from(hours) * 3600);
        let id = crypto::new_id();
        let invite = self.accounts.db.with(|tx| {
            let roles = accounts::role_ids(tx, &request.roles)?;
            tx.execute(
                "INSERT INTO invites (id, code, description, pin_hash, max_uses, created_by, created_at, expires_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    id,
                    crypto::new_secret(),
                    request.description,
                    pin,
                    request.max_uses,
                    caller.user.username,
                    now(),
                    expires
                ],
            )?;
            for role in roles {
                caller.access.require_all(&accounts::role_permissions(tx, &role)?)?;
                tx.execute("INSERT INTO invite_roles VALUES (?1, ?2) ON CONFLICT DO NOTHING", [&id, &role])?;
            }
            find_invite(tx, &id)
        })?;
        Ok(CreateInviteResponse { invite: Some(invite) })
    }

    async fn list_invites(self: Arc<Self>, _: Context, _: ListInvitesRequest) -> Result<ListInvitesResponse> {
        let invites = self.accounts.db.with(|tx| {
            let invites: Vec<RegistrationInvite> = tx
                .prepare(&format!("{INVITE} ORDER BY created_at DESC"))?
                .query_map([], read_invite)?
                .collect::<rusqlite::Result<_>>()?;
            invites.into_iter().map(|invite| with_roles(tx, invite)).collect::<rusqlite::Result<_>>()
        })?;
        Ok(ListInvitesResponse { invites })
    }

    async fn get_invite(self: Arc<Self>, _: Context, request: GetInviteRequest) -> Result<GetInviteResponse> {
        Ok(GetInviteResponse { invite: Some(self.accounts.db.with(|tx| find_invite(tx, &request.id))?) })
    }

    async fn delete_invite(self: Arc<Self>, _: Context, request: DeleteInviteRequest) -> Result<DeleteInviteResponse> {
        self.accounts.db.with(|tx| tx.execute("DELETE FROM invites WHERE id = ?1", [&request.id]))?;
        Ok(DeleteInviteResponse {})
    }

    async fn validate_invite(
        self: Arc<Self>,
        _: Context,
        request: ValidateInviteRequest,
    ) -> Result<ValidateInviteResponse> {
        let found = self.accounts.db.with(|tx| {
            let Some((id, pin)) = usable_invite(tx, &request.code)? else {
                return Ok(None);
            };
            find_invite(tx, &id).map(|invite| Some((invite.description, pin.is_some())))
        })?;
        Ok(found.map_or_else(ValidateInviteResponse::default, |(description, requires_pin)| ValidateInviteResponse {
            valid: true,
            requires_pin,
            description,
        }))
    }

    async fn create_token(
        self: Arc<Self>,
        cx: Context,
        request: CreateApiTokenRequest,
    ) -> Result<CreateApiTokenResponse> {
        let user = cx.caller()?.require_session()?;
        let name = request.name.trim();
        if name.is_empty() || name.chars().count() > 100 {
            return Err(Error::new(Code::InvalidArgument, "the token needs a name of up to 100 characters"));
        }
        let (plaintext_token, id) = self.accounts.create_token(&user.id, name, request.expires_in_days)?;
        let api_token =
            self.accounts.db.with(|tx| tx.query_row(&format!("{TOKEN} WHERE id = ?1"), [&id], read_token))?;
        Ok(CreateApiTokenResponse { plaintext_token, api_token: Some(api_token) })
    }

    async fn list_tokens(self: Arc<Self>, cx: Context, _: ListApiTokensRequest) -> Result<ListApiTokensResponse> {
        let user = cx.caller()?.require_session()?;
        let api_tokens = self.accounts.db.with(|tx| {
            tx.prepare(&format!("{TOKEN} WHERE user_id = ?1 ORDER BY created_at DESC"))?
                .query_map([&user.id], read_token)?
                .collect::<rusqlite::Result<_>>()
        })?;
        Ok(ListApiTokensResponse { api_tokens })
    }

    async fn delete_token(
        self: Arc<Self>,
        cx: Context,
        request: DeleteApiTokenRequest,
    ) -> Result<DeleteApiTokenResponse> {
        let user = cx.caller()?.require_session()?;
        let gone = self
            .accounts
            .db
            .with(|tx| tx.execute("DELETE FROM api_tokens WHERE id = ?1 AND user_id = ?2", [&request.id, &user.id]))?;
        if gone == 0 {
            Err(Error::new(Code::NotFound, "there is no such token"))
        } else {
            Ok(DeleteApiTokenResponse {})
        }
    }

    async fn use_recovery_key(
        self: Arc<Self>,
        cx: Context,
        request: UseRecoveryKeyRequest,
    ) -> Result<UseRecoveryKeyResponse> {
        self.accounts.limiter.attempt(cx.address, "recovery")?;
        self.accounts.recover(&request.recovery_key)?;
        Ok(UseRecoveryKeyResponse { message: "create the first account again".into() })
    }
}

/// The id and the PIN of an invitation that still works.
fn usable_invite(tx: &Transaction, code: &str) -> rusqlite::Result<Option<(String, Option<String>)>> {
    tx.query_row(
        "SELECT id, pin_hash FROM invites WHERE code = ?1 AND (expires_at IS NULL OR expires_at > ?2)
         AND (max_uses = 0 OR use_count < max_uses)",
        params![code, now()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
}

const INVITE: &str = "SELECT id, code, description, pin_hash IS NOT NULL, max_uses, use_count, expires_at,
    created_by, created_at FROM invites";

fn read_invite(row: &Row) -> rusqlite::Result<RegistrationInvite> {
    Ok(RegistrationInvite {
        id: row.get(0)?,
        code: row.get(1)?,
        description: row.get(2)?,
        roles: Vec::new(),
        has_pin: row.get(3)?,
        max_uses: row.get(4)?,
        use_count: row.get(5)?,
        expires_at: row.get::<_, Option<i64>>(6)?.map(time),
        created_by: row.get(7)?,
        created_at: Some(time(row.get(8)?)),
    })
}

fn with_roles(tx: &Transaction, mut invite: RegistrationInvite) -> rusqlite::Result<RegistrationInvite> {
    invite.roles = tx
        .prepare_cached("SELECT r.name FROM roles r JOIN invite_roles i ON i.role_id = r.id WHERE i.invite_id = ?1")?
        .query_map([&invite.id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(invite)
}

fn find_invite(tx: &Transaction, id: &str) -> Result<RegistrationInvite> {
    let invite = tx.query_row(&format!("{INVITE} WHERE id = ?1"), [id], read_invite).optional()?;
    let invite = invite.ok_or_else(|| Error::new(Code::NotFound, "there is no such invitation"))?;
    Ok(with_roles(tx, invite)?)
}

const TOKEN: &str = "SELECT id, name, expires_at, last_used_at, created_at, user_id FROM api_tokens";

fn read_token(row: &Row) -> rusqlite::Result<ApiToken> {
    Ok(ApiToken {
        id: row.get(0)?,
        name: row.get(1)?,
        expires_at: row.get::<_, Option<i64>>(2)?.map(time),
        last_used_at: row.get::<_, Option<i64>>(3)?.map(time),
        created_at: Some(time(row.get(4)?)),
        user_id: row.get(5)?,
        ..Default::default()
    })
}
