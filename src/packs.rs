//! Modpacks in the servers: what they have, and how a new version takes the
//! place of the old one without losing what the owner changed.

use crate::{
    accounts::Accounts,
    archive::check_room,
    catalog::{Catalog, Remote, Version, loader_name, loader_of},
    connect::{Code, Error},
    install::{Installer, OWN, Progress, Sum},
    jar,
    kept::{self, Kept},
    proto::{IndexedModpack, ModLoader, ReleaseType},
    rooted::Rooted,
    servers,
    settings::{KEY, Settings, text},
};
use anyhow::{Context, Result, bail, ensure};
use digest::Digest;
use futures_util::{FutureExt, StreamExt, TryStreamExt};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    sync::Arc,
};
use zip::ZipArchive;

const MOST_INDEX: u64 = 32 << 20;
const MOST_FILES: usize = 100_000;
const AT_ONCE: usize = 6;
/// The only places that a pack of Modrinth may name, by the rules of its format.
const HOSTS: [&str; 4] = ["cdn.modrinth.com", "github.com", "raw.githubusercontent.com", "gitlab.com"];

/// What a pack left in a server.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    pub id: String,
    pub version: String,
    /// The SHA-1 that the pack gave to each path.
    pub files: BTreeMap<String, String>,
}

/// What a pack says that it has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contents {
    pub name: String,
    pub version: String,
    pub mc_version: String,
    pub loader: ModLoader,
    /// Empty for the recommended one.
    pub loader_version: String,
    files: Files,
    /// Folders of the archive that go as they are, the most important last.
    folders: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Files {
    Listed(Vec<(String, Remote, u64)>),
    /// Of CurseForge, by number.
    Numbered(Vec<u32>),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Index {
    format_version: u32,
    name: String,
    #[serde(default)]
    version_id: String,
    files: Vec<IndexFile>,
    dependencies: HashMap<String, String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IndexFile {
    path: String,
    hashes: HashMap<String, String>,
    #[serde(default)]
    env: Option<HashMap<String, String>>,
    downloads: Vec<String>,
    #[serde(default)]
    file_size: u64,
}

#[derive(Deserialize)]
struct Manifest {
    minecraft: ManifestGame,
    #[serde(default)]
    name: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    files: Vec<ManifestFile>,
    #[serde(default)]
    overrides: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManifestGame {
    version: String,
    #[serde(default)]
    mod_loaders: Vec<ManifestLoader>,
}

#[derive(Deserialize)]
struct ManifestLoader {
    id: String,
    #[serde(default)]
    primary: bool,
}

#[derive(Deserialize)]
struct ManifestFile {
    #[serde(rename = "fileID")]
    file: u32,
}

fn allowed(url: &str) -> bool {
    reqwest::Url::parse(url)
        .is_ok_and(|url| url.scheme() == "https" && url.host_str().is_some_and(|host| HOSTS.contains(&host)))
}

/// The installers name some versions in another way than the packs.
fn loader_version(loader: ModLoader, mc: &str, version: &str) -> String {
    let plain = version.strip_prefix(&format!("{mc}-")).unwrap_or(version);
    if loader == ModLoader::Neoforge && mc == "1.20.1" { format!("{mc}-{plain}") } else { plain.to_owned() }
}

/// Read what a pack has, without installing it.
pub fn contents(zip: &mut ZipArchive<impl Read + Seek>) -> Result<Contents> {
    let mut read = |name: &str| -> Result<Option<Vec<u8>>> {
        let Ok(entry) = zip.by_name(name) else { return Ok(None) };
        let mut raw = Vec::new();
        entry.take(MOST_INDEX).read_to_end(&mut raw)?;
        Ok(Some(raw))
    };
    if let Some(raw) = read("modrinth.index.json")? {
        let index: Index = serde_json::from_slice(&raw).context("modrinth.index.json")?;
        ensure!(index.format_version == 1, "that format of modpack is not known yet");
        let mc_version =
            index.dependencies.get("minecraft").context("it does not say its version of Minecraft")?.clone();
        let loader = ["neoforge", "forge", "fabric-loader", "quilt-loader"].into_iter().find_map(|name| {
            Some((loader_of(name.trim_end_matches("-loader"))?, index.dependencies.get(name)?.as_str()))
        });
        let (loader, version) = loader.unwrap_or((ModLoader::Vanilla, ""));
        let mut files = Vec::new();
        for file in index.files {
            if file.env.is_some_and(|env| env.get("server").is_some_and(|side| side == "unsupported")) {
                continue;
            }
            let sha1 = file.hashes.get("sha1").with_context(|| format!("{} has no sum", file.path))?.clone();
            let url = file.downloads.into_iter().find(|url| allowed(url));
            let url = url.with_context(|| format!("{} comes from a place that is not allowed", file.path))?;
            let name = file.path.rsplit('/').next().unwrap_or_default().to_owned();
            files.push((file.path, Remote { name, url, sha1 }, file.file_size));
        }
        return Ok(Contents {
            name: index.name,
            version: index.version_id,
            loader_version: loader_version(loader, &mc_version, version),
            mc_version,
            loader,
            files: Files::Listed(files),
            folders: vec!["overrides/".into(), "server-overrides/".into()],
        });
    }
    if let Some(raw) = read("manifest.json")? {
        let own: Manifest = serde_json::from_slice(&raw).context("manifest.json")?;
        let loaders = &own.minecraft.mod_loaders;
        let id = loaders.iter().find(|loader| loader.primary).or(loaders.first()).map_or("", |loader| &loader.id);
        let (loader, version) = match id.split_once('-') {
            Some((name, version)) => {
                (loader_of(name).with_context(|| format!("the loader {name} is not known"))?, version)
            }
            None => (ModLoader::Vanilla, ""),
        };
        let overrides = own.overrides.unwrap_or_else(|| "overrides".into());
        return Ok(Contents {
            name: own.name,
            version: own.version,
            loader_version: loader_version(loader, &own.minecraft.version, version),
            mc_version: own.minecraft.version,
            loader,
            files: Files::Numbered(own.files.into_iter().map(|file| file.file).collect()),
            folders: vec![format!("{}/", overrides.trim_matches('/'))],
        });
    }
    bail!("it is not a modpack of Modrinth or CurseForge. If it is a whole server, import it as a server")
}

/// Parts of names, separated by commas or lines.
struct Names(Vec<String>);

impl Names {
    fn new(list: &str) -> Self {
        Self(list.split([',', '\n']).map(|part| part.trim().to_lowercase()).filter(|part| !part.is_empty()).collect())
    }

    fn has(&self, path: &str) -> bool {
        let path = path.to_lowercase();
        self.0.iter().any(|part| path.contains(part))
    }
}

fn sum_of(files: &Rooted, path: &str) -> Option<String> {
    let mut hash = sha1::Sha1::new();
    let mut file = files.reader(path).ok()?;
    let mut piece = vec![0; 64 << 10];
    loop {
        match file.read(&mut piece).ok()? {
            0 => return Some(hex::encode(hash.finalize())),
            read => hash.update(&piece[..read]),
        }
    }
}

fn is_mod(path: &str) -> bool {
    path.starts_with("mods/") && path.to_lowercase().ends_with(".jar")
}

/// What decides which file of a pack is written in a server.
struct Rules<'a> {
    files: &'a Rooted,
    had: Option<&'a Installed>,
    exclude: Names,
    include: Names,
    level: String,
    has_world: bool,
}

impl Rules<'_> {
    /// Whether the pack may touch that path.
    fn wants(&self, path: &str) -> bool {
        let own = path == "eula.txt" || path.starts_with(&format!("{OWN}/")) || path.ends_with('/');
        // The world and the settings already belong to the players.
        let played = (self.has_world && path.starts_with(&self.level))
            || (path == "server.properties" && self.files.is_file(path));
        !own && !played && !self.exclude.has(path)
    }

    /// Where to write a file, or nothing if what is there must stay.
    fn place(&self, path: &str, sha1: &str) -> Option<String> {
        let off = format!("{path}.disabled");
        let place = if is_mod(path) && self.files.is_file(&off) { off } else { path.to_owned() };
        // The pack did not change it, so what changed it, or deleted it, was the owner.
        let same = self.had.and_then(|had| had.files.get(path)).is_some_and(|had| had.eq_ignore_ascii_case(sha1));
        let there = sum_of(self.files, &place).is_some_and(|there| there.eq_ignore_ascii_case(sha1));
        (!same && !there).then_some(place)
    }

    fn only_for_players(&self, path: &str) -> bool {
        is_mod(path)
            && !self.include.has(path)
            && self.files.reader(path).is_ok_and(|jar| jar::only_for_players(std::io::BufReader::new(jar)))
    }
}

pub struct Packs {
    accounts: Arc<Accounts>,
    pub catalog: Catalog,
    /// Where the uploaded ones are.
    folder: PathBuf,
}

/// `modrinth:abc` is the project `abc` of Modrinth.
pub fn split(id: &str) -> crate::connect::Result<(&str, &str)> {
    id.split_once(':')
        .filter(|(source, _)| ["modrinth", "curseforge", "upload"].contains(source))
        .ok_or_else(|| Error::new(Code::NotFound, "there is no such modpack"))
}

/// What a service of others answered, for who asked.
pub fn outside(error: anyhow::Error) -> Error {
    match error.downcast::<Error>() {
        Ok(error) => error,
        Err(error) => {
            tracing::warn!("catalog: {error:#}");
            Error::new(Code::Unavailable, error.to_string())
        }
    }
}

pub struct Job<'a> {
    pub installer: &'a Installer,
    pub home: &'a Path,
    pub settings: &'a Settings,
    pub id: &'a str,
    pub version: &'a str,
    pub had: Option<&'a Installed>,
    pub kept: &'a [Kept],
    pub progress: Progress<'a>,
}

impl Packs {
    pub fn new(accounts: Arc<Accounts>, catalog: Catalog, folder: PathBuf) -> Result<Arc<Self>> {
        std::fs::create_dir_all(&folder)?;
        Ok(Arc::new(Self { accounts, catalog, folder }))
    }

    /// The key of CurseForge.
    pub fn key(&self) -> Result<String> {
        Ok(text(&self.accounts.db.with(servers::defaults)?, KEY).trim().to_owned())
    }

    pub async fn find(&self, id: &str) -> Result<IndexedModpack> {
        let (source, own) = split(id)?;
        if source != "upload" {
            return self.catalog.pack(source, &self.key()?, own).await;
        }
        let data: Option<String> = self
            .accounts
            .db
            .with(|tx| tx.query_row("SELECT data FROM packs WHERE id = ?1", [id], |row| row.get(0)).optional())?;
        let data = data.ok_or_else(|| Error::new(Code::NotFound, "there is no such modpack"))?;
        Ok(serde_json::from_str(&data)?)
    }

    pub fn uploaded(&self) -> Result<Vec<IndexedModpack>> {
        let all: Vec<String> = self.accounts.db.with(|tx| {
            tx.prepare("SELECT data FROM packs ORDER BY rowid DESC")?
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()
        })?;
        all.iter().map(|data| Ok(serde_json::from_str(data)?)).collect()
    }

    /// From the newest to the oldest.
    pub async fn versions(&self, id: &str) -> Result<Vec<Version>> {
        let (source, own) = split(id)?;
        if source != "upload" {
            return self.catalog.versions(source, &self.key()?, own).await;
        }
        let pack = self.find(id).await?;
        Ok(vec![Version {
            id: pack.latest_file_id,
            project: own.to_owned(),
            name: pack.name,
            number: String::new(),
            kind: ReleaseType::Release,
            date: pack.date_created,
            mc_versions: pack.game_versions,
            loaders: pack.mod_loaders.iter().filter_map(|name| loader_of(name)).collect(),
            file: None,
            needs: Vec::new(),
        }])
    }

    /// The version that somebody chose, or the newest that is finished.
    pub async fn choose(&self, id: &str, version: &str) -> Result<Version> {
        let (source, own) = split(id)?;
        if source != "upload" && !version.is_empty() {
            return self.catalog.version(source, &self.key()?, own, version).await;
        }
        let mut all = self.versions(id).await?;
        let place = all.iter().position(|one| one.kind == ReleaseType::Release).unwrap_or(0);
        ensure!(!all.is_empty(), "that modpack has no versions");
        Ok(all.swap_remove(place))
    }

    fn file_of(&self, own: &str) -> Result<PathBuf> {
        ensure!(
            !own.is_empty() && own.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'),
            "there is no such modpack"
        );
        Ok(self.folder.join(format!("{own}.zip")))
    }

    /// Keep a pack that somebody uploaded.
    pub fn add(&self, received: &Path, name: &str, description: &str) -> Result<IndexedModpack> {
        let mut zip = ZipArchive::new(std::io::BufReader::new(std::fs::File::open(received)?))
            .map_err(|_| Error::new(Code::InvalidArgument, "modpacks are .mrpack or .zip files"))?;
        let own = contents(&mut zip).map_err(|error| Error::new(Code::InvalidArgument, format!("{error:#}")))?;
        let id = crate::crypto::new_id();
        let now = Some(crate::accounts::time(crate::db::now()));
        let name = [name.trim(), own.name.trim(), "Modpack"].into_iter().find(|name| !name.is_empty());
        let pack = IndexedModpack {
            id: format!("upload:{id}"),
            indexer_id: id.clone(),
            indexer: "upload".into(),
            name: name.unwrap_or_default().chars().take(200).collect(),
            summary: description.chars().take(2000).collect(),
            description: description.chars().take(2000).collect(),
            game_versions: vec![own.mc_version.clone()],
            mc_version: own.mc_version,
            mod_loaders: vec![loader_name(own.loader)],
            latest_file_id: id.clone(),
            date_created: now,
            date_modified: now,
            ..Default::default()
        };
        let path = self.file_of(&id)?;
        if std::fs::rename(received, &path).is_err() {
            std::fs::copy(received, &path)?;
        }
        let data = serde_json::to_string(&pack)?;
        let saved = self.accounts.db.with(|tx| tx.execute("INSERT INTO packs VALUES (?1, ?2)", [&pack.id, &data]));
        if saved.is_err() {
            let _ = std::fs::remove_file(path);
        }
        saved?;
        Ok(pack)
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        let ("upload", own) = split(id)? else {
            return Err(Error::new(Code::InvalidArgument, "only uploaded modpacks can be deleted").into());
        };
        let path = self.file_of(own)?;
        self.accounts.db.with(|tx| {
            if let Some(user) = servers::list(tx)?.into_iter().find(|record| record.config.modpack_id == id) {
                let what = format!("the server {} uses that modpack", user.config.name);
                return Err(Error::new(Code::FailedPrecondition, what));
            }
            tx.execute("DELETE FROM favorites WHERE pack_id = ?1", [id])?;
            match tx.execute("DELETE FROM packs WHERE id = ?1", [id])? {
                0 => Err(Error::new(Code::NotFound, "there is no such modpack")),
                _ => Ok(()),
            }
        })?;
        Ok(std::fs::remove_file(path)?)
    }

    /// Put a version of a pack in a server, in the place of the one it had.
    pub async fn install(&self, job: Job<'_>) -> Result<(Contents, Installed)> {
        let folder = Rooted::open(job.home)?;
        let archive = self.fetch(&job, &folder).await?;
        let done = self.unpack(&job, &folder, &archive).await;
        let _ = folder.remove(&format!("{OWN}/pack.zip"));
        done
    }

    async fn fetch(&self, job: &Job<'_>, folder: &Rooted) -> Result<PathBuf> {
        let (source, own) = split(job.id)?;
        if source == "upload" {
            return self.file_of(own);
        }
        let version = self.catalog.version(source, &self.key()?, own, job.version).await?;
        let file =
            version.file.context("its author does not let other programs download it: download it and upload it")?;
        let path = format!("{OWN}/pack.zip");
        job.installer.download(&file.url, Some(Sum::Sha1(&file.sha1)), folder, &path, job.progress).await?;
        Ok(job.home.join(path))
    }

    async fn unpack(&self, job: &Job<'_>, files: &Rooted, archive: &Path) -> Result<(Contents, Installed)> {
        let mut zip = ZipArchive::new(std::io::BufReader::new(std::fs::File::open(archive)?))?;
        let own = contents(&mut zip)?;
        let level = format!("{}/", text(job.settings, "level"));
        let rules = Rules {
            files,
            had: job.had,
            exclude: Names::new(text(job.settings, "packExclude")),
            include: Names::new(text(job.settings, "packInclude")),
            has_world: files.is_file(&format!("{level}level.dat")),
            level,
        };
        (job.progress)(format!("installing {} {}", own.name, own.version));

        let (listed, missing) = self.listed(&own, files).await?;
        if !missing.is_empty() {
            let list = missing.join("\n");
            bail!(
                "the authors of these mods do not let other programs download them. Download them, upload them to the folder mods and start the server again:\n{list}"
            );
        }
        let mut listed: Vec<_> = listed.into_iter().filter(|(path, ..)| rules.wants(path)).collect();
        // Packs are often wrong about which mods are only for players.
        let sums: Vec<_> =
            listed.iter().filter(|(path, ..)| is_mod(path)).map(|(_, file, _)| file.sha1.clone()).collect();
        match self.catalog.only_for_players(&sums).await {
            Ok(players) => listed.retain(|(path, file, _)| rules.include.has(path) || !players.contains(&file.sha1)),
            Err(error) => (job.progress)(format!("could not find out which mods are only for players: {error:#}")),
        }

        let mut new = Installed { id: job.id.into(), version: job.version.into(), files: BTreeMap::new() };
        let mut wanted = Vec::new();
        for (path, file, size) in listed {
            if let Some(place) = rules.place(&path, &file.sha1) {
                wanted.push((place, file.clone(), size));
            }
            new.files.insert(path, file.sha1);
        }
        check_room(job.home, wanted.iter().map(|(.., size)| size).sum())?;
        let (total, quiet) = (wanted.len(), |_: String| {});
        if total > 0 {
            (job.progress)(format!("downloading {total} files"));
        }
        // In boxes: the compiler cannot tell that a stream of them may move between threads.
        let mut coming = Vec::with_capacity(total);
        for (place, file, _) in &wanted {
            let download = async move {
                let done = job.installer.download(&file.url, Some(Sum::Sha1(&file.sha1)), files, place, &quiet).await;
                done.with_context(|| place.clone())
            };
            coming.push(download.boxed());
        }
        let mut downloads = futures_util::stream::iter(coming).buffer_unordered(AT_ONCE);
        let mut count = 0;
        while let Some(()) = downloads.try_next().await? {
            count += 1;
            if count % 25 == 0 {
                (job.progress)(format!("{count} of {total} files"));
            }
        }
        drop(downloads);

        tokio::task::block_in_place(|| self.overrides(job, &rules, &own, &mut zip, &mut new))?;
        let left_out: Vec<_> = new.files.keys().filter(|path| rules.only_for_players(path)).cloned().collect();
        for path in left_out {
            files.remove(&path)?;
            new.files.remove(&path);
            (job.progress)(format!("left out {path}: it is only for players"));
        }
        for (path, sha1) in job.had.iter().flat_map(|had| &had.files) {
            if new.files.contains_key(path) {
                continue;
            }
            // Mods of the old version break the new one. Of the rest, what
            // the owner changed stays.
            let _ = files.remove(&format!("{path}.disabled"));
            if is_mod(path) || sum_of(files, path).is_some_and(|there| there.eq_ignore_ascii_case(sha1)) {
                let _ = files.remove(path);
            }
        }
        let (applied, problems) = kept::apply(files, job.kept);
        if applied > 0 {
            (job.progress)(format!("{applied} kept settings are in place"));
        }
        for problem in problems {
            (job.progress)(format!("a kept setting could not be put back: {problem}"));
        }
        Ok((own, new))
    }

    /// The files to download, and those that cannot be.
    async fn listed(&self, own: &Contents, files: &Rooted) -> Result<(Vec<(String, Remote, u64)>, Vec<String>)> {
        let numbers = match &own.files {
            Files::Listed(files) => return Ok((files.clone(), Vec::new())),
            Files::Numbered(numbers) if numbers.is_empty() => return Ok(Default::default()),
            Files::Numbered(numbers) => numbers,
        };
        let pieces = self.catalog.pieces(&self.key()?, numbers).await?;
        let (mut listed, mut missing) = (Vec::new(), Vec::new());
        // Resource packs and shaders are of no use to a server.
        for piece in pieces.into_iter().filter(|piece| piece.is_mod) {
            let path = format!("mods/{}", piece.file_name);
            match piece.version.file {
                Some(file) => listed.push((path, file, 0)),
                None if files.is_file(&path) || files.is_file(&format!("{path}.disabled")) => {}
                None => missing.push(format!("{} ({}): {}", piece.title, piece.file_name, piece.website)),
            }
        }
        Ok((listed, missing))
    }

    /// The files that the pack carries inside.
    fn overrides(
        &self,
        job: &Job<'_>,
        rules: &Rules,
        own: &Contents,
        zip: &mut ZipArchive<impl Read + Seek>,
        new: &mut Installed,
    ) -> Result<()> {
        ensure!(zip.len() <= MOST_FILES, "it has too many files");
        let mut found: BTreeMap<String, usize> = BTreeMap::new();
        for folder in &own.folders {
            for index in 0..zip.len() {
                let entry = zip.by_index_raw(index)?;
                let name = entry.name()?.replace('\\', "/");
                if let Some(path) = name.strip_prefix(folder.as_str()).filter(|path| !path.is_empty())
                    && !entry.is_symlink()
                    && rules.wants(path)
                {
                    found.insert(path.to_owned(), index);
                }
            }
        }
        for (path, index) in found {
            let mut hash = sha1::Sha1::new();
            let mut piece = vec![0; 64 << 10];
            let mut entry = zip.by_index(index)?;
            loop {
                match entry.read(&mut piece)? {
                    0 => break,
                    read => hash.update(&piece[..read]),
                }
            }
            drop(entry);
            let sha1 = hex::encode(hash.finalize());
            if let Some(place) = rules.place(&path, &sha1) {
                check_room(job.home, 0)?;
                let mut file = rules.files.create(&place).with_context(|| path.clone())?;
                std::io::copy(&mut zip.by_index(index)?, &mut file)?;
                file.flush()?;
                file.finish()?;
            }
            new.files.insert(path, sha1);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Cursor;

    fn read(name: &str, content: serde_json::Value) -> Result<Contents> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file(name, zip::write::SimpleFileOptions::default())?;
        zip.write_all(content.to_string().as_bytes())?;
        contents(&mut ZipArchive::new(zip.finish()?)?)
    }

    fn index(url: &str) -> serde_json::Value {
        json!({ "formatVersion": 1, "game": "minecraft", "versionId": "2", "name": "Pack", "files": [
            { "path": "mods/a.jar", "hashes": { "sha1": "aa" }, "downloads": [url] },
            { "path": "mods/b.jar", "hashes": { "sha1": "bb" }, "downloads": [url],
              "env": { "client": "required", "server": "unsupported" } },
        ], "dependencies": { "minecraft": "1.20.1", "neoforge": "47.1.106" } })
    }

    #[test]
    fn reads_the_packs_of_modrinth() {
        let own = read("modrinth.index.json", index("https://cdn.modrinth.com/a.jar")).unwrap();
        assert_eq!((own.loader, own.loader_version.as_str()), (ModLoader::Neoforge, "1.20.1-47.1.106"));
        let Files::Listed(files) = own.files else { panic!() };
        assert_eq!(files.len(), 1, "the other is only for players");
        for url in ["http://cdn.modrinth.com/a", "https://192.168.1.1/a", "https://cdn.modrinth.com.evil.org/a"] {
            assert!(read("modrinth.index.json", index(url)).is_err(), "{url}");
        }
    }

    #[test]
    fn reads_the_packs_of_curseforge() {
        let manifest = json!({ "minecraft": { "version": "1.12.2", "modLoaders": [
            { "id": "forge-14.23.5.2860", "primary": true }] }, "name": "Old", "version": "3",
            "files": [{ "projectID": 1, "fileID": 7, "required": true }], "overrides": "overrides" });
        let own = read("manifest.json", manifest).unwrap();
        assert_eq!((own.loader, own.loader_version.as_str()), (ModLoader::Forge, "14.23.5.2860"));
        assert_eq!(own.files, Files::Numbered(vec![7]));
        assert!(read("other.json", json!({})).is_err());
    }
}
