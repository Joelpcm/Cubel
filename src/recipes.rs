//! The modules that come with Cubel. Each one is a program that its authors
//! publish, run in our own images as if it were a server.

use crate::{
    bedrock,
    engine::{HOME, Mount},
    install::{Installer, Progress, Sum, java_image},
    leaves::{self, Format},
    proto::{
        ModuleConfigField as Field, ModuleConfigFieldType as Kind, ModuleConfigOption, ModuleProtocol, ModuleTemplate,
        ModuleTemplateType, NetworkPort,
    },
    rooted::Rooted,
    routing::lan_ip,
    servers::{Record, Servers},
    settings::{GAME_PORT, text},
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::collections::HashMap;

const GEYSER: &str = "builtin-geyser";
const BLUEMAP: &str = "builtin-bluemap";
const PLAYIT: &str = "builtin-playit";
const MAP_PORT: i32 = 8100;

fn field(env: &str, label: &str, description: &str, kind: Kind) -> Field {
    Field {
        env: env.into(),
        label: label.into(),
        description: description.into(),
        r#type: kind as i32,
        ..Default::default()
    }
}

fn choose(field: Field, options: &[(&str, &str)]) -> Field {
    let options =
        options.iter().map(|(value, label)| ModuleConfigOption { value: (*value).into(), label: (*label).into() });
    Field { options: options.collect(), default_value: field.default_value.clone(), ..field }
}

fn port(name: &str, number: i32, protocol: ModuleProtocol) -> NetworkPort {
    NetworkPort { name: name.into(), container_port: number, protocol: protocol as i32, ..Default::default() }
}

/// What can be added to a server without writing a template.
pub fn templates() -> Vec<ModuleTemplate> {
    let common = |id: &str, name: &str, icon: &str| ModuleTemplate {
        id: id.into(),
        name: name.into(),
        icon: icon.into(),
        r#type: ModuleTemplateType::Builtin as i32,
        requires_server: true,
        ..Default::default()
    };
    let geyser = ModuleTemplate {
        category: "players".into(),
        description:
            "Lets people with Bedrock (phones, consoles, Windows) join this Java server with their own account.".into(),
        documentation: "Geyser translates between both games, and Floodgate, which Cubel installs in the server, \
            lets them in without a Java account. Restart the server once after adding it. To play from outside your \
            network, open the port in your router for TCP and UDP. With Paper and the like it works with any version, \
            because it also installs ViaVersion and ViaBackwards. With mods, the server needs the same version of \
            Minecraft as Geyser."
            .into(),
        config_fields: vec![
            Field {
                default_value: "{{server.name}}".into(),
                ..field("NAME", "Name", "What Bedrock shows in its list of servers", Kind::String)
            },
            choose(
                Field {
                    default_value: "nethernet".into(),
                    ..field("TRANSPORT", "Way to connect", "Change it only if people cannot join", Kind::Select)
                },
                &[("nethernet", "NetherNet, for the current versions"), ("raknet", "RakNet, the old one")],
            ),
            field(
                "ADDRESSES",
                "Other addresses",
                "Only if people cannot join: the addresses of this machine that they use, separated by commas",
                Kind::String,
            ),
        ],
        ports: vec![NetworkPort { host_port: 19132, ..port("Bedrock", 19132, ModuleProtocol::Udp) }],
        default_memory: 1024,
        ..common(GEYSER, "Bedrock (Geyser)", "smartphone")
    };
    let bluemap = ModuleTemplate {
        category: "maps".into(),
        description: "A map of the worlds in three dimensions, to look at in the browser.".into(),
        documentation:
            "BlueMap only reads the worlds. The first time it draws all of them, which can take hours in big \
            ones; then only what changes. It downloads the textures from Mojang."
                .into(),
        config_fields: vec![Field {
            default_value: "1".into(),
            min: Some(1),
            max: Some(64),
            ..field(
                "THREADS",
                "Processor cores for drawing",
                "With more it ends before, but it leaves less for the server",
                Kind::Int,
            )
        }],
        ports: vec![port("Web", MAP_PORT, ModuleProtocol::Http)],
        default_access_urls: vec!["http://{{host.address}}:{{module.ports.Web.host_port}}".into()],
        default_memory: 2048,
        ..common(BLUEMAP, "Map (BlueMap)", "map")
    };
    let playit = ModuleTemplate {
        category: "network".into(),
        description: "An address on the Internet for this server, without opening ports in the router.".into(),
        documentation: "It uses the free service of playit.gg. Make an account there, create an agent of the kind \
            Docker, and paste its secret key here. Then create a tunnel for Minecraft Java whose local address is \
            127.0.0.1 with the port 25565. The rest of the ports of the server (such as that of the voice chat) are \
            also there with their own number. The server sees everybody come from this machine."
            .into(),
        config_fields: vec![Field {
            required: true,
            ..field(
                "SECRET_KEY",
                "Secret key of the agent",
                "playit.gg gives it when creating the agent. Nobody can read it here afterwards",
                Kind::Password,
            )
        }],
        default_access_urls: vec!["https://playit.gg/account/tunnels".into()],
        default_memory: 256,
        ..common(PLAYIT, "Tunnel (playit.gg)", "globe")
    };
    vec![geyser, bluemap, playit]
}

pub struct Job<'a> {
    pub servers: &'a Servers,
    pub client: &'a reqwest::Client,
    pub record: &'a Record,
    /// The folder of the module.
    pub files: &'a Rooted,
    pub env: &'a HashMap<String, String>,
    pub ports: &'a [NetworkPort],
    pub progress: Progress<'a>,
}

/// What to run, and what the owner should know.
#[derive(Default)]
pub struct Made {
    pub image: String,
    pub command: Vec<String>,
    pub mounts: Vec<Mount>,
    /// It is the same outside and inside: it tells it to the players.
    pub same_ports: bool,
    pub notice: String,
}

pub async fn make(template: &str, job: &Job<'_>) -> Result<Made> {
    match template {
        GEYSER => geyser(job).await,
        BLUEMAP => bluemap(job).await,
        PLAYIT => playit(job).await,
        _ => anyhow::bail!("this version of Cubel does not have that module"),
    }
}

#[derive(Deserialize)]
struct Release {
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    digest: Option<String>,
}

/// The last version of something published in GitHub.
async fn released(client: &reqwest::Client, project: &str, wanted: impl Fn(&str) -> bool) -> Result<(String, String)> {
    let url = format!("https://api.github.com/repos/{project}/releases/latest");
    let release: Release = client.get(&url).send().await?.error_for_status()?.json().await?;
    let asset =
        release.assets.into_iter().find(|one| wanted(&one.name)).context("it is not published for this machine")?;
    let digest = asset.digest.as_deref().and_then(|digest| digest.strip_prefix("sha256:"));
    let digest = digest.context("it is published without a way to check it")?.to_owned();
    Ok((asset.browser_download_url, digest))
}

/// Have the last version of a program. Without Internet, the one there was.
async fn have(
    installer: &Installer,
    files: &Rooted,
    path: &str,
    newest: Result<(String, String)>,
    progress: Progress<'_>,
) -> Result<()> {
    let mark = format!("{path}.sha256");
    let there = files.is_file(path).then(|| files.read(&mark, 128).ok()).flatten();
    let done = match newest {
        Ok((_, sum)) if there.as_deref() == Some(sum.as_bytes()) => return Ok(()),
        Ok((url, sum)) => match installer.download(&url, Some(Sum::Sha256(&sum)), files, path, progress).await {
            Ok(()) => return Ok(files.write(&mark, sum.as_bytes())?),
            Err(error) => error,
        },
        Err(error) => error,
    };
    ensure!(there.is_some(), "it could not be downloaded: {done:#}");
    progress(format!("the last version could not be looked for, so it goes on with the one it has: {done:#}"));
    Ok(())
}

/// A text as YAML and HOCON write it, which are those of JSON.
fn quoted(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

async fn geyser(job: &Job<'_>) -> Result<Made> {
    let (key, changed) = bedrock::prepare(job.servers, job.client, job.record, job.progress).await?;
    let newest = bedrock::newest(job.client, "geyser", "standalone").await;
    have(&job.servers.installer, job.files, "Geyser.jar", newest, job.progress).await?;
    job.files.write("key.pem", &key)?;
    let port = job.ports.first().context("it needs a port")?.host_port;
    let own = lan_ip().map(|ip| ip.to_string());
    let addresses = own.into_iter().chain(
        job.env
            .get("ADDRESSES")
            .into_iter()
            .flat_map(|all| all.split(',').map(|one| one.trim().to_owned()).filter(|one| !one.is_empty())),
    );
    let addresses: Vec<String> =
        addresses.map(|one| if one.contains(':') { quoted(&one) } else { quoted(&format!("{one}:{port}")) }).collect();
    let value = |name: &str| job.env.get(name).map(String::as_str).unwrap_or_default();
    let name = quoted(value("NAME"));
    let wanted = [
        ("bedrock.address", quoted("0.0.0.0")),
        ("bedrock.port", port.to_string()),
        ("bedrock.transport", value("TRANSPORT").to_owned()),
        ("bedrock.signaling.advertise-addresses", format!("[{}]", addresses.join(", "))),
        ("java.address", quoted("127.0.0.1")),
        ("java.port", GAME_PORT.to_string()),
        ("java.auth-type", "floodgate".into()),
        ("motd.primary-motd", name.clone()),
        ("motd.secondary-motd", name.clone()),
        ("gameplay.server-name", name),
        ("advanced.floodgate-key-file", "key.pem".into()),
        ("enable-metrics", "false".into()),
    ]
    .map(|(key, value)| (key.to_owned(), value));
    let old = job.files.read("config.yml", 1 << 20).ok().and_then(|raw| String::from_utf8(raw).ok());
    // What it completes by itself stays. If it changed its format, it begins
    // again.
    let kept = old.and_then(|old| {
        let (new, failed) = leaves::set(Format::Yaml, &old, &wanted).ok()?;
        failed.is_empty().then_some(new)
    });
    let new = kept.unwrap_or_else(|| format!("{}config-version: 12\n", yaml(&wanted)));
    job.files.write("config.yml", new.as_bytes())?;
    let command = ["java", "-Dlog4j2.disableJmx=true", "-XX:MaxRAMPercentage=70", "-jar", "Geyser.jar"];
    Ok(Made {
        image: java_image(21),
        command: command.map(str::to_owned).into(),
        same_ports: true,
        notice: if changed {
            "restart the server once, so that it loads what Bedrock needs".into()
        } else {
            String::new()
        },
        ..Default::default()
    })
}

/// Nested settings, for keys that come together with those of their group.
fn yaml(wanted: &[(String, String)]) -> String {
    let (mut out, mut open) = (String::new(), Vec::<&str>::new());
    for (key, value) in wanted {
        let mut path: Vec<&str> = key.split('.').collect();
        let last = path.pop().unwrap_or_default();
        let same = open.iter().zip(&path).take_while(|(a, b)| a == b).count();
        for (depth, group) in path.iter().enumerate().skip(same) {
            out += &format!("{}{group}:\n", "  ".repeat(depth));
        }
        out += &format!("{}{last}: {value}\n", "  ".repeat(path.len()));
        open = path;
    }
    out
}

async fn bluemap(job: &Job<'_>) -> Result<Made> {
    let id = &job.record.config.id;
    let level = match text(&job.record.settings, "level") {
        "" => "world",
        own => own,
    };
    let server = job.servers.files(id)?;
    ensure!(server.is_folder(level), "there is no world yet: start the server once first");
    let newest = released(job.client, "BlueMap-Minecraft/BlueMap", |name| name.ends_with("-cli.jar")).await;
    have(&job.servers.installer, job.files, "bluemap.jar", newest, job.progress).await?;

    let threads = job.env.get("THREADS").map(String::as_str).unwrap_or("1");
    for folder in ["config", "config/maps"] {
        job.files.create_folder(folder)?;
    }
    let core = format!("accept-download: true\ndata: \"bluemap\"\nrender-thread-count: {threads}\nmetrics: false\n");
    job.files.write("config/core.conf", core.as_bytes())?;
    let web = format!("enabled: true\nwebroot: \"web\"\nport: {MAP_PORT}\n");
    job.files.write("config/webserver.conf", web.as_bytes())?;

    let mut mounts = Vec::new();
    let mut place = |name: &str| {
        let target = format!("/worlds/{name}");
        let mount = Mount { source: job.servers.home(id).join(name), target: target.clone(), read_only: true };
        if !mounts.contains(&mount) {
            mounts.push(mount);
        }
        target
    };
    let dark = "ambient-light: 0.6\nremove-caves-below-y: -10000\ncave-detection-ocean-floor: -5\n";
    let maps = [
        ("overworld", "Overworld", "", String::new()),
        (
            "the_nether",
            "Nether",
            "_nether",
            format!("sky-color: \"#290000\"\nvoid-color: \"#150000\"\n{dark}render-mask: [{{ max-y: 90 }}]\n"),
        ),
        ("the_end", "End", "_the_end", format!("sky-color: \"#080010\"\nvoid-color: \"#080010\"\n{dark}")),
    ];
    for (at, (dimension, name, end, more)) in maps.into_iter().enumerate() {
        // Paper keeps each dimension in a folder of its own.
        let own = format!("{level}{end}");
        let world = place(if server.is_folder(&own) { &own } else { level });
        let map = format!(
            "world: {}\ndimension: \"minecraft:{dimension}\"\nname: \"{name}\"\nsorting: {at}\n{more}",
            quoted(&world)
        );
        job.files.write(&format!("config/maps/{dimension}.conf"), map.as_bytes())?;
    }
    let command = ["java", "-XX:MaxRAMPercentage=70", "-jar", "bluemap.jar", "-c", "config", "-r", "-u", "-w"];
    // Its last version is made for this one.
    Ok(Made { image: java_image(25), command: command.map(str::to_owned).into(), mounts, ..Default::default() })
}

async fn playit(job: &Job<'_>) -> Result<Made> {
    let machine = if cfg!(target_arch = "aarch64") { "aarch64" } else { "amd64" };
    let wanted = format!("playit-linux-{machine}");
    let newest = released(job.client, "playit-cloud/playit-agent", |name| name == wanted).await;
    have(&job.servers.installer, job.files, "playit", newest, job.progress).await?;
    let key = job.env.get("SECRET_KEY").map(|key| key.trim()).unwrap_or_default();
    job.files.write("playit.toml", format!("secret_key = {}\n", quoted(key)).as_bytes())?;
    // What is downloaded cannot run by itself: the copy in memory can.
    let run = format!(
        "cp {HOME}/playit /tmp/playit && chmod 700 /tmp/playit && \
         exec /tmp/playit --secret-path {HOME}/playit.toml --socket-path /tmp/playit.sock --platform-docker"
    );
    Ok(Made { image: java_image(21), command: vec!["sh".into(), "-c".into(), run], ..Default::default() })
}

/// Whether its ports are for TCP and UDP at the same time.
pub fn both_ways(template: &str) -> bool {
    template == GEYSER
}

pub fn is_ours(template: &str) -> bool {
    [GEYSER, BLUEMAP, PLAYIT].contains(&template)
}

/// What a module is still doing before it can be used in full, from what it
/// writes: the last lines first.
pub fn doing<'a>(template: &str, mut lines: impl Iterator<Item = &'a str>) -> Option<String> {
    if template != BLUEMAP {
        return None;
    }
    lines.find_map(|line| {
        if line.contains("maps are now all up-to-date") {
            return Some(None);
        }
        if line.contains("Downloading '") || line.contains("Loading resources") {
            return Some(Some("Getting ready: the map cannot be opened yet".to_owned()));
        }
        let (_, rest) = line.split_once("updating map '")?;
        let (map, rest) = rest.split_once("': ")?;
        let done = rest.split(['.', '%']).next()?;
        let left = rest.split_once("(ETA: ").and_then(|(_, left)| left.strip_suffix(')'));
        let left = left.map(|left| format!(", {left} left")).unwrap_or_default();
        Some(Some(format!("Drawing the map {map}: {done}%{left}. What is not drawn yet looks black")))
    })?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_how_much_of_the_map_is_drawn() {
        let mut lines = vec!["[15:43:41 INFO] Loading resources..."];
        let said = |lines: &[&str]| doing(BLUEMAP, lines.iter().rev().copied());
        assert_eq!(said(&lines).unwrap(), "Getting ready: the map cannot be opened yet");
        lines.push("[15:43:54 INFO] updating map 'overworld': 15.571% (ETA: 1.8 minutes)");
        lines.push("[15:43:55 INFO] something else");
        let drawing = "Drawing the map overworld: 15%, 1.8 minutes left. What is not drawn yet looks black";
        assert_eq!(said(&lines).unwrap(), drawing);
        assert_eq!(doing(GEYSER, lines.iter().rev().copied()), None);
        lines.push("[15:44:52 INFO] Your maps are now all up-to-date!");
        assert_eq!(said(&lines), None);
    }

    #[test]
    fn writes_settings_by_groups() {
        let wanted = [("a.b", "1"), ("a.c.d", "[x]"), ("a.c.e", "2"), ("f", "3")];
        let wanted = wanted.map(|(key, value)| (key.to_owned(), value.to_owned()));
        let text = yaml(&wanted);
        assert_eq!(text, "a:\n  b: 1\n  c:\n    d: [x]\n    e: 2\nf: 3\n");
        let (same, failed) = leaves::set(Format::Yaml, &text, &wanted).unwrap();
        assert!(same == text && failed.is_empty(), "{failed:?}");
    }
}
