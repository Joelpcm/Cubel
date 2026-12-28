//! Versions of Minecraft, as Mojang publishes them.

use anyhow::{Context, Result};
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

/// What it takes to run the server of a version.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Detail {
    #[serde(default)]
    java_version: Option<Java>,
    downloads: Downloads,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Java {
    major_version: u32,
}

#[derive(Debug, Deserialize)]
struct Downloads {
    server: Option<Jar>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Jar {
    pub url: String,
    pub sha1: String,
}

/// The versions of Java that there are images of.
pub const JAVAS: [u32; 5] = [8, 11, 17, 21, 25];

impl Detail {
    pub fn java(&self) -> u32 {
        // The oldest versions do not say it.
        let wanted = self.java_version.as_ref().map_or(8, |java| java.major_version);
        JAVAS.into_iter().find(|java| *java >= wanted).unwrap_or(JAVAS[JAVAS.len() - 1])
    }

    pub fn server(&self) -> Result<&Jar> {
        self.downloads.server.as_ref().context("Mojang does not publish a server of that version")
    }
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

    /// Details of a version, or `None` if there is no such version.
    pub async fn detail(&self, id: &str) -> Result<Option<Detail>> {
        let manifest = self.manifest().await?;
        let Some(version) = manifest.versions.iter().find(|version| version.id == id) else { return Ok(None) };
        let answer = self.client.get(&version.url).send().await?.error_for_status()?;
        Ok(Some(answer.json().await.with_context(|| format!("details of Minecraft {id}"))?))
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
