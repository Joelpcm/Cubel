//! Modpacks and mods that others publish: Modrinth, and CurseForge with the
//! key of the owner of the panel.

use crate::{
    Timestamp,
    proto::{FoundMod, IndexedModpack, ModLoader, ReleaseType},
};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, RequestBuilder};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

pub const MODRINTH: &str = "https://api.modrinth.com/v2";
pub const CURSEFORGE: &str = "https://api.curseforge.com/v1";
const MINECRAFT: u32 = 432;
const MODPACKS: u32 = 4471;
const MODS: u32 = 6;
/// Most that CurseForge gives at once.
const PAGE: usize = 50;

/// Where a file is published, and how to know it is that one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    pub name: String,
    pub url: String,
    pub sha1: String,
}

#[derive(Clone, Debug)]
pub struct Version {
    pub id: String,
    pub project: String,
    pub name: String,
    pub number: String,
    pub kind: ReleaseType,
    pub date: Option<Timestamp>,
    pub mc_versions: Vec<String>,
    pub loaders: Vec<ModLoader>,
    /// Nothing if its author does not let other programs download it.
    pub file: Option<Remote>,
    /// Projects that it needs.
    pub needs: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Search<'a> {
    pub query: &'a str,
    pub mc_version: &'a str,
    pub loader: &'a str,
    pub offset: usize,
    pub limit: usize,
}

pub struct Catalog {
    client: Client,
    modrinth: String,
    curseforge: String,
}

pub fn loader_of(name: &str) -> Option<ModLoader> {
    Some(match name.to_lowercase().as_str() {
        "forge" => ModLoader::Forge,
        "neoforge" => ModLoader::Neoforge,
        "fabric" => ModLoader::Fabric,
        "quilt" => ModLoader::Quilt,
        _ => return None,
    })
}

/// The kinds of files of Modrinth that a loader can run, its own first.
pub fn accepts(loader: ModLoader) -> &'static [&'static str] {
    use ModLoader::*;
    match loader {
        Fabric => &["fabric"],
        Quilt => &["quilt", "fabric"],
        Forge => &["forge"],
        Neoforge => &["neoforge"],
        Paper | Purpur => &["paper", "spigot", "bukkit", "purpur"],
        Folia => &["folia"],
        _ => &[],
    }
}

fn time(text: &str) -> Option<Timestamp> {
    let at = chrono::DateTime::parse_from_rfc3339(text).ok()?;
    Some(Timestamp { seconds: at.timestamp(), nanos: 0 })
}

/// Both services write `null` where there is nothing.
fn or_default<'de, D: Deserializer<'de>, T: Deserialize<'de> + Default>(from: D) -> Result<T, D::Error> {
    Ok(Option::deserialize(from)?.unwrap_or_default())
}

mod modrinth {
    use super::*;

    #[derive(Deserialize)]
    pub struct Found {
        pub hits: Vec<Hit>,
        pub total_hits: i32,
    }

    #[derive(Deserialize)]
    pub struct Hit {
        pub project_id: String,
        pub slug: String,
        pub title: String,
        #[serde(deserialize_with = "or_default")]
        pub description: String,
        #[serde(default)]
        pub categories: Vec<String>,
        #[serde(default)]
        pub versions: Vec<String>,
        pub downloads: i64,
        #[serde(default, deserialize_with = "or_default")]
        pub icon_url: String,
        pub date_modified: String,
    }

    #[derive(Deserialize)]
    pub struct Project {
        pub id: String,
        pub slug: String,
        pub project_type: String,
        pub title: String,
        #[serde(default, deserialize_with = "or_default")]
        pub description: String,
        #[serde(default, deserialize_with = "or_default")]
        pub body: String,
        #[serde(default)]
        pub categories: Vec<String>,
        #[serde(default)]
        pub loaders: Vec<String>,
        #[serde(default)]
        pub game_versions: Vec<String>,
        pub downloads: i64,
        #[serde(default, deserialize_with = "or_default")]
        pub icon_url: String,
        pub updated: String,
        #[serde(default)]
        pub server_side: String,
    }

    #[derive(Deserialize)]
    pub struct Version {
        pub id: String,
        pub project_id: String,
        pub name: String,
        pub version_number: String,
        pub version_type: String,
        pub date_published: String,
        pub game_versions: Vec<String>,
        pub loaders: Vec<String>,
        pub files: Vec<File>,
        #[serde(default)]
        pub dependencies: Vec<Dependency>,
    }

    #[derive(Deserialize)]
    pub struct File {
        pub hashes: HashMap<String, String>,
        pub url: String,
        pub filename: String,
        pub primary: bool,
    }

    #[derive(Deserialize)]
    pub struct Dependency {
        pub project_id: Option<String>,
        pub dependency_type: String,
    }
}

mod curseforge {
    use super::*;

    #[derive(Deserialize)]
    pub struct Data<T> {
        pub data: T,
        #[serde(default)]
        pub pagination: Pagination,
    }

    #[derive(Default, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct Pagination {
        pub total_count: i32,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct Mod {
        pub id: u32,
        pub name: String,
        pub slug: String,
        #[serde(default)]
        pub class_id: Option<u32>,
        #[serde(default, deserialize_with = "or_default")]
        pub links: Links,
        #[serde(default, deserialize_with = "or_default")]
        pub summary: String,
        #[serde(default)]
        pub download_count: f64,
        #[serde(default)]
        pub categories: Vec<Category>,
        #[serde(default)]
        pub logo: Option<Logo>,
        #[serde(default, deserialize_with = "or_default")]
        pub latest_files_indexes: Vec<Index>,
        #[serde(default)]
        pub date_modified: String,
    }

    #[derive(Default, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct Links {
        #[serde(default, deserialize_with = "or_default")]
        pub website_url: String,
    }

    #[derive(Deserialize)]
    pub struct Category {
        pub name: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct Logo {
        #[serde(default, deserialize_with = "or_default")]
        pub thumbnail_url: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct Index {
        pub game_version: String,
        #[serde(default)]
        pub mod_loader: Option<u32>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct File {
        pub id: u32,
        pub mod_id: u32,
        pub display_name: String,
        pub file_name: String,
        pub release_type: u32,
        pub file_date: String,
        #[serde(default)]
        pub hashes: Vec<Hash>,
        #[serde(default)]
        pub download_url: Option<String>,
        #[serde(default)]
        pub game_versions: Vec<String>,
        #[serde(default)]
        pub is_server_pack: Option<bool>,
    }

    #[derive(Deserialize)]
    pub struct Hash {
        pub value: String,
        pub algo: u32,
    }
}

const CF_LOADERS: [(u32, ModLoader); 4] =
    [(1, ModLoader::Forge), (4, ModLoader::Fabric), (5, ModLoader::Quilt), (6, ModLoader::Neoforge)];

/// A name such as `forge`, the way the web writes the loaders.
pub fn loader_name(loader: ModLoader) -> String {
    loader.as_str_name().trim_start_matches("MOD_LOADER_").to_lowercase()
}

fn newest_first(versions: &mut [String]) {
    let numbers =
        |version: &String| version.split('.').map(|part| part.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>();
    versions.sort_by_key(|version| std::cmp::Reverse(numbers(version)));
}

impl From<modrinth::Project> for IndexedModpack {
    fn from(own: modrinth::Project) -> Self {
        let mut game_versions = own.game_versions;
        newest_first(&mut game_versions);
        Self {
            id: format!("modrinth:{}", own.id),
            website_url: format!("https://modrinth.com/modpack/{}", own.slug),
            indexer_id: own.id,
            indexer: "modrinth".into(),
            name: own.title,
            slug: own.slug,
            summary: own.description,
            description: own.body,
            logo_url: own.icon_url,
            download_count: own.downloads.try_into().unwrap_or(i32::MAX),
            categories: own.categories,
            mc_version: game_versions.first().cloned().unwrap_or_default(),
            game_versions,
            mod_loaders: own.loaders.iter().filter_map(|name| loader_of(name)).map(loader_name).collect(),
            date_modified: time(&own.updated),
            ..Default::default()
        }
    }
}

impl From<modrinth::Hit> for IndexedModpack {
    fn from(own: modrinth::Hit) -> Self {
        // The loaders come among the categories.
        let (loaders, categories): (Vec<_>, Vec<_>) =
            own.categories.into_iter().partition(|name| loader_of(name).is_some());
        modrinth::Project {
            id: own.project_id,
            slug: own.slug,
            project_type: "modpack".into(),
            title: own.title,
            description: own.description,
            body: String::new(),
            categories,
            loaders,
            game_versions: own.versions,
            downloads: own.downloads,
            icon_url: own.icon_url,
            updated: own.date_modified,
            server_side: String::new(),
        }
        .into()
    }
}

impl From<modrinth::Version> for Version {
    fn from(own: modrinth::Version) -> Self {
        let mut files = own.files;
        let main = files.iter().position(|file| file.primary).unwrap_or(0);
        let file = (main < files.len()).then(|| files.swap_remove(main));
        Self {
            id: own.id,
            project: own.project_id,
            name: own.name,
            number: own.version_number,
            kind: match own.version_type.as_str() {
                "release" => ReleaseType::Release,
                "beta" => ReleaseType::Beta,
                _ => ReleaseType::Alpha,
            },
            date: time(&own.date_published),
            mc_versions: own.game_versions,
            loaders: own.loaders.iter().filter_map(|name| loader_of(name)).collect(),
            file: file.and_then(|mut file| {
                let sha1 = file.hashes.remove("sha1")?;
                Some(Remote { name: file.filename, url: file.url, sha1 })
            }),
            needs: own
                .dependencies
                .into_iter()
                .filter(|needed| needed.dependency_type == "required")
                .filter_map(|needed| needed.project_id)
                .collect(),
        }
    }
}

impl From<curseforge::Mod> for IndexedModpack {
    fn from(own: curseforge::Mod) -> Self {
        let mut game_versions: Vec<_> = own.latest_files_indexes.iter().map(|file| file.game_version.clone()).collect();
        newest_first(&mut game_versions);
        game_versions.dedup();
        let loaders = own.latest_files_indexes.iter().filter_map(|file| file.mod_loader);
        let mod_loaders = CF_LOADERS.iter().filter(|(id, _)| loaders.clone().any(|own| own == *id));
        Self {
            id: format!("curseforge:{}", own.id),
            indexer_id: own.id.to_string(),
            indexer: "curseforge".into(),
            name: own.name,
            slug: own.slug,
            summary: own.summary,
            logo_url: own.logo.map(|logo| logo.thumbnail_url).unwrap_or_default(),
            website_url: own.links.website_url,
            download_count: own.download_count as i32,
            categories: own.categories.into_iter().map(|category| category.name).collect(),
            mod_loaders: mod_loaders.map(|(_, loader)| loader_name(*loader)).collect(),
            mc_version: game_versions.first().cloned().unwrap_or_default(),
            game_versions,
            date_modified: time(&own.date_modified),
            ..Default::default()
        }
    }
}

impl From<curseforge::File> for Version {
    fn from(own: curseforge::File) -> Self {
        let sha1 = own.hashes.into_iter().find(|hash| hash.algo == 1).map(|hash| hash.value);
        let (loaders, mc_versions): (Vec<_>, Vec<_>) =
            own.game_versions.into_iter().partition(|name| !name.starts_with(char::is_numeric));
        Self {
            id: own.id.to_string(),
            project: own.mod_id.to_string(),
            number: own.display_name.clone(),
            name: own.display_name,
            kind: match own.release_type {
                1 => ReleaseType::Release,
                2 => ReleaseType::Beta,
                _ => ReleaseType::Alpha,
            },
            date: time(&own.file_date),
            mc_versions,
            loaders: loaders.iter().filter_map(|name| loader_of(name)).collect(),
            file: own.download_url.filter(|url| !url.is_empty()).zip(sha1).map(|(url, sha1)| Remote {
                name: own.file_name,
                url,
                sha1,
            }),
            needs: Vec::new(),
        }
    }
}

/// A file that CurseForge published and what it is.
pub struct Piece {
    pub version: Version,
    pub file_name: String,
    /// Where it goes in a server: resource packs and mods are different.
    pub is_mod: bool,
    pub title: String,
    pub website: String,
}

impl Catalog {
    pub fn new() -> Result<Self> {
        Self::at(MODRINTH, CURSEFORGE)
    }

    pub fn at(modrinth: &str, curseforge: &str) -> Result<Self> {
        let client = Client::builder()
            .user_agent(concat!("Cubel/", env!("CARGO_PKG_VERSION"), " (https://github.com/Joelpcm/Cubel)"))
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self { client, modrinth: modrinth.into(), curseforge: curseforge.into() })
    }

    async fn send<T: DeserializeOwned>(request: RequestBuilder, who: &str) -> Result<T> {
        let answer = request.send().await.with_context(|| format!("{who} does not answer"))?;
        match answer.status().as_u16() {
            401 | 403 => bail!("{who} did not accept the request: check the key"),
            404 => bail!("{who} does not have it"),
            429 => bail!("{who} asks to wait a little"),
            status => ensure!(status < 400, "{who} failed with the code {status}"),
        }
        answer.json().await.with_context(|| format!("the answer of {who} cannot be read"))
    }

    async fn modrinth<T: DeserializeOwned>(&self, path: &str, query: &[(&str, String)]) -> Result<T> {
        Self::send(self.client.get(format!("{}/{path}", self.modrinth)).query(query), "Modrinth").await
    }

    async fn curseforge<T: DeserializeOwned>(
        &self,
        key: &str,
        path: &str,
        query: &[(&str, String)],
        body: Option<serde_json::Value>,
    ) -> Result<curseforge::Data<T>> {
        ensure!(!key.is_empty(), "to use CurseForge, write your key in the general settings");
        let url = format!("{}/{path}", self.curseforge);
        let request = match &body {
            Some(body) => self.client.post(url).json(body),
            None => self.client.get(url).query(query),
        };
        Self::send(request.header("x-api-key", key), "CurseForge").await
    }

    /// Search modpacks for servers. Also how many there are.
    pub async fn packs(&self, source: &str, key: &str, search: Search<'_>) -> Result<(Vec<IndexedModpack>, i32)> {
        if source == "curseforge" {
            let mut query = vec![
                ("gameId", MINECRAFT.to_string()),
                ("classId", MODPACKS.to_string()),
                ("searchFilter", search.query.to_owned()),
                ("sortField", "2".to_owned()),
                ("sortOrder", "desc".to_owned()),
                ("index", search.offset.to_string()),
                ("pageSize", search.limit.min(PAGE).to_string()),
            ];
            if !search.mc_version.is_empty() {
                query.push(("gameVersion", search.mc_version.to_owned()));
            }
            let loader = loader_of(search.loader);
            if let Some((id, _)) = CF_LOADERS.iter().find(|(_, own)| Some(*own) == loader) {
                query.push(("modLoaderType", id.to_string()));
            }
            let found = self.curseforge::<Vec<curseforge::Mod>>(key, "mods/search", &query, None).await?;
            // It does not give more than ten thousand.
            let total = found.pagination.total_count.min(10_000);
            return Ok((found.data.into_iter().map(Into::into).collect(), total));
        }
        let mut facets = vec![
            json!(["project_type:modpack"]),
            json!(["server_side:required", "server_side:optional", "server_side:unknown"]),
        ];
        if loader_of(search.loader).is_some() {
            facets.push(json!([format!("categories:{}", search.loader.to_lowercase())]));
        }
        let found = self.search(facets, search).await?;
        Ok((found.hits.into_iter().map(Into::into).collect(), found.total_hits))
    }

    async fn search(&self, mut facets: Vec<serde_json::Value>, search: Search<'_>) -> Result<modrinth::Found> {
        if !search.mc_version.is_empty() {
            facets.push(json!([format!("versions:{}", search.mc_version)]));
        }
        let query = [
            ("query", search.query.to_owned()),
            ("facets", json!(facets).to_string()),
            ("index", if search.query.is_empty() { "downloads" } else { "relevance" }.to_owned()),
            ("offset", search.offset.to_string()),
            ("limit", search.limit.min(100).to_string()),
        ];
        self.modrinth("search", &query).await
    }

    /// Search mods or plugins that a server can run.
    pub async fn mods(&self, loader: ModLoader, search: Search<'_>) -> Result<(Vec<FoundMod>, i32)> {
        let kinds: Vec<_> = accepts(loader).iter().map(|name| format!("categories:{name}")).collect();
        ensure!(!kinds.is_empty(), "this kind of server has no mods in Modrinth");
        let facets = vec![
            json!(["project_type:mod", "project_type:plugin"]),
            json!(kinds),
            json!(["server_side:required", "server_side:optional", "server_side:unknown"]),
        ];
        let found = self.search(facets, search).await?;
        let mods = found.hits.into_iter().map(|own| FoundMod {
            website_url: format!("https://modrinth.com/project/{}", own.slug),
            id: own.project_id,
            slug: own.slug,
            name: own.title,
            description: own.description,
            icon_url: own.icon_url,
            downloads: own.downloads,
        });
        Ok((mods.collect(), found.total_hits))
    }

    pub async fn pack(&self, source: &str, key: &str, id: &str) -> Result<IndexedModpack> {
        plain(id)?;
        if source == "curseforge" {
            let own = self.curseforge::<curseforge::Mod>(key, &format!("mods/{id}"), &[], None).await?.data;
            ensure!(own.class_id.is_none_or(|class| class == MODPACKS), "that is not a modpack");
            return Ok(own.into());
        }
        let own: modrinth::Project = self.modrinth(&format!("project/{id}"), &[]).await?;
        ensure!(own.project_type == "modpack", "that is not a modpack");
        Ok(own.into())
    }

    /// The modpack of a page that somebody copied from the browser.
    pub async fn pack_at(&self, key: &str, address: &str) -> Result<IndexedModpack> {
        let rest = address.trim().trim_start_matches("https://").trim_start_matches("http://");
        let parts: Vec<_> = rest.trim_start_matches("www.").split(['/', '?', '#']).collect();
        match parts[..] {
            ["modrinth.com", "modpack" | "project", slug, ..] => self.pack("modrinth", key, slug).await,
            ["curseforge.com", "minecraft", "modpacks", slug, ..] => {
                let query =
                    [("gameId", MINECRAFT.to_string()), ("classId", MODPACKS.to_string()), ("slug", slug.to_owned())];
                let found = self.curseforge::<Vec<curseforge::Mod>>(key, "mods/search", &query, None).await?;
                found.data.into_iter().next().map(Into::into).context("CurseForge does not have it")
            }
            _ => bail!("write the address of a modpack of Modrinth or CurseForge"),
        }
    }

    /// The versions of a modpack, from the newest to the oldest.
    pub async fn versions(&self, source: &str, key: &str, id: &str) -> Result<Vec<Version>> {
        plain(id)?;
        let mut all: Vec<Version> = Vec::new();
        if source == "curseforge" {
            // Two hundred are more than anybody looks at.
            for page in 0..4 {
                let query = [("index", (page * PAGE).to_string()), ("pageSize", PAGE.to_string())];
                let found =
                    self.curseforge::<Vec<curseforge::File>>(key, &format!("mods/{id}/files"), &query, None).await?;
                let last = found.data.len() < PAGE;
                let own = found.data.into_iter().filter(|file| file.is_server_pack != Some(true));
                all.extend(own.map(Version::from));
                if last {
                    break;
                }
            }
        } else {
            let found: Vec<modrinth::Version> =
                self.modrinth(&format!("project/{id}/version"), &[("include_changelog", "false".to_owned())]).await?;
            all.extend(found.into_iter().map(Version::from));
        }
        all.sort_by_key(|version| std::cmp::Reverse(version.date.map(|at| at.seconds)));
        Ok(all)
    }

    pub async fn version(&self, source: &str, key: &str, id: &str, version: &str) -> Result<Version> {
        plain(id)?;
        plain(version)?;
        let found: Version = if source == "curseforge" {
            let path = format!("mods/{id}/files/{version}");
            self.curseforge::<curseforge::File>(key, &path, &[], None).await?.data.into()
        } else {
            self.modrinth::<modrinth::Version>(&format!("version/{version}"), &[]).await?.into()
        };
        ensure!(found.project == id, "that version belongs to another project");
        Ok(found)
    }

    /// The newest version of a mod that a server can run.
    pub async fn newest_mod(&self, id: &str, mc_version: &str, loader: ModLoader) -> Result<Option<Version>> {
        plain(id)?;
        // Its own files are better than those of a compatible loader.
        for kind in accepts(loader) {
            let query = [("loaders", json!([kind]).to_string()), ("game_versions", json!([mc_version]).to_string())];
            let found: Vec<modrinth::Version> = self.modrinth(&format!("project/{id}/version"), &query).await?;
            let mut found: Vec<Version> = found.into_iter().map(Into::into).collect();
            found.sort_by_key(|version| std::cmp::Reverse(version.date.map(|at| at.seconds)));
            let stable = found.iter().position(|version| version.kind == ReleaseType::Release).unwrap_or(0);
            if stable < found.len() {
                return Ok(Some(found.swap_remove(stable)));
            }
        }
        Ok(None)
    }

    /// The projects that a file needs, by its SHA-1, as its author says.
    pub async fn needs_of(&self, sha1: &str) -> Result<Vec<String>> {
        let query = [("algorithm", "sha1".to_owned())];
        let own: modrinth::Version = self.modrinth(&format!("version_file/{sha1}"), &query).await?;
        Ok(Version::from(own).needs)
    }

    /// The identifier of a mod by its short name, and how many downloaded it.
    pub async fn known_mod(&self, name: &str) -> Result<(String, i64)> {
        plain(name)?;
        let own: modrinth::Project = self.modrinth(&format!("project/{name}"), &[]).await?;
        Ok((own.id, own.downloads))
    }

    /// Which of these files, by their SHA-1, are only for players.
    pub async fn only_for_players(&self, sums: &[String]) -> Result<HashSet<String>> {
        let mut found = HashSet::new();
        for sums in sums.chunks(500) {
            let body = json!({ "hashes": sums, "algorithm": "sha1" });
            let request = self.client.post(format!("{}/version_files", self.modrinth)).json(&body);
            let files: HashMap<String, modrinth::Version> = Self::send(request, "Modrinth").await?;
            let ids: HashSet<_> = files.values().map(|version| version.project_id.clone()).collect();
            if ids.is_empty() {
                continue;
            }
            let projects: Vec<modrinth::Project> =
                self.modrinth("projects", &[("ids", json!(ids).to_string())]).await?;
            let own: HashSet<_> =
                projects.into_iter().filter(|own| own.server_side == "unsupported").map(|own| own.id).collect();
            found
                .extend(files.into_iter().filter(|(_, version)| own.contains(&version.project_id)).map(|(sum, _)| sum));
        }
        Ok(found)
    }

    /// The files that a modpack of CurseForge names by number.
    pub async fn pieces(&self, key: &str, files: &[u32]) -> Result<Vec<Piece>> {
        let mut found = Vec::new();
        for files in files.chunks(500) {
            let body = json!({ "fileIds": files });
            let own = self.curseforge::<Vec<curseforge::File>>(key, "mods/files", &[], Some(body)).await?.data;
            let ids: HashSet<_> = own.iter().map(|file| file.mod_id).collect();
            let body = json!({ "modIds": ids });
            let mods = self.curseforge::<Vec<curseforge::Mod>>(key, "mods", &[], Some(body)).await?.data;
            let mods: HashMap<_, _> = mods.into_iter().map(|own| (own.id, own)).collect();
            for file in own {
                let of = mods.get(&file.mod_id);
                found.push(Piece {
                    file_name: file.file_name.clone(),
                    is_mod: of.and_then(|own| own.class_id).is_none_or(|class| class == MODS),
                    title: of.map(|own| own.name.clone()).unwrap_or_default(),
                    website: of.map(|own| format!("{}/files/{}", own.links.website_url, file.id)).unwrap_or_default(),
                    version: file.into(),
                });
            }
        }
        Ok(found)
    }
}

/// These go in the path of a request.
fn plain(id: &str) -> Result<()> {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_.!@$()`+,'".contains(c);
    ensure!(
        !id.is_empty() && id.len() <= 64 && id.chars().all(plain) && !id.contains(".."),
        "that is not an identifier"
    );
    Ok(())
}
