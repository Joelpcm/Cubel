//! The only module that talks to the container engine: Podman without root.

use anyhow::{Context, Result, bail};
use bollard::{API_DEFAULT_VERSION, Docker};
use std::path::{Path, PathBuf};

pub struct Engine {
    podman: Docker,
}

impl Engine {
    /// Connect to Podman and check that it cannot act as root on the machine.
    pub async fn connect(socket: &Path) -> Result<Self> {
        let address = format!("unix://{}", socket.display());
        let podman = Docker::connect_with_unix(&address, 120, API_DEFAULT_VERSION)?;
        let info = podman
            .info()
            .await
            .with_context(|| format!("Podman does not answer at {}: is podman.socket running?", socket.display()))?;
        check(&info.security_options.unwrap_or_default())?;
        Ok(Self { podman })
    }

    pub async fn version(&self) -> Result<String> {
        Ok(self.podman.version().await?.version.unwrap_or_default())
    }
}

fn check(security: &[String]) -> Result<()> {
    if !security.iter().any(|option| option.split(',').any(|part| part == "name=rootless")) {
        bail!("the container engine runs as root: Cubel only works with rootless Podman");
    }
    Ok(())
}

/// Where the Podman of this user listens.
pub fn default_socket() -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map_or_else(|| PathBuf::from(format!("/run/user/{}", rustix::process::getuid().as_raw())), PathBuf::from);
    runtime.join("podman/podman.sock")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_an_engine_with_root() {
        let options = |list: &[&str]| list.iter().map(|option| option.to_string()).collect::<Vec<_>>();
        assert!(check(&options(&["name=seccomp,profile=default", "name=rootless"])).is_ok());
        assert!(check(&options(&["name=seccomp,profile=default"])).is_err());
        assert!(check(&[]).is_err());
    }
}
