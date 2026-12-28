//! Signing in through an external service that speaks OpenID Connect.

use crate::{
    accounts::{self, Accounts},
    config, crypto,
    db::now,
    proto::{AuthProvider, RoleSource},
};
use anyhow::{Context, Result, ensure};
use axum::{
    Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use openidconnect::{
    AsyncHttpClient, AuthenticationFlow, AuthorizationCode, ClientId, ClientSecret, CsrfToken, HttpRequest,
    HttpResponse, IssuerUrl, Nonce, OAuth2TokenResponse, PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, Scope,
    TokenResponse,
    core::{CoreClient, CoreProviderMetadata, CoreResponseType},
};
use parking_lot::Mutex;
use rusqlite::{OptionalExtension, Transaction, params};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::{
    collections::HashMap,
    pin::Pin,
    sync::Arc,
    time::{Duration, Instant},
};

pub const LOGIN: &str = "/api/v1/auth/oidc/login";
const CALLBACK: &str = "/api/v1/auth/oidc/callback";
const COOKIE: &str = "cubel_oidc";
/// How long somebody has to sign in on the other side.
const PATIENCE: Duration = Duration::from_secs(600);
const MAX_WAITING: usize = 1000;

struct Oidc {
    accounts: Arc<Accounts>,
    config: config::Oidc,
    http: Http,
    provider: tokio::sync::Mutex<Option<(CoreProviderMetadata, Instant)>>,
    /// Those who left to sign in, by the state they must come back with.
    waiting: Mutex<HashMap<String, Waiting>>,
}

struct Waiting {
    since: Instant,
    nonce: Nonce,
    verifier: PkceCodeVerifier,
}

/// Why somebody was not let in, as the login page knows it.
struct Refused(&'static str);

pub fn router(accounts: &Arc<Accounts>, config: &config::Oidc) -> Router {
    if config.skip_tls_verify {
        tracing::warn!("OIDC: anybody in between can pretend to be the provider, as its certificate is not checked");
    }
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        // Following them could send secrets somewhere else.
        .redirect(reqwest::redirect::Policy::none())
        .tls_danger_accept_invalid_certs(config.skip_tls_verify)
        .build()
        .expect("the client only fails without a TLS library");
    let state = Oidc {
        accounts: accounts.clone(),
        config: config.clone(),
        http: Http(http),
        provider: Default::default(),
        waiting: Mutex::default(),
    };
    Router::new().route(LOGIN, get(login)).route(CALLBACK, get(callback)).with_state(Arc::new(state))
}

fn back(error: &str) -> Response {
    Redirect::to(&format!("/login?error={error}")).into_response()
}

fn with_cookie(mut response: Response, value: &str, seconds: u64, secure: bool) -> Response {
    let secure = if secure { "; Secure" } else { "" };
    let cookie = format!("{COOKIE}={value}; Path=/api/v1/auth/oidc; Max-Age={seconds}; HttpOnly; SameSite=Lax{secure}");
    if let Ok(cookie) = cookie.parse() {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

async fn login(State(oidc): State<Arc<Oidc>>) -> Response {
    match oidc.start().await {
        Ok((url, state)) => {
            let answer = Redirect::to(&url).into_response();
            with_cookie(answer, &state, PATIENCE.as_secs(), oidc.config.redirect_url.starts_with("https:"))
        }
        Err(error) => {
            tracing::error!("OIDC: the provider does not answer: {error:#}");
            back("provider_unavailable")
        }
    }
}

#[derive(Deserialize)]
struct Answer {
    #[serde(default)]
    state: String,
    #[serde(default)]
    code: String,
    error: Option<String>,
}

async fn callback(State(oidc): State<Arc<Oidc>>, headers: HeaderMap, Query(answer): Query<Answer>) -> Response {
    // The state must belong to this browser: otherwise a link could sign
    // somebody in with the account of another person.
    let cookies = headers.get_all(header::COOKIE).iter().filter_map(|value| value.to_str().ok());
    let mut cookies = cookies.flat_map(|value| value.split(';')).filter_map(|cookie| cookie.trim().split_once('='));
    let own = cookies.any(|(name, value)| name == COOKIE && !value.is_empty() && value == answer.state);
    let waiting = oidc.waiting.lock().remove(&answer.state).filter(|waiting| waiting.since.elapsed() < PATIENCE);
    let Some(waiting) = waiting.filter(|_| own) else {
        return (StatusCode::BAD_REQUEST, "This sign in expired or started in another browser: try again.")
            .into_response();
    };
    let response = if let Some(error) = answer.error {
        tracing::warn!("OIDC: the provider refused: {error}");
        back("access_denied")
    } else {
        match oidc.finish(waiting, answer.code).await {
            // After the # it never reaches the log of a server.
            Ok(Ok(token)) => Redirect::to(&format!("/login#token={token}")).into_response(),
            Ok(Err(Refused(reason))) => back(reason),
            Err(error) => {
                tracing::error!("OIDC: {error:#}");
                back("sso_failed")
            }
        }
    };
    with_cookie(response, "", 0, oidc.config.redirect_url.starts_with("https:"))
}

struct Http(reqwest::Client);

impl<'c> AsyncHttpClient<'c> for Http {
    type Error = reqwest::Error;
    type Future = Pin<Box<dyn Future<Output = reqwest::Result<HttpResponse>> + Send + 'c>>;

    fn call(&'c self, request: HttpRequest) -> Self::Future {
        Box::pin(async move {
            let mut answer = self.0.execute(request.try_into()?).await?;
            let (status, headers) = (answer.status(), std::mem::take(answer.headers_mut()));
            let mut out = HttpResponse::new(answer.bytes().await?.to_vec());
            *out.status_mut() = status;
            *out.headers_mut() = headers;
            Ok(out)
        })
    }
}

/// The client, once it knows where the provider is. A macro because its type
/// says which of its many parts are set.
macro_rules! client {
    ($oidc:expr, $provider:expr) => {
        CoreClient::from_provider_metadata(
            $provider,
            ClientId::new($oidc.config.client_id.clone()),
            $oidc.config.client_secret.clone().map(ClientSecret::new),
        )
        .set_redirect_uri(RedirectUrl::new($oidc.config.redirect_url.clone())?)
    };
}

impl Oidc {
    async fn provider(&self) -> Result<CoreProviderMetadata> {
        let mut known = self.provider.lock().await;
        // Not for ever: providers change their keys.
        if let Some((provider, _)) = known.as_ref().filter(|(_, at)| at.elapsed() < Duration::from_secs(300)) {
            return Ok(provider.clone());
        }
        let issuer = IssuerUrl::new(self.config.issuer.clone())?;
        let provider = CoreProviderMetadata::discover_async(issuer, &self.http).await?;
        *known = Some((provider.clone(), Instant::now()));
        Ok(provider)
    }

    async fn start(&self) -> Result<(String, String)> {
        let client = client!(self, self.provider().await?);
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let flow = AuthenticationFlow::<CoreResponseType>::AuthorizationCode;
        let mut request = client.authorize_url(flow, CsrfToken::new_random, Nonce::new_random);
        for scope in self.config.scopes.iter().filter(|scope| *scope != "openid") {
            request = request.add_scope(Scope::new(scope.clone()));
        }
        let (url, state, nonce) = request.set_pkce_challenge(challenge).url();
        let state = state.into_secret();
        let mut waiting = self.waiting.lock();
        waiting.retain(|_, waiting| waiting.since.elapsed() < PATIENCE);
        ensure!(waiting.len() < MAX_WAITING, "too many people are signing in at once");
        waiting.insert(state.clone(), Waiting { since: Instant::now(), nonce, verifier });
        Ok((url.into(), state))
    }

    async fn finish(&self, waiting: Waiting, code: String) -> Result<Result<String, Refused>> {
        let provider = self.provider().await?;
        let client = client!(self, provider.clone());
        let answer = client
            .exchange_code(AuthorizationCode::new(code))?
            .set_pkce_verifier(waiting.verifier)
            .request_async(&self.http)
            .await
            .context("the code was not accepted")?;
        let id = answer.id_token().context("the provider did not say who it is")?;
        let subject = id.claims(&client.id_token_verifier(), &waiting.nonce)?.subject().to_string();
        // Its signature is right: now everything it says, not only what the library knows.
        let raw = id.to_string();
        let body = raw.split('.').nth(1).context("not a token")?;
        let mut claims: Map<String, Value> = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(body)?)?;

        let access = answer.access_token().secret();
        if let Some(url) = provider.userinfo_endpoint() {
            // Some providers only put the groups here.
            match self.fetch(url.as_str(), access).await {
                Ok(Value::Object(more)) if more.get("sub").and_then(Value::as_str) == Some(&subject) => {
                    for (name, value) in more {
                        claims.entry(name).or_insert(value);
                    }
                }
                Ok(_) => tracing::warn!("OIDC: the details are of somebody else, ignoring them"),
                Err(error) => tracing::warn!("OIDC: could not get the details of the person: {error:#}"),
            }
        }
        if let Some(extra) = &self.config.extra {
            match self.fetch(&extra.url, access).await.map(|value| pick(&value, &extra.key)) {
                Ok(Some(value)) => drop(claims.insert(extra.name.clone(), value)),
                Ok(None) => return Ok(Err(Refused("membership_check_failed"))),
                Err(error) => {
                    tracing::error!("OIDC: could not get the extra claims: {error:#}");
                    return Ok(Err(Refused("membership_check_failed")));
                }
            }
        }
        if let Some((claim, values)) = &self.config.required
            && !texts(claims.get(claim)).iter().any(|value| values.contains(value))
        {
            return Ok(Err(Refused("access_denied")));
        }
        let roles = self.roles(&claims);
        if roles.is_empty() && self.config.reject_unmapped {
            return Ok(Err(Refused("no_mapped_roles")));
        }

        let text = |name: &str| claims.get(name).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty());
        let email = text("email");
        let name = text("preferred_username").or(text("name")).or(email).unwrap_or(&subject);
        let name: String = name.chars().filter(|c| !c.is_control()).take(64).collect();
        let user = self.accounts.db.with(|tx| save(tx, &self.config.issuer, &subject, &name, email, &roles))?;
        let Some(user) = user else {
            return Ok(Err(Refused("access_denied")));
        };
        tracing::info!("OIDC: {name} signed in");
        Ok(Ok(self.accounts.open_session(&user)?.0))
    }

    async fn fetch(&self, url: &str, access: &str) -> Result<Value> {
        Ok(self.http.0.get(url).bearer_auth(access).send().await?.error_for_status()?.json().await?)
    }

    /// The roles that the groups of the person give.
    fn roles(&self, claims: &Map<String, Value>) -> Vec<String> {
        let groups = texts(claims.get(&self.config.role_claim));
        if self.config.role_mapping.is_empty() {
            return groups;
        }
        let of = |group: &String| {
            let mut mapping = self.config.role_mapping.iter();
            mapping.find(|(name, _)| name.eq_ignore_ascii_case(group)).map(|(_, role)| role.clone())
        };
        groups.iter().filter_map(of).collect()
    }
}

/// The texts of a claim: one, a list, or a list written as text.
fn texts(claim: Option<&Value>) -> Vec<String> {
    match claim {
        Some(Value::Array(items)) => items.iter().flat_map(|item| texts(Some(item))).collect(),
        Some(Value::String(text)) => serde_json::from_str(text).unwrap_or_else(|_| vec![text.clone()]),
        Some(Value::Number(number)) => vec![number.to_string()],
        Some(Value::Bool(value)) => vec![value.to_string()],
        _ => Vec::new(),
    }
}

/// Part of a value: `a.b` goes inside, and `#` takes every item of a list.
fn pick(value: &Value, path: &str) -> Option<Value> {
    if path.is_empty() {
        return Some(value.clone());
    }
    let (first, rest) = path.split_once('.').unwrap_or((path, ""));
    match value {
        Value::Array(items) if first == "#" => {
            Some(Value::Array(items.iter().filter_map(|item| pick(item, rest)).collect()))
        }
        Value::Array(items) => pick(items.get(first.parse::<usize>().ok()?)?, rest),
        _ => pick(value.get(first)?, rest),
    }
}

/// The account of a person, created the first time. None if it was turned off.
fn save(
    tx: &Transaction,
    issuer: &str,
    subject: &str,
    name: &str,
    email: Option<&str>,
    roles: &[String],
) -> rusqlite::Result<Option<String>> {
    let found: Option<(String, bool)> = tx
        .query_row(
            "SELECT id, active FROM users WHERE oidc_issuer = ?1 AND oidc_subject = ?2",
            [issuer, subject],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let id = match found {
        Some((_, false)) => return Ok(None),
        Some((id, true)) => {
            tx.execute("UPDATE users SET email = coalesce(?2, email) WHERE id = ?1", params![id, email])?;
            id
        }
        None => {
            let id = crypto::new_id();
            let provider = AuthProvider::Oidc as i32;
            let taken: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM users WHERE username = ?1 AND provider = ?2)",
                params![name, provider],
                |row| row.get(0),
            )?;
            let name = if taken { format!("{name} ({})", &id[..4]) } else { name.to_owned() };
            tx.execute(
                "INSERT INTO users (id, username, provider, email, oidc_issuer, oidc_subject, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
                params![id, name, provider, email, issuer, subject, now()],
            )?;
            // As given here, so that they stay whatever the provider says.
            accounts::assign(tx, &id, &accounts::default_roles(tx)?, RoleSource::Local)?;
            id
        }
    };
    let mut given = Vec::new();
    for role in roles {
        given.extend(accounts::role_id(tx, role)?);
    }
    tx.execute("DELETE FROM user_roles WHERE user_id = ?1 AND source = ?2", params![id, RoleSource::Oidc as i32])?;
    accounts::assign(tx, &id, &given, RoleSource::Oidc)?;
    Ok(Some(id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finds_claims_wherever_they_are() {
        let guilds = json!([{ "id": "1" }, { "id": "2" }]);
        assert_eq!(texts(pick(&guilds, "#.id").as_ref()), ["1", "2"]);
        assert_eq!(pick(&json!({ "a": { "b": 3 } }), "a.b"), Some(json!(3)));
        assert_eq!(pick(&guilds, "a.b"), None);
        assert_eq!(texts(Some(&json!("[\"x\",\"y\"]"))), ["x", "y"]);
        assert_eq!(texts(Some(&json!("admins"))), ["admins"]);
        assert!(texts(None).is_empty());
    }
}
