//! What a server needs so that people with Bedrock (phones, consoles...) can
//! join it through Geyser with their own account.

use crate::{
    catalog::Remote,
    install::{Progress, Sum},
    mods::folder_of,
    proto::ModLoader,
    rooted::{Rooted, join},
    servers::{Record, Servers},
};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::HashMap;

const GEYSER: &str = "https://download.geysermc.org/v2/projects";

#[derive(Deserialize)]
struct Build {
    downloads: HashMap<String, Published>,
}

#[derive(Deserialize)]
struct Published {
    sha256: String,
}

/// The address and the SHA-256 of the last version of something of GeyserMC.
pub async fn newest(client: &reqwest::Client, project: &str, platform: &str) -> Result<(String, String)> {
    let base = format!("{GEYSER}/{project}/versions/latest/builds/latest");
    let build: Build = client.get(&base).send().await?.error_for_status()?.json().await?;
    let own = build.downloads.get(platform).with_context(|| format!("there is no {project} for {platform}"))?;
    Ok((format!("{base}/downloads/{platform}"), own.sha256.clone()))
}

/// The mods that make Bedrock work, by the project of Modrinth and how their
/// files begin.
type Needed = &'static [(&'static str, &'static str)];

/// The folder with the settings of Floodgate, and what else is needed.
fn platform(loader: ModLoader) -> Option<(&'static str, Needed)> {
    use ModLoader::{Bukkit, Fabric, Folia, Neoforge, Paper, Purpur, Quilt, Spigot};
    match loader {
        // Geyser speaks one version of the game. These two translate the rest.
        Bukkit | Spigot | Paper | Folia | Purpur => {
            Some(("plugins/floodgate", &[("viaversion", "viaversion"), ("viabackwards", "viabackwards")]))
        }
        Fabric | Quilt => Some(("config/floodgate", &[("floodgate", "floodgate"), ("fabric-api", "fabric-api")])),
        Neoforge => Some(("config/floodgate", &[("floodgate", "floodgate")])),
        _ => None,
    }
}

fn has(files: &Rooted, folder: &str, start: &str) -> bool {
    let names = files.list(folder).unwrap_or_default();
    names.iter().map(|name| name.to_lowercase()).any(|name| name.starts_with(start) && name.ends_with(".jar"))
}

/// Install what is missing in a server. Returns the key that Floodgate and
/// Geyser share, and whether something changed.
pub async fn prepare(
    servers: &Servers,
    client: &reqwest::Client,
    record: &Record,
    progress: Progress<'_>,
) -> Result<(Vec<u8>, bool)> {
    let (config, loader) = (&record.config, record.config.mod_loader());
    let Some((settings, more)) = platform(loader) else {
        bail!("there is no Floodgate for this kind of server: use Paper, Fabric, Quilt or NeoForge");
    };
    let plugins = settings.starts_with("plugins");
    let (files, folder) = (servers.files(&config.id)?, folder_of(config)?);
    files.create_folder(folder)?;
    let mut changed = false;

    // The translators for mods are not reliable: with them, the version has to
    // be the one that Geyser speaks, unless the owner found another way.
    if !plugins && !has(&files, folder, "floodgate") && !has(&files, folder, "via") {
        let all = servers.packs.catalog.versions("modrinth", "", "geyser").await?;
        let spoken = all.iter().find(|one| one.loaders.contains(&loader) || loader == ModLoader::Quilt);
        let spoken = spoken.map(|one| one.mc_versions.clone()).unwrap_or_default();
        if !spoken.is_empty() && !spoken.contains(&config.mc_version) {
            bail!(
                "with mods, the server needs the same version of Minecraft as Geyser, which is {}, and it has {}. \
                 A Paper server works with any",
                spoken.join(" or "),
                config.mc_version
            );
        }
    }
    if plugins && !has(&files, folder, "floodgate") {
        let (url, sha256) = newest(client, "floodgate", "spigot").await?;
        let path = join(folder, "floodgate-spigot.jar");
        servers.installer.download(&url, Some(Sum::Sha256(&sha256)), &files, &path, progress).await?;
        changed = true;
    }
    for (project, start) in more {
        if has(&files, folder, start) {
            continue;
        }
        let found = servers.packs.catalog.newest_mod(project, &config.mc_version, loader).await?;
        let Some(Remote { name, url, sha1 }) = found.and_then(|found| found.file) else {
            bail!("there is no {project} for Minecraft {}", config.mc_version);
        };
        let name = crate::transfers::plain_name(&name).context("that file has a strange name")?;
        servers.installer.download(&url, Some(Sum::Sha1(&sha1)), &files, &join(folder, name), progress).await?;
        changed = true;
    }

    // Floodgate makes one if there is none, but then the server would have to
    // start before Geyser.
    let path = join(settings, "key.pem");
    let key = match files.read(&path, 1024) {
        Ok(key) if !key.is_empty() => key,
        _ => {
            let key: [u8; 16] = rand::random();
            files.create_folder(settings)?;
            files.write(&path, &key)?;
            changed = true;
            key.to_vec()
        }
    };
    // Accounts of Bedrock cannot sign what they write, and the game would
    // refuse it. It stays as the owner says if they said something.
    let (_, unsigned) = servers.edit(&config.id, |record| {
        let own = record.settings.contains_key("enforceSecureProfile");
        if !own {
            record.settings.insert("enforceSecureProfile".into(), "false".into());
        }
        Ok(!own)
    })?;
    Ok((key, changed || unsigned))
}
