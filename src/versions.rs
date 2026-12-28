//! Versions of Minecraft, as Mojang publishes them.

use anyhow::Result;
use serde::Deserialize;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

const MANIFEST: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const FRESH: Duration = Duration::from_secs(3600);

#[derive(Debug, Deserialize)]
pub struct Manifest {
    pub latest: Latest,
    pub versions: Vec<Version>,
}

#[derive(Debug, Deserialize)]
pub struct Latest {
    pub release: String,
}

#[derive(Debug, Deserialize)]
pub struct Version {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(rename = "releaseTime")]
    pub release_time: String,
    pub url: String,
}

pub struct Versions {
    client: reqwest::Client,
    address: String,
    /// While one request is under way the others wait for it.
    known: Mutex<Option<(Instant, Arc<Manifest>)>>,
}

impl Versions {
    pub fn new() -> Result<Self> {
        Self::at(MANIFEST)
    }

    pub fn at(address: impl Into<String>) -> Result<Self> {
        let client = reqwest::Client::builder().timeout(Duration::from_secs(10)).build()?;
        Ok(Self { client, address: address.into(), known: Mutex::default() })
    }

    pub async fn manifest(&self) -> Result<Arc<Manifest>> {
        let mut known = self.known.lock().await;
        if let Some((at, manifest)) = known.as_ref().filter(|(at, _)| at.elapsed() < FRESH) {
            let _ = at;
            return Ok(manifest.clone());
        }
        let fetched =
            async { self.client.get(&self.address).send().await?.error_for_status()?.json::<Manifest>().await };
        match (fetched.await, known.as_ref()) {
            (Ok(manifest), _) => {
                let manifest = Arc::new(manifest);
                *known = Some((Instant::now(), manifest.clone()));
                Ok(manifest)
            }
            // An old list is better than none while Mojang does not answer.
            (Err(error), Some((_, old))) => {
                tracing::warn!("could not refresh the versions of Minecraft: {error}");
                Ok(old.clone())
            }
            (Err(error), None) => Err(error.into()),
        }
    }
}
