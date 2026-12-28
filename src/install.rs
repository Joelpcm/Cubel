//! Puts in the folder of a server the program that its loader needs.

use crate::{
    crypto,
    engine::{Engine, HOME, Spec},
    proto::ModLoader,
    rooted::Rooted,
    settings::{Settings, text},
    versions::Versions,
};
use anyhow::{Context, Result, bail, ensure};
use digest::DynDigest;
use futures_util::StreamExt;
use reqwest::Client;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{io::Write, path::Path, sync::Arc, time::Duration};

pub type Progress<'a> = &'a (dyn Fn(String) + Send + Sync);

/// The panel's own things in the folder of a server.
pub const OWN: &str = ".cubel";
const JAR: &str = "server.jar";
/// Installers download and rebuild the game: they need room.
const INSTALLER_MB: u32 = 2048;

const PAPER: &str = "https://fill.papermc.io/v3/projects";
const PURPUR: &str = "https://api.purpurmc.org/v2/purpur";
const FABRIC: &str = "https://meta.fabricmc.net/v2/versions";
const QUILT: &str = "https://meta.quiltmc.org/v3/versions";
const FORGE: &str = "https://maven.minecraftforge.net/net/minecraftforge/forge";
const FORGE_CHOICES: &str = "https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json";
const NEOFORGE: &str = "https://maven.neoforged.net";

/// What a server has installed and how it starts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    pub loader: i32,
    pub mc_version: String,
    pub loader_version: String,
    pub java: u32,
    pub launch: Launch,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Launch {
    Jar(String),
    /// A file with the arguments, in the newest versions of Forge.
    Arguments(String),
}

/// What a server should have installed.
#[derive(Clone, Debug)]
pub struct Wanted {
    pub id: String,
    pub loader: ModLoader,
    pub mc_version: String,
    pub java: Option<u32>,
}

pub enum Sum<'a> {
    Md5(&'a str),
    Sha1(&'a str),
    Sha256(&'a str),
}

impl Sum<'_> {
    fn parts(&self) -> (Box<dyn DynDigest + Send>, &str) {
        match self {
            Self::Md5(sum) => (Box::new(md5::Md5::default()), sum),
            Self::Sha1(sum) => (Box::new(sha1::Sha1::default()), sum),
            Self::Sha256(sum) => (Box::new(sha2::Sha256::default()), sum),
        }
    }
}

pub fn java_image(java: u32) -> String {
    format!("docker.io/library/eclipse-temurin:{java}-jre")
}

/// The name of the container that runs the installer of a server.
pub fn job_name(id: &str) -> String {
    format!("cubel-install-{id}")
}

/// The loaders that the panel installs by itself.
pub fn installs(loader: ModLoader) -> bool {
    use ModLoader::*;
    matches!(loader, Vanilla | Paper | Folia | Purpur | Fabric | Quilt | Forge | Neoforge | Custom)
}

pub struct Installer {
    engine: Arc<dyn Engine>,
    pub versions: Arc<Versions>,
    client: Client,
}

#[derive(Deserialize)]
struct PaperBuild {
    id: u32,
    channel: String,
    downloads: std::collections::HashMap<String, PaperFile>,
}

#[derive(Deserialize)]
struct PaperFile {
    url: String,
    checksums: PaperSums,
}

#[derive(Deserialize)]
struct PaperSums {
    sha256: String,
}

#[derive(Deserialize)]
struct PurpurBuild {
    build: String,
    md5: String,
}

#[derive(Deserialize)]
struct Published {
    version: String,
    #[serde(default)]
    stable: Option<bool>,
    #[serde(default)]
    url: String,
}

#[derive(Deserialize)]
struct ForLoader {
    loader: Published,
}

impl Installer {
    pub fn new(engine: Arc<dyn Engine>, versions: Arc<Versions>) -> Result<Self> {
        let client = Client::builder()
            .user_agent(concat!("Cubel/", env!("CARGO_PKG_VERSION"), " (https://github.com/Joelpcm/Cubel)"))
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(60))
            .build()?;
        Ok(Self { engine, versions, client })
    }

    /// Whether what is installed is still what is wanted.
    pub fn is_ready(&self, folder: &Rooted, had: &Installed, wanted: &Wanted, settings: &Settings) -> bool {
        let pinned = text(settings, "loaderVersion").trim();
        let (Launch::Jar(file) | Launch::Arguments(file)) = &had.launch;
        had.loader == wanted.loader as i32
            && had.mc_version == wanted.mc_version
            && (pinned.is_empty() || pinned == had.loader_version)
            && wanted.java.is_none_or(|java| java == had.java)
            && (wanted.loader != ModLoader::Custom || text(settings, "customServer") == file)
            && folder.is_file(file)
    }

    pub async fn install(
        &self,
        home: &Path,
        wanted: &Wanted,
        settings: &Settings,
        progress: Progress<'_>,
    ) -> Result<Installed> {
        let folder = Rooted::open(home)?;
        let mc = wanted.mc_version.as_str();
        let pinned = Some(text(settings, "loaderVersion").trim()).filter(|version| !version.is_empty());
        let detail = self.versions.detail(mc).await.context("could not ask Mojang")?;
        let detail = detail.with_context(|| format!("there is no Minecraft {mc}"))?;
        let java = wanted.java.unwrap_or_else(|| detail.java());
        let job = Job { installer: self, home, folder: &folder, id: &wanted.id, java, progress };

        let (loader_version, launch) = match wanted.loader {
            ModLoader::Vanilla => {
                let jar = detail.server()?;
                self.download(&jar.url, Some(Sum::Sha1(&jar.sha1)), &folder, JAR, progress).await?;
                (mc.to_owned(), Launch::Jar(JAR.into()))
            }
            ModLoader::Paper => self.paper("paper", mc, pinned, &folder, progress).await?,
            ModLoader::Folia => self.paper("folia", mc, pinned, &folder, progress).await?,
            ModLoader::Purpur => {
                let build: PurpurBuild = self
                    .json(&format!("{PURPUR}/{mc}/{}", pinned.unwrap_or("latest")))
                    .await
                    .with_context(|| format!("there is no Purpur for Minecraft {mc}"))?;
                let url = format!("{PURPUR}/{mc}/{}/download", build.build);
                self.download(&url, Some(Sum::Md5(&build.md5)), &folder, JAR, progress).await?;
                (build.build, Launch::Jar(JAR.into()))
            }
            ModLoader::Fabric => {
                let loader = self.loader_for(FABRIC, "Fabric", mc, pinned).await?;
                let installer = self.newest(&format!("{FABRIC}/installer")).await?.version;
                let url = format!("{FABRIC}/loader/{mc}/{loader}/{installer}/server/jar");
                self.download(&url, None, &folder, JAR, progress).await?;
                (loader, Launch::Jar(JAR.into()))
            }
            ModLoader::Quilt => {
                let loader = self.loader_for(QUILT, "Quilt", mc, pinned).await?;
                let installer = self.newest(&format!("{QUILT}/installer")).await?;
                let sum = self.text(&format!("{}.sha1", installer.url)).await?;
                let args = ["install", "server", mc, &loader, "--download-server", "--install-dir=/data"];
                job.run(&installer.url, &sum, &args).await?;
                (loader, Launch::Jar("quilt-server-launch.jar".into()))
            }
            ModLoader::Forge => {
                let version = match pinned {
                    Some(version) => version.to_owned(),
                    None => self.forge_choice(mc).await?,
                };
                let whole = self.forge_whole(mc, &version).await?;
                let url = format!("{FORGE}/{whole}/forge-{whole}-installer.jar");
                let sum = self.text(&format!("{url}.sha1")).await?;
                job.run(&url, &sum, &["--installServer"]).await?;
                (version, forge_launch(&folder, &format!("net/minecraftforge/forge/{whole}"))?)
            }
            ModLoader::Neoforge => {
                // For 1.20.1 it was still published with the name of Forge.
                let project = if mc == "1.20.1" { "forge" } else { "neoforge" };
                let version = match pinned {
                    Some(version) => version.to_owned(),
                    None => self.neoforge_choice(project, mc).await?,
                };
                let path = format!("net/neoforged/{project}/{version}");
                let url = format!("{NEOFORGE}/releases/{path}/{project}-{version}-installer.jar");
                let sum = self.text(&format!("{url}.sha1")).await?;
                job.run(&url, &sum, &["--installServer"]).await?;
                (version, forge_launch(&folder, &path)?)
            }
            ModLoader::Custom => {
                let jar = text(settings, "customServer");
                ensure!(!jar.is_empty(), "choose the jar to run in the settings of the server");
                ensure!(folder.is_file(jar), "{jar} is not in the folder of the server");
                (String::new(), Launch::Jar(jar.to_owned()))
            }
            other => bail!("Cubel does not know how to install {}", other.as_str_name()),
        };
        Ok(Installed { loader: wanted.loader as i32, mc_version: mc.into(), loader_version, java, launch })
    }

    async fn paper(
        &self,
        project: &str,
        mc: &str,
        pinned: Option<&str>,
        folder: &Rooted,
        progress: Progress<'_>,
    ) -> Result<(String, Launch)> {
        let builds: Vec<PaperBuild> = self
            .json(&format!("{PAPER}/{project}/versions/{mc}/builds"))
            .await
            .with_context(|| format!("there is no {project} for Minecraft {mc}"))?;
        // They come from the newest to the oldest.
        let build = match pinned {
            Some(pinned) => builds.iter().find(|build| build.id.to_string() == pinned),
            None => builds.iter().find(|build| build.channel == "STABLE").or(builds.first()),
        };
        let build = build.with_context(|| format!("there is no such build of {project} for Minecraft {mc}"))?;
        if build.channel != "STABLE" {
            progress(format!("{project} has no stable build for {mc} yet: using {} {}", build.channel, build.id));
        }
        let file = build.downloads.get("server:default").context("that build has no server")?;
        self.download(&file.url, Some(Sum::Sha256(&file.checksums.sha256)), folder, JAR, progress).await?;
        Ok((build.id.to_string(), Launch::Jar(JAR.into())))
    }

    async fn loader_for(&self, api: &str, name: &str, mc: &str, pinned: Option<&str>) -> Result<String> {
        let all: Vec<ForLoader> = self.json(&format!("{api}/loader/{mc}")).await?;
        let mut all = all.into_iter().map(|item| item.loader);
        let found = match pinned {
            Some(pinned) => all.find(|loader| loader.version == pinned),
            None => {
                let all: Vec<_> = all.collect();
                // Quilt does not say which are stable, but it writes it in the name.
                let stable = |item: &&Published| item.stable.unwrap_or(!item.version.contains('-'));
                let place = all.iter().position(|item| stable(&item)).unwrap_or(0);
                all.into_iter().nth(place)
            }
        };
        found.map(|loader| loader.version).with_context(|| format!("there is no such {name} for Minecraft {mc}"))
    }

    async fn newest(&self, url: &str) -> Result<Published> {
        let all: Vec<Published> = self.json(url).await?;
        let place = all.iter().position(|item| item.stable == Some(true)).unwrap_or(0);
        all.into_iter().nth(place).context("there is no installer")
    }

    async fn forge_choice(&self, mc: &str) -> Result<String> {
        #[derive(Deserialize)]
        struct Choices {
            promos: std::collections::HashMap<String, String>,
        }
        let mut choices: Choices = self.json(FORGE_CHOICES).await?;
        let mut choose = |kind: &str| choices.promos.remove(&format!("{mc}-{kind}"));
        choose("recommended")
            .or_else(|| choose("latest"))
            .with_context(|| format!("there is no Forge for Minecraft {mc}"))
    }

    /// Some old versions carry the one of Minecraft twice.
    async fn forge_whole(&self, mc: &str, version: &str) -> Result<String> {
        let wanted = format!("{mc}-{version}");
        let list = self.text(&format!("{FORGE}/maven-metadata.xml")).await?;
        let mut all = list.lines().filter_map(|line| line.trim().strip_prefix("<version>")?.strip_suffix("</version>"));
        all.find(|whole| *whole == wanted || whole.strip_prefix(&wanted).is_some_and(|rest| rest.starts_with('-')))
            .map(str::to_owned)
            .with_context(|| format!("there is no Forge {version} for Minecraft {mc}"))
    }

    async fn neoforge_choice(&self, project: &str, mc: &str) -> Result<String> {
        #[derive(Deserialize)]
        struct All {
            versions: Vec<String>,
        }
        let all: All = self.json(&format!("{NEOFORGE}/api/maven/versions/releases/net/neoforged/{project}")).await?;
        let prefix = if project == "forge" { format!("{mc}-") } else { neoforge_prefix(mc) };
        let own: Vec<_> = all.versions.into_iter().filter(|version| version.starts_with(&prefix)).collect();
        let stable = own.iter().rev().find(|version| !version.contains("-beta") && !version.contains("-alpha"));
        stable.or(own.last()).cloned().with_context(|| format!("there is no NeoForge for Minecraft {mc}"))
    }

    async fn json<T: DeserializeOwned>(&self, url: &str) -> Result<T> {
        let answer = self.client.get(url).timeout(Duration::from_secs(30)).send().await?.error_for_status()?;
        answer.json().await.with_context(|| format!("the answer of {url}"))
    }

    async fn text(&self, url: &str) -> Result<String> {
        let answer = self.client.get(url).timeout(Duration::from_secs(30)).send().await?.error_for_status()?;
        Ok(answer.text().await?.trim().to_owned())
    }

    /// Download a file into the folder of a server. Only what is as published
    /// takes its place.
    pub async fn download(
        &self,
        url: &str,
        sum: Option<Sum<'_>>,
        folder: &Rooted,
        path: &str,
        progress: Progress<'_>,
    ) -> Result<()> {
        progress(format!("downloading {url}"));
        let answer = self.client.get(url).send().await?.error_for_status()?;
        let mut parts = sum.as_ref().map(Sum::parts);
        let mut file = folder.create(path)?;
        let mut pieces = answer.bytes_stream();
        while let Some(piece) = pieces.next().await {
            let piece = piece?;
            if let Some((digest, _)) = &mut parts {
                digest.update(&piece);
            }
            file.write_all(&piece)?;
        }
        if let Some((digest, wanted)) = parts {
            let got = hex::encode(digest.finalize());
            ensure!(got.eq_ignore_ascii_case(wanted.trim()), "{url} is not what was published");
        }
        file.finish()?;
        Ok(())
    }
}

/// What the installers that are programs need.
struct Job<'a> {
    installer: &'a Installer,
    home: &'a Path,
    folder: &'a Rooted,
    id: &'a str,
    java: u32,
    progress: Progress<'a>,
}

impl Job<'_> {
    /// Run an installer in a container that only sees the folder of the server.
    async fn run(&self, url: &str, sha1: &str, args: &[&str]) -> Result<()> {
        let path = format!("{OWN}/installer.jar");
        self.installer.download(url, Some(Sum::Sha1(sha1)), self.folder, &path, self.progress).await?;
        let engine = &self.installer.engine;
        let image = java_image(self.java);
        engine.pull(&image, self.progress).await?;
        (self.progress)("running the installer, which can take some minutes".into());
        let name = job_name(self.id);
        let jar = format!("{HOME}/{path}");
        let command = ["java", "-jar", jar.as_str()].iter().chain(args).map(|arg| arg.to_string()).collect();
        let spec = Spec {
            name: name.clone(),
            image,
            command,
            home: self.home.to_owned(),
            memory_mb: INSTALLER_MB,
            fingerprint: crypto::new_id(),
            ..Default::default()
        };
        engine.run(&spec).await?;
        let mut last = String::new();
        let mut lines = engine.lines(&name, 1000);
        while let Some((_, line)) = lines.next().await {
            (self.progress)(line.clone());
            last = line;
        }
        let state = engine.state(&name).await?;
        engine.remove(&name).await?;
        let _ = self.folder.remove(&path);
        match state {
            Some(state) if !state.running && state.exit_code == 0 => Ok(()),
            _ => bail!("the installer failed: {last}"),
        }
    }
}

/// `1.21.4` is `21.4.`, and from 2026 `26.1` is `26.1.0.`.
fn neoforge_prefix(mc: &str) -> String {
    let new = !mc.starts_with("1.");
    let rest = mc.strip_prefix("1.").unwrap_or(mc);
    let whole = rest.matches('.').count() == if new { 2 } else { 1 };
    if whole { format!("{rest}.") } else { format!("{rest}.0.") }
}

fn forge_launch(folder: &Rooted, path: &str) -> Result<Launch> {
    let file = format!("libraries/{path}/unix_args.txt");
    if folder.is_file(&file) {
        return Ok(Launch::Arguments(file));
    }
    // Before 1.17 it leaves a jar next to that of the game.
    let mut jars: Vec<_> = folder
        .list("")?
        .into_iter()
        .filter(|name| name.starts_with("forge-") && name.ends_with(".jar") && !name.contains("installer"))
        .collect();
    jars.sort_by_key(|name| !name.contains("universal"));
    jars.into_iter().next().map(Launch::Jar).context("the installer left nothing to run")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neoforge_names_its_versions_after_those_of_the_game() {
        for (mc, prefix) in
            [("1.21", "21.0."), ("1.21.4", "21.4."), ("1.21.11", "21.11."), ("26.1", "26.1.0."), ("26.1.2", "26.1.2.")]
        {
            assert_eq!(neoforge_prefix(mc), prefix);
        }
    }
}
