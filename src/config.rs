//! Settings that come from the environment, with the names that Cubel already used.

use anyhow::{Context, Result, bail};
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    path::PathBuf,
};

#[derive(Clone, Debug)]
pub struct Config {
    pub listen: SocketAddr,
    pub data_dir: PathBuf,
    /// Believe the address of the visitor that a reverse proxy writes. Without
    /// one, anybody could write theirs.
    pub trust_proxy: bool,
    /// Encrypt what goes between the browser and the panel.
    pub https: bool,
    pub accounts: Accounts,
    pub oidc: Option<Oidc>,
}

/// How people sign in. What the panel saves later goes first.
#[derive(Clone, Debug)]
pub struct Accounts {
    pub local: bool,
    pub registration: bool,
    pub anonymous: bool,
    pub session_seconds: i64,
}

/// An external service that says who somebody is, such as Authentik or Keycloak.
#[derive(Clone, Debug, Default)]
pub struct Oidc {
    pub issuer: String,
    pub client_id: String,
    pub client_secret: Option<String>,
    /// The address of `/api/v1/auth/oidc/callback` as browsers see it.
    pub redirect_url: String,
    pub scopes: Vec<String>,
    /// The claim with the groups of the person, and the role of each group.
    pub role_claim: String,
    pub role_mapping: HashMap<String, String>,
    /// Only let in who has some role.
    pub reject_unmapped: bool,
    pub skip_tls_verify: bool,
    /// Only let in who has one of these values in this claim.
    pub required: Option<(String, Vec<String>)>,
    /// Another place with claims, asked with the token of the person.
    pub extra: Option<ExtraClaims>,
}

#[derive(Clone, Debug)]
pub struct ExtraClaims {
    pub url: String,
    /// Path inside the answer, such as `data.#.id`.
    pub key: String,
    pub name: String,
}

impl Default for Accounts {
    fn default() -> Self {
        Self { local: true, registration: false, anonymous: false, session_seconds: 86400 }
    }
}

impl Config {
    pub fn from_env() -> Result<Self> {
        Self::read(&std::env::vars().collect())
    }

    fn read(vars: &HashMap<String, String>) -> Result<Self> {
        let get = |name: &str| vars.get(name).map(|value| value.trim()).filter(|value| !value.is_empty());
        let flag = |name: &str, default: bool| match get(name).map(str::to_lowercase).as_deref() {
            None => Ok(default),
            Some("1" | "true" | "yes" | "on") => Ok(true),
            Some("0" | "false" | "no" | "off") => Ok(false),
            Some(other) => bail!("{name} must be true or false, not {other}"),
        };
        let list = |name: &str| -> Vec<String> {
            let items = get(name).unwrap_or_default().split(',').map(str::trim);
            items.filter(|item| !item.is_empty()).map(str::to_owned).collect()
        };
        let text = |name: &str| get(name).unwrap_or_default().to_owned();
        let needed = |name: &str| get(name).map(str::to_owned).with_context(|| format!("{name} is missing"));
        let oidc = if flag("CUBEL_AUTH_OIDC_ENABLED", false)? {
            let mut scopes = list("CUBEL_AUTH_OIDC_SCOPES");
            if scopes.is_empty() {
                scopes = ["profile", "email"].map(str::to_owned).into();
            }
            let values = list("CUBEL_AUTH_OIDC_REQUIRED_VALUES");
            let required = get("CUBEL_AUTH_OIDC_REQUIRED_CLAIM").map(|claim| (claim.to_owned(), values));
            if required.as_ref().is_some_and(|(_, values)| values.is_empty()) {
                bail!("CUBEL_AUTH_OIDC_REQUIRED_VALUES is missing");
            }
            let mapping = get("CUBEL_AUTH_OIDC_ROLE_MAPPING").unwrap_or("{}");
            Some(Oidc {
                issuer: needed("CUBEL_AUTH_OIDC_ISSUER_URI")?,
                client_id: needed("CUBEL_AUTH_OIDC_CLIENT_ID")?,
                client_secret: get("CUBEL_AUTH_OIDC_CLIENT_SECRET").map(str::to_owned),
                redirect_url: needed("CUBEL_AUTH_OIDC_REDIRECT_URL")?,
                scopes,
                role_claim: get("CUBEL_AUTH_OIDC_ROLE_CLAIM").unwrap_or("groups").to_owned(),
                role_mapping: serde_json::from_str(mapping).context("CUBEL_AUTH_OIDC_ROLE_MAPPING")?,
                reject_unmapped: flag("CUBEL_AUTH_OIDC_REJECT_UNMAPPED", false)?,
                skip_tls_verify: flag("CUBEL_AUTH_OIDC_SKIP_TLS_VERIFY", false)?,
                required,
                extra: get("CUBEL_AUTH_OIDC_EXTRA_CLAIMS_URL").map(|url| ExtraClaims {
                    url: url.to_owned(),
                    key: text("CUBEL_AUTH_OIDC_EXTRA_CLAIMS_KEY"),
                    name: get("CUBEL_AUTH_OIDC_EXTRA_CLAIMS_NAME").unwrap_or("extra").to_owned(),
                }),
            })
        } else {
            None
        };
        let usual = Accounts::default();
        let host: IpAddr = get("CUBEL_SERVER_HOST").unwrap_or("0.0.0.0").parse().context("CUBEL_SERVER_HOST")?;
        let port: u16 = get("CUBEL_SERVER_PORT").unwrap_or("8080").parse().context("CUBEL_SERVER_PORT")?;
        let session_seconds = match get("CUBEL_AUTH_SESSION_TIMEOUT") {
            Some(seconds) => seconds.parse().context("CUBEL_AUTH_SESSION_TIMEOUT")?,
            None => usual.session_seconds,
        };
        Ok(Self {
            listen: SocketAddr::new(host, port),
            data_dir: std::path::absolute(get("CUBEL_STORAGE_DATA_DIR").unwrap_or("data"))?,
            trust_proxy: flag("CUBEL_SERVER_TRUST_PROXY", false)?,
            https: flag("CUBEL_SERVER_HTTPS", true)?,
            accounts: Accounts {
                local: flag("CUBEL_AUTH_LOCAL_ENABLED", usual.local)?,
                registration: flag("CUBEL_AUTH_LOCAL_ALLOW_REGISTRATION", usual.registration)?,
                anonymous: flag("CUBEL_AUTH_ANONYMOUS_ACCESS", usual.anonymous)?,
                session_seconds,
            },
            oidc,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(vars: &[(&str, &str)]) -> Result<Config> {
        Config::read(&vars.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect())
    }

    #[test]
    fn a_mistake_is_an_error_and_not_the_default() {
        let usual = read(&[("CUBEL_SERVER_PORT", " ")]).unwrap();
        assert_eq!(usual.listen.to_string(), "0.0.0.0:8080");
        assert!(usual.accounts.local && !usual.accounts.anonymous && !usual.trust_proxy && usual.https);
        assert!(!read(&[("CUBEL_AUTH_LOCAL_ENABLED", "False")]).unwrap().accounts.local);
        assert!(read(&[("CUBEL_AUTH_ANONYMOUS_ACCESS", "flase")]).is_err());
        assert!(read(&[("CUBEL_SERVER_PORT", "80800")]).is_err());
        assert!(read(&[("CUBEL_AUTH_OIDC_ENABLED", "true")]).is_err());
    }
}
