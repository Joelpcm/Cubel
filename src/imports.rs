//! Servers and worlds that come from another place.
//!
//! Finding out what a server runs follows the approach that soitswxlfee wrote
//! for DiscoPanel (nickheyer/discopanel#157, MIT, see LICENSE-DISCOPANEL).

use crate::{
    archive,
    catalog::loader_name,
    connect::{Code, Error, Result},
    crypto, install, jar, nbt,
    proto::ModLoader::{self, *},
    rooted::Rooted,
    settings::{self, Settings},
    transfers::Received,
};
use parking_lot::Mutex;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const KEEP: Duration = Duration::from_secs(4 * 3600);
/// What some systems leave inside of the archives.
const DEBRIS: [&str; 4] = ["__MACOSX", ".DS_Store", "Thumbs.db", "desktop.ini"];

/// A folder that disappears when nobody needs it.
pub struct Staged(PathBuf);

impl Staged {
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub struct Import {
    _staged: Staged,
    root: PathBuf,
    pub found: Found,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub name: String,
    pub loader: ModLoader,
    pub loader_version: String,
    /// Empty if it could not be found out.
    pub mc_version: String,
    pub has_world: bool,
    pub mods: usize,
    pub plugins: usize,
    pub files: usize,
    pub settings: Settings,
    pub max_players: i32,
    pub warnings: Vec<String>,
}

struct Waiting {
    owner: String,
    since: Instant,
    import: Import,
}

pub struct Imports {
    /// In the same disk as the servers, so that nothing has to be copied.
    folder: PathBuf,
    waiting: Mutex<HashMap<String, Waiting>>,
}

fn wrong(what: impl std::fmt::Display) -> Error {
    Error::new(Code::InvalidArgument, what.to_string())
}

fn unknown() -> Error {
    Error::new(Code::NotFound, "that import does not exist or expired")
}

impl Imports {
    pub fn new(folder: PathBuf) -> Self {
        // Nobody can go on with those of before.
        let _ = fs::remove_dir_all(&folder);
        Self { folder, waiting: Mutex::default() }
    }

    /// A folder for a while, in the same disk as the servers.
    pub fn stage(&self) -> std::io::Result<Staged> {
        let staged = Staged(self.folder.join(crypto::new_id()));
        fs::create_dir_all(&staged.0)?;
        Ok(staged)
    }

    fn unpack(&self, received: &Received) -> Result<(Staged, usize)> {
        if !archive::is_archive(&received.name) {
            return Err(wrong("only .zip, .tar and .tar.gz can be imported"));
        }
        let staged = self.stage().map_err(Error::internal)?;
        let source = fs::File::open(&received.path).map_err(Error::internal)?;
        let files = Rooted::open(&staged.0).map_err(Error::internal)?;
        let source = std::io::BufReader::new(source);
        let count = archive::unpack(&received.name, source, &files, &staged.0, "", &|_| {})
            .map_err(|error| wrong(format!("the archive cannot be extracted: {error:#}")))?;
        Ok((staged, count))
    }

    /// Unpack a server and look at it.
    pub fn analyze(&self, owner: &str, received: &Received) -> Result<(String, Found)> {
        let (staged, files) = self.unpack(received)?;
        let root = root_of(&staged.0);
        let mut found = look(&root);
        found.files = files;
        found.name = received.name.split('.').next().unwrap_or_default().chars().take(64).collect();
        let id = crypto::new_id();
        let import = Import { _staged: staged, root, found: found.clone() };
        let mut waiting = self.waiting.lock();
        waiting.retain(|_, own| own.since.elapsed() < KEEP);
        waiting.insert(id.clone(), Waiting { owner: owner.into(), since: Instant::now(), import });
        Ok((id, found))
    }

    pub fn take(&self, owner: &str, id: &str) -> Result<Import> {
        let mut waiting = self.waiting.lock();
        waiting.get(id).filter(|own| own.owner == owner).ok_or_else(unknown)?;
        Ok(waiting.remove(id).ok_or_else(unknown)?.import)
    }

    /// Put an uploaded world in a server, with the name that it uses.
    pub fn world(&self, received: &Received, home: &Path, level: &str) -> Result<()> {
        let (staged, _) = self.unpack(received)?;
        let world = find_world(&staged.0).ok_or_else(|| wrong("there is no world in that archive"))?;
        let mut moves = vec![(world.clone(), home.join(level))];
        // Paper keeps the other dimensions next to it.
        if let Some(name) = world.file_name().and_then(|name| name.to_str()) {
            for end in ["_nether", "_the_end"] {
                moves.push((world.with_file_name(format!("{name}{end}")), home.join(format!("{level}{end}"))));
            }
        }
        for (from, to) in moves.into_iter().filter(|(from, _)| from.is_dir()) {
            // The archive had the world itself, not its folder.
            fs::rename(from, to).map_err(Error::internal)?;
        }
        Ok(())
    }
}

impl Import {
    /// Make it the folder of a server, which must be empty.
    pub fn place(self, home: &Path) -> Result<()> {
        fs::rename(&self.root, home).map_err(Error::internal)
    }
}

fn jars(folder: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(folder) else { return Vec::new() };
    let names = entries.flatten().filter_map(|entry| entry.file_name().into_string().ok());
    names.filter(|name| name.to_lowercase().ends_with(".jar")).collect()
}

/// People often compress the folder instead of what it has.
fn root_of(folder: &Path) -> PathBuf {
    let mut root = folder.to_owned();
    for _ in 0..3 {
        let known = ["server.properties", "eula.txt", "mods", "plugins", "world", "libraries"];
        if known.iter().any(|name| root.join(name).exists()) || !jars(&root).is_empty() {
            break;
        }
        let Ok(entries) = fs::read_dir(&root) else { break };
        let mut entries = entries.flatten().filter(|entry| !DEBRIS.iter().any(|name| entry.file_name() == *name));
        match (entries.next(), entries.next()) {
            (Some(only), None) if only.path().is_dir() => root = only.path(),
            _ => break,
        }
    }
    root
}

/// The folder with `level.dat` that is nearest.
fn find_world(root: &Path) -> Option<PathBuf> {
    let mut level = vec![root.to_owned()];
    for _ in 0..5 {
        level.sort();
        if let Some(world) = level.iter().find(|folder| folder.join("level.dat").is_file()) {
            return Some(world.clone());
        }
        let inside = level.iter().filter_map(|folder| fs::read_dir(folder).ok()).flat_map(|entries| entries.flatten());
        level = inside.map(|entry| entry.path()).filter(|path| path.is_dir()).collect();
    }
    None
}

/// Those based on others go first: they also have their files.
const NAMED: [(&str, ModLoader); 19] = [
    ("mohist", Mohist),
    ("youer", Youer),
    ("arclight", Arclight),
    ("magma", Magma),
    ("ketting", Ketting),
    ("banner", Banner),
    ("catserver", Catserver),
    ("crucible", Crucible),
    ("spongevanilla", SpongeVanilla),
    ("purpur", Purpur),
    ("pufferfish", Pufferfish),
    ("folia", Folia),
    ("paper", Paper),
    ("spigot", Spigot),
    ("craftbukkit", Bukkit),
    ("neoforge", Neoforge),
    ("forge", Forge),
    ("quilt", Quilt),
    ("fabric", Fabric),
];

/// What only is there after running each one.
const TRACES: [(&str, ModLoader); 11] = [
    ("libraries/net/neoforged", Neoforge),
    ("libraries/net/minecraftforge/forge", Forge),
    ("libraries/org/quiltmc/quilt-loader", Quilt),
    ("libraries/net/fabricmc/fabric-loader", Fabric),
    (".fabric", Fabric),
    ("purpur.yml", Purpur),
    ("pufferfish.yml", Pufferfish),
    ("config/paper-global.yml", Paper),
    ("paper.yml", Paper),
    ("spigot.yml", Spigot),
    ("bukkit.yml", Bukkit),
];

fn numbers(name: &str) -> Vec<u64> {
    name.split(|c: char| !c.is_ascii_digit()).filter_map(|part| part.parse().ok()).collect()
}

/// The highest version among the folders of a folder.
fn newest(folder: PathBuf) -> Option<String> {
    let entries = fs::read_dir(folder).ok()?.flatten().filter(|entry| entry.path().is_dir());
    entries.filter_map(|entry| entry.file_name().into_string().ok()).max_by_key(|name| numbers(name))
}

/// The version of the game in a name such as `paper-1.21.4-10.jar`.
fn release_in(name: &str) -> Option<String> {
    let parts = name.split(|c: char| !c.is_ascii_digit() && c != '.').map(|part| part.trim_matches('.'));
    let is_release = |part: &&str| {
        let own = numbers(part);
        (2..=3).contains(&own.len()) && own[1] < 100 && (own[0] == 1 || (25..100).contains(&own[0]))
    };
    parts.filter(|part| part.contains('.')).find(is_release).map(str::to_owned)
}

/// The version of the loader, and that of the game if its files say it.
fn loader_version(root: &Path, loader: ModLoader) -> (String, String) {
    let library = |path: &str| newest(root.join("libraries").join(path)).unwrap_or_default();
    match loader {
        Fabric => {
            // fabric-server-mc.1.21.1-loader.0.16.10-launcher.1.0.1.jar
            let launcher = jars(root).into_iter().find_map(|jar| {
                let (mc, rest) = jar.strip_prefix("fabric-server-mc.")?.split_once("-loader.")?;
                Some((rest.split("-launcher").next()?.trim_end_matches(".jar").to_owned(), mc.to_owned()))
            });
            launcher.unwrap_or_else(|| (library("net/fabricmc/fabric-loader"), String::new()))
        }
        Quilt => (library("org/quiltmc/quilt-loader"), String::new()),
        Forge => {
            let mut name = library("net/minecraftforge/forge");
            if name.is_empty() {
                // Up to 1.16 it is only in the name of the jar.
                let own = jars(root).into_iter().find_map(|jar| Some(jar.strip_prefix("forge-")?.to_owned()));
                name = own.unwrap_or_default().trim_end_matches(".jar").to_owned();
                for end in ["-universal", "-shim", "-server", "-installer"] {
                    name = name.trim_end_matches(end).to_owned();
                }
            }
            let (mc, version) = name.split_once('-').unwrap_or_default();
            // Some carry the version of the game again at the end.
            (version.trim_end_matches(&format!("-{mc}")).to_owned(), mc.to_owned())
        }
        Neoforge => {
            let version = library("net/neoforged/neoforge");
            // 21.1.77 is for 1.21.1, 21.0.5 for 1.21 and 26.1.2.5 for 26.1.2.
            let mc = match numbers(&version)[..] {
                [major @ 20..26, 0, ..] => format!("1.{major}"),
                [major @ 20..26, minor, ..] => format!("1.{major}.{minor}"),
                [major @ 26..=99, minor, 0, ..] => format!("{major}.{minor}"),
                [major @ 26..=99, minor, patch, ..] => format!("{major}.{minor}.{patch}"),
                _ => String::new(),
            };
            (version, mc)
        }
        _ => Default::default(),
    }
}

/// From the most to the least reliable.
fn mc_version(root: &Path, level: &str) -> Option<String> {
    let jars = jars(root);
    let inside = jars.iter().find_map(|name| jar::game(std::io::BufReader::new(fs::File::open(root.join(name)).ok()?)));
    let library = || {
        // The game itself is kept in a folder with its version.
        ["versions", "libraries/net/minecraft/server"]
            .into_iter()
            .find_map(|path| release_in(newest(root.join(path))?.split('-').next()?))
    };
    let named = || jars.iter().find_map(|name| release_in(name));
    let world = || {
        let raw = fs::read(root.join(level).join("level.dat")).ok()?;
        Some(nbt::read(&raw).ok()?["Data"]["Version"]["Name"].as_str()?.to_owned())
    };
    inside.or_else(library).or_else(named).or_else(world)
}

pub(crate) fn look(root: &Path) -> Found {
    let mut warnings = Vec::new();
    let properties = fs::read(root.join("server.properties")).map(|raw| String::from_utf8_lossy(&raw).into_owned());
    if properties.is_err() {
        warnings.push("There is no server.properties, so the default settings will be used.".to_owned());
    }
    let properties = properties.unwrap_or_default();
    let (mut own, max_players) = settings::imported(&properties);
    let mut level = settings::text(&own, "level").to_owned();
    if !root.join(&level).join("level.dat").is_file() {
        // The name in the settings is wrong if the world was copied from elsewhere.
        let world = find_world(root).and_then(|world| world.strip_prefix(root).ok()?.to_str().map(str::to_owned));
        if let Some(world) = world.filter(|world| !world.is_empty()) {
            own.insert("level".into(), world.clone());
            level = world;
        }
    }
    let has_world = root.join(&level).join("level.dat").is_file();
    if !has_world {
        warnings.push("No world was found, so a new one will be created.".into());
    }

    let all = jars(root);
    let named = NAMED.iter().find_map(|(name, loader)| {
        all.iter().find(|jar| jar.to_lowercase().starts_with(name)).map(|jar| (*loader, Some(jar)))
    });
    let trace = || TRACES.iter().find(|(path, _)| root.join(path).exists()).map(|(_, loader)| (*loader, None));
    let (mut loader, jar) = named.or_else(trace).unwrap_or((Vanilla, None));
    let (version, mc) = loader_version(root, loader);
    let mc_version = Some(mc).filter(|mc| !mc.is_empty()).or_else(|| mc_version(root, &level)).unwrap_or_default();
    if mc_version.is_empty() {
        warnings.push("The version of Minecraft could not be found out: choose it before creating the server.".into());
    }
    if !install::installs(loader) {
        let name = loader_name(loader);
        match jar {
            _ if matches!(loader, Spigot | Bukkit | Pufferfish) => {
                warnings.push(format!("It runs {name}, and will use Paper, which runs the same plugins."));
                loader = Paper;
            }
            Some(jar) => {
                warnings.push(format!("It runs {name}, which Cubel does not install: it will go on with its own jar."));
                own.insert("customServer".into(), jar.clone());
                loader = Custom;
            }
            None => {
                warnings.push(format!("It runs {name}, which Cubel does not install: choose another loader."));
                loader = Vanilla;
            }
        }
    }
    let (mods, plugins) = (jars(&root.join("mods")).len(), jars(&root.join("plugins")).len());
    if mods > 0 && matches!(loader, Vanilla | Paper | Purpur | Folia) {
        warnings
            .push(format!("There are {mods} mods, but no loader for them was found: choose it before creating it."));
    }
    Found {
        name: String::new(),
        loader,
        loader_version: version,
        mc_version,
        has_world,
        mods,
        plugins,
        files: 0,
        settings: own,
        max_players,
        warnings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(files: &[&str]) -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        for file in files {
            let (path, content) = file.split_once('|').unwrap_or((file, ""));
            let path = folder.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        folder
    }

    #[test]
    fn finds_out_what_a_server_runs() {
        for (files, loader, version, mc) in [
            (&["fabric-server-mc.1.21.1-loader.0.16.10-launcher.1.0.1.jar"][..], Fabric, "0.16.10", "1.21.1"),
            (&["run.sh", "libraries/net/minecraftforge/forge/1.20.1-47.2.0/a"], Forge, "47.2.0", "1.20.1"),
            (&["forge-1.12.2-14.23.5.2860.jar"], Forge, "14.23.5.2860", "1.12.2"),
            (&["libraries/net/neoforged/neoforge/21.1.77/a"], Neoforge, "21.1.77", "1.21.1"),
            (&["libraries/net/neoforged/neoforge/21.0.5/a"], Neoforge, "21.0.5", "1.21"),
            (&["paper-1.21.4-10.jar"], Paper, "", "1.21.4"),
            (&["minecraft_server.1.8.9.jar"], Vanilla, "", "1.8.9"),
            (&["spigot-1.16.5.jar"], Paper, "", "1.16.5"),
            (&["mohist-1.20.1-10.jar", "libraries/net/minecraftforge/forge/1.20.1-1/a"], Custom, "", "1.20.1"),
            (&["server.jar", "versions/26.1.2/server-26.1.2.jar"], Vanilla, "", "26.1.2"),
        ] {
            let folder = server(files);
            let found = look(folder.path());
            assert_eq!(
                (found.loader, found.loader_version.as_str(), found.mc_version.as_str()),
                (loader, version, mc),
                "{files:?}"
            );
        }
    }

    #[test]
    fn finds_the_server_and_its_world_inside_folders() {
        let folder = server(&[
            "__MACOSX/a",
            "backup/server/server.properties|level-name=gone\nmax-players=7\ndifficulty=3\nserver-port=1\n",
            "backup/server/maps/old/level.dat",
        ]);
        let root = root_of(folder.path());
        assert!(root.ends_with("backup/server"));
        let found = look(&root);
        assert!(found.has_world);
        assert_eq!(found.settings["level"], "maps/old");
        assert_eq!(found.max_players, 7);
        assert_eq!(found.settings["difficulty"], "", "that of the file stays");
    }
}
