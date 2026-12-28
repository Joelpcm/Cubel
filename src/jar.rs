//! What a mod or plugin says about itself.

use serde_json::Value;
use std::io::{Read, Seek};
use zip::ZipArchive;

const MOST: u64 = 1 << 20;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct About {
    pub id: String,
    pub name: String,
    pub version: String,
}

/// Read it from the jar. Nothing if it says nothing.
pub fn about(jar: impl Read + Seek) -> Option<About> {
    let mut zip = ZipArchive::new(jar).ok()?;
    let mut text = |name: &str| {
        let mut out = String::new();
        zip.by_name(name).ok()?.take(MOST).read_to_string(&mut out).ok()?;
        Some(out)
    };
    let mut found = None;
    for (file, read) in [
        ("fabric.mod.json", fabric as fn(&str) -> Option<About>),
        ("quilt.mod.json", quilt),
        ("META-INF/neoforge.mods.toml", forge),
        ("META-INF/mods.toml", forge),
        ("mcmod.info", old_forge),
        ("paper-plugin.yml", plugin),
        ("plugin.yml", plugin),
    ] {
        found = text(file).and_then(|raw| read(&raw));
        if found.is_some() {
            break;
        }
    }
    let mut about = found?;
    if about.version.contains("${") {
        // Forge writes there the version of the jar.
        let manifest = text("META-INF/MANIFEST.MF").unwrap_or_default();
        let version = manifest.lines().find_map(|line| line.strip_prefix("Implementation-Version:"));
        about.version = version.map(|version| version.trim().to_owned()).unwrap_or_default();
    }
    Some(about)
}

/// The version of Minecraft that the jar of a server carries.
pub fn game(jar: impl Read + Seek) -> Option<String> {
    let mut raw = String::new();
    ZipArchive::new(jar).ok()?.by_name("version.json").ok()?.take(MOST).read_to_string(&mut raw).ok()?;
    let own: Value = serde_json::from_str(&raw).ok()?;
    Some(own["id"].as_str()?.to_owned())
}

/// Whether a mod says that it does nothing in a server.
pub fn only_for_players(jar: impl Read + Seek) -> bool {
    let Ok(mut zip) = ZipArchive::new(jar) else { return false };
    let mut json = |name: &str| {
        let mut out = String::new();
        zip.by_name(name).ok()?.take(MOST).read_to_string(&mut out).ok()?;
        serde_json::from_str::<Value>(&out.replace(['\n', '\r', '\t'], " ")).ok()
    };
    if let Some(own) = json("quilt.mod.json") {
        return own["minecraft"]["environment"] == "client";
    }
    json("fabric.mod.json").is_some_and(|own| own["environment"] == "client")
}

fn word(value: &Value) -> String {
    value.as_str().unwrap_or_default().trim().to_owned()
}

fn of(id: &Value, name: &Value, version: &Value) -> Option<About> {
    let id = word(id);
    let name = Some(word(name)).filter(|name| !name.is_empty()).unwrap_or_else(|| id.clone());
    (!id.is_empty()).then(|| About { id, name, version: word(version) })
}

fn fabric(raw: &str) -> Option<About> {
    // Many have line breaks inside of texts, which JSON does not allow.
    let own: Value = serde_json::from_str(&raw.replace(['\n', '\r', '\t'], " ")).ok()?;
    of(&own["id"], &own["name"], &own["version"])
}

fn quilt(raw: &str) -> Option<About> {
    let own: Value = serde_json::from_str(&raw.replace(['\n', '\r', '\t'], " ")).ok()?;
    let own = &own["quilt_loader"];
    of(&own["id"], &own["metadata"]["name"], &own["version"])
}

fn forge(raw: &str) -> Option<About> {
    let own: Value = toml::from_str(raw).ok()?;
    let first = &own["mods"][0];
    of(&first["modId"], &first["displayName"], &first["version"])
}

fn old_forge(raw: &str) -> Option<About> {
    let own: Value = serde_json::from_str(&raw.replace(['\n', '\r', '\t'], " ")).ok()?;
    let list = if own.is_array() { &own } else { &own["modList"] };
    of(&list[0]["modid"], &list[0]["name"], &list[0]["version"])
}

/// Only the first level of the file matters, one value in each line.
fn plugin(raw: &str) -> Option<About> {
    let get = |key: &str| {
        let line = raw.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix(':'))?;
        Some(line.trim().trim_matches(['"', '\'']).to_owned()).filter(|value| !value.is_empty())
    };
    let name = get("name")?;
    Some(About { id: name.to_lowercase(), name, version: get("version").unwrap_or_default() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    fn jar(files: &[(&str, &str)]) -> Option<About> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, content) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        about(zip.finish().unwrap())
    }

    #[test]
    fn knows_the_kinds_of_mods() {
        let found = |id: &str, name: &str, version: &str| {
            Some(About { id: id.into(), name: name.into(), version: version.into() })
        };
        let fabric = "{\"id\":\"lithium\",\"name\":\"Lithium\",\"version\":\"1\",\"description\":\"two\nlines\"}";
        assert_eq!(jar(&[("fabric.mod.json", fabric)]), found("lithium", "Lithium", "1"));
        let forge = "[[mods]]\nmodId=\"jei\"\nversion=\"${file.jarVersion}\"\ndisplayName=\"JEI\"";
        let manifest = "Manifest-Version: 1.0\r\nImplementation-Version: 19.5\r\n";
        assert_eq!(
            jar(&[("META-INF/mods.toml", forge), ("META-INF/MANIFEST.MF", manifest)]),
            found("jei", "JEI", "19.5")
        );
        assert_eq!(jar(&[("mcmod.info", "[{\"modid\":\"a\",\"version\":\"2\"}]")]), found("a", "a", "2"));
        let plugin = "main: a.B\nname: 'LuckPerms'\nversion: 5.4\ncommands:\n  name: x\n";
        assert_eq!(jar(&[("plugin.yml", plugin)]), found("luckperms", "LuckPerms", "5.4"));
        assert_eq!(jar(&[("a.class", "")]), None);
        assert_eq!(about(Cursor::new(b"not a jar")), None);
    }
}
