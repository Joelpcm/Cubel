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
    pub accounts: Accounts,
}

/// How people sign in. What the panel saves later goes first.
#[derive(Clone, Debug)]
pub struct Accounts {
    pub local: bool,
    pub registration: bool,
    pub anonymous: bool,
    pub session_seconds: i64,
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
            accounts: Accounts {
                local: flag("CUBEL_AUTH_LOCAL_ENABLED", usual.local)?,
                registration: flag("CUBEL_AUTH_LOCAL_ALLOW_REGISTRATION", usual.registration)?,
                anonymous: flag("CUBEL_AUTH_ANONYMOUS_ACCESS", usual.anonymous)?,
                session_seconds,
            },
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
        assert!(usual.accounts.local && !usual.accounts.anonymous && !usual.trust_proxy);
        assert!(!read(&[("CUBEL_AUTH_LOCAL_ENABLED", "False")]).unwrap().accounts.local);
        assert!(read(&[("CUBEL_AUTH_ANONYMOUS_ACCESS", "flase")]).is_err());
        assert!(read(&[("CUBEL_SERVER_PORT", "80800")]).is_err());
    }
}
