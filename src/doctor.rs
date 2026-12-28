//! When a server with mods fails while it starts, understand why from what the
//! loader says, and repair it if that can be done without losing anything.

use crate::{
    connect::{Code, Error, Result},
    db::{Db, now},
    mods::{self, Added},
    proto::{Mod, ServerActionKind as Kind},
    rooted::join,
    servers::Servers,
    settings::{Settings, flag, text},
};
use regex::Regex;
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::{collections::BTreeSet, sync::LazyLock};

/// Times that it starts a server again after changing something.
const MOST_PASSES: u32 = 8;
/// A mod that nobody named is only trusted if this many downloaded it: anybody
/// can publish one with the name of another.
const KNOWN: i64 = 100_000;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// The last time that the server started well.
    pub worked: Option<i64>,
    /// What the owner undid, which is not done again.
    refused: BTreeSet<String>,
    pub incident: Option<Incident>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    #[default]
    Open,
    Repaired,
    GaveUp,
    Undone,
}

/// A server that does not start, from the first failure to the end.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Incident {
    pub opened: i64,
    pub changed: i64,
    pub outcome: Outcome,
    /// Why it fails, in plain words.
    pub causes: Vec<String>,
    /// What the owner can do.
    pub advice: Vec<String>,
    pub steps: Vec<Step>,
    tried: BTreeSet<String>,
    passes: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Step {
    pub what: String,
    /// Files that were turned off and that were added.
    off: Vec<String>,
    added: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Remedy {
    /// Install the mod with this identifier, that another one needs.
    Install {
        id: String,
        by: String,
    },
    /// Turn off this mod, by its identifier, name or file. Whether it is sure
    /// that it never worked here.
    Off {
        who: String,
        sure: bool,
    },
    TurnOffRepeated,
    Tell(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Trouble {
    cause: String,
    remedy: Remedy,
}

/// What to do after a failure.
pub enum Verdict {
    /// Something changed: start it again.
    Again,
    /// It would fail in the same way.
    Hopeless,
    Unknown,
}

fn re(cell: &'static LazyLock<Regex>) -> &'static Regex {
    cell
}

macro_rules! patterns {
    ($($name:ident = $pattern:expr;)*) => {
        $(static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).unwrap());)*
    };
}

patterns! {
    MARKS = "§.";
    FABRIC_NEEDS = r"(?m)- Mod '(.+?)' \(([\w-]+)\) \S+ requires (.+?) of (?:mod )?(?:'.*?' \()?([\w-]+)\)?, (?:which is (missing)|but only the wrong version is present: ([^!\s]+))!?";
    FABRIC_BREAKS = r"(?m)- Mod '(.+?)' \(([\w-]+)\) \S+ is incompatible with .+? of (?:mod )?(?:'(.*?)' \()?([\w-]+)\)?, ";
    QUILT_NEEDS = r"(?m)^(.+?) requires (.+?) of ([\w-]+), which is missing!\s+- <mods>/(\S.*?\.jar)";
    FORGE_NEEDS = r"(?m)Mod ([\w-]+) requires ([\w-]+) (.+)\n\s*Currently, [\w-]+ is (not installed|\S+)";
    FORGE_LIST = r"Mod ID: '([\w-]+)', Requested by: '([\w-]+)', Expected range: '(.*?)', Actual version: '(.*?)'";
    FABRIC_FAILS = r"provided by '([\w-]+)'";
    FORGE_FAILS = r"Failed to create mod instance\. ModID: ([\w-]+)";
    FORGE_REPORT = r"(?m)^-- (?:MOD|Mod loading issue for:) ([\w-]+) --\n(?:.*\n){1,3}?\s*Failure message: .*\([\w-]+\) (?:has failed to load|encountered an error)";
    MIXIN = r"Mixin apply (?:for mod ([\w-]+) )?failed \S+\.json:\S+ from mod ([\w-]+)";
    NOT_THERE = r"The Mod File \S*/([^/\s]+\.jar) has mods that were not found";
    ONLY_PLAYERS = r"invalid dist DEDICATED_SERVER|in environment type SERVER|(?:NoClassDefFoundError|ClassNotFoundException): net[./]minecraft[./]client[./]";
    JAVA = r"UnsupportedClassVersionError: .*class file version (\d+)";
    REPEATED = r"(?i)duplicate mods?\b";
}

/// Why a server did not start, by its console and its last crash report.
fn diagnose(said: &str) -> Vec<Trouble> {
    let said = re(&MARKS).replace_all(said, "");
    let mut found: Vec<Trouble> = Vec::new();
    let mut add = |cause: String, remedy: Remedy| {
        if !found.iter().any(|one| one.remedy == remedy) {
            found.push(Trouble { cause, remedy });
        }
    };
    let mut needs = |name: &str, by: &str, version: &str, id: &str, has: Option<&str>| {
        let has = has.map(|has| format!(", and there is {has}")).unwrap_or_default();
        match id {
            "minecraft" => add(
                format!("{name} is for another Minecraft: {version}{has}"),
                Remedy::Off { who: by.into(), sure: false },
            ),
            "java" => add(
                format!("{name} needs Java {version}{has}"),
                Remedy::Tell("Choose that version of Java in the settings of the server."),
            ),
            "fabricloader" | "fabric-loader" | "quilt_loader" | "forge" | "neoforge" => add(
                format!("{name} needs another version of the loader: {version}{has}"),
                Remedy::Tell("Choose a newer version of the loader in the settings of the server."),
            ),
            _ => add(format!("{name} needs {id} ({version}){has}"), Remedy::Install { id: id.into(), by: by.into() }),
        }
    };
    for own in re(&FABRIC_NEEDS).captures_iter(&said) {
        needs(&own[1], &own[2], &own[3], &own[4], own.get(6).map(|has| has.as_str()));
    }
    for own in re(&QUILT_NEEDS).captures_iter(&said) {
        needs(&own[1], &own[4], &own[2], &own[3], None);
    }
    for own in re(&FORGE_NEEDS).captures_iter(&said) {
        needs(&own[1], &own[1], own[3].trim(), &own[2], Some(&own[4]).filter(|has| *has != "not installed"));
    }
    for own in re(&FORGE_LIST).captures_iter(&said) {
        needs(&own[2], &own[2], &own[3], &own[1], Some(&own[4]).filter(|has| *has != "[MISSING]"));
    }
    for own in re(&FABRIC_BREAKS).captures_iter(&said) {
        let other = own.get(3).map_or(&own[4], |name| name.as_str());
        add(
            format!("{} does not work together with {other}", &own[1]),
            Remedy::Off { who: own[2].into(), sure: false },
        );
    }
    if re(&REPEATED).is_match(&said) {
        add("a mod is twice".into(), Remedy::TurnOffRepeated);
    }
    if found.is_empty() {
        let players = re(&ONLY_PLAYERS).is_match(&said);
        let fails = [&FABRIC_FAILS, &FORGE_FAILS, &FORGE_REPORT, &NOT_THERE]
            .into_iter()
            .flat_map(|one| re(one).captures_iter(&said))
            .map(|own| own[1].to_owned());
        let mixins = re(&MIXIN).captures_iter(&said).map(|own| own[2].to_owned());
        let fails: BTreeSet<String> = fails.chain(mixins).collect();
        // With several, the one that is only for players is not known.
        let sure = players && fails.len() == 1;
        for who in fails {
            let why = if sure { "is only for players, not for servers" } else { "fails while it loads" };
            found.push(Trouble { cause: format!("{who} {why}"), remedy: Remedy::Off { who, sure } });
        }
    }
    let mut tell = |cause: String, advice| found.push(Trouble { cause, remedy: Remedy::Tell(advice) });
    if let Some(own) = re(&JAVA).captures(&said) {
        let java = own[1].parse::<u32>().unwrap_or_default().saturating_sub(44);
        tell(
            format!("something in the server needs Java {java}"),
            "Choose that version of Java in the settings of the server, or remove what needs it.",
        );
    }
    for (sign, cause, advice) in [
        ("FAILED TO BIND TO PORT", "another program uses the port of the server", "Give another port to the server."),
        ("OutOfMemoryError", "Java ran out of memory", "Give more memory to the server."),
        (
            "session.lock",
            "another program has the world open",
            "Check that nothing else uses the folder of this server.",
        ),
    ] {
        if said.contains(sign) {
            tell(cause.into(), advice);
        }
    }
    found
}

pub fn state(db: &Db, id: &str) -> State {
    let raw: rusqlite::Result<Option<String>> =
        db.with(|tx| tx.query_row("SELECT state FROM doctor WHERE server_id = ?1", [id], |row| row.get(0)).optional());
    raw.ok().flatten().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default()
}

fn save(db: &Db, id: &str, state: &State) -> Result<()> {
    let raw = serde_json::to_string(state).map_err(Error::internal)?;
    db.with(|tx| tx.execute("INSERT OR REPLACE INTO doctor VALUES (?1, ?2)", [id, &raw]))?;
    Ok(())
}

/// The server started well.
pub fn worked(servers: &Servers, id: &str) {
    let db = &servers.accounts.db;
    let mut state = state(db, id);
    state.worked = Some(now());
    if let Some(own) = state.incident.as_mut().filter(|own| own.outcome == Outcome::Open) {
        own.outcome = Outcome::Repaired;
        own.changed = now();
        if !own.steps.is_empty() {
            servers.live(id).say("info", "Doctor: the server works again");
        }
    }
    if let Err(error) = save(db, id, &state) {
        tracing::warn!("doctor of {id}: {}", error.message);
    }
}

fn find<'a>(mods: &'a [Mod], who: &str) -> Option<&'a Mod> {
    let on = || mods.iter().filter(|own| own.enabled);
    on().find(|own| own.mod_id == who || own.file_name == who).or_else(|| on().find(|own| own.display_name == who))
}

fn cannot(why: impl Into<String>) -> Error {
    Error::new(Code::FailedPrecondition, why)
}

struct Patient<'a> {
    servers: &'a Servers,
    id: &'a str,
    settings: &'a Settings,
    worked: Option<i64>,
    /// Whether there is a world that could lose something.
    world: bool,
}

impl Patient<'_> {
    async fn mods(&self) -> Result<Vec<Mod>> {
        mods::with(self.servers, self.id, |_, _, mods| Ok(mods.to_vec())).await
    }

    async fn turn_off(&self, who: &str, sure: bool) -> Result<Step> {
        let own = find(&self.mods().await?, who).cloned();
        let own = own.ok_or_else(|| cannot(format!("there is no file for {who}")))?;
        let put = own.uploaded_at.as_ref().map_or(0, |at| at.seconds);
        // Without a mod, the game removes its blocks and things from the world.
        if !sure && self.world && self.worked.is_none_or(|worked| put <= worked) {
            return Err(cannot(format!(
                "{} may have things in the world, which would be lost without it: turn it off yourself if that is fine",
                own.display_name
            )));
        }
        self.switch(vec![own.file_name.clone()], false).await?;
        let what = format!("turned off {} ({})", own.display_name, own.file_name);
        self.servers.act(self.id, "Doctor", Kind::ModDisable, &what);
        Ok(Step { what, off: vec![own.file_name], added: Vec::new() })
    }

    async fn switch(&self, files: Vec<String>, on: bool) -> Result<()> {
        mods::with(self.servers, self.id, move |own, folder, _| {
            files.iter().try_for_each(|name| {
                let name = if on { format!("{name}{}", mods::OFF) } else { name.clone() };
                mods::turn(own, folder, &name, on)
            })
        })
        .await
    }

    /// Install what a mod needs: first among what its author says in Modrinth
    /// that it needs, and then by its name if many know it.
    async fn install(&self, id: &str, by: &str) -> Result<Step> {
        let catalog = &self.servers.packs.catalog;
        let mut projects = Vec::new();
        // Pieces of the same mod.
        if id == "fabric" || (id.starts_with("fabric-") && id.trim_end_matches(char::is_numeric).ends_with("-v")) {
            projects.push("fabric-api".to_owned());
        }
        if let Some(own) = find(&self.mods().await?, by).cloned() {
            let sum = mods::with(self.servers, self.id, move |files, folder, _| {
                let raw = files.read(&join(folder, &own.file_name), 1 << 30).map_err(Error::internal)?;
                Ok(crate::crypto::hex(&Sha1::digest(&raw)))
            });
            projects.extend(catalog.needs_of(&sum.await?).await.unwrap_or_default());
        }
        for name in [id.to_owned(), id.replace('_', "-"), id.replace('-', "_")] {
            if let Ok((project, downloads)) = catalog.known_mod(&name).await
                && downloads >= KNOWN
            {
                projects.push(project);
            }
        }
        let mut tried = BTreeSet::new();
        for project in projects.into_iter().take(12).filter(|project| tried.insert(project.clone())) {
            let done = mods::install(self.servers, self.id, &project, "", Some(id)).await;
            let Ok(Added { file, needed, superseded }) = done else { continue };
            let what = format!("installed {file}, which {by} needs");
            self.servers.act(self.id, "Doctor", Kind::ModInstall, &what);
            let added = std::iter::once(file).chain(needed).collect();
            return Ok(Step { what, off: superseded, added });
        }
        Err(cannot(format!("{id} was not found in Modrinth for this version: install it by hand")))
    }

    /// The oldest files of the mods that are twice.
    async fn turn_off_repeated(&self) -> Result<Step> {
        let mods = self.mods().await?;
        let newer = |own: &&Mod| {
            let at = |one: &Mod| (one.uploaded_at.map(|at| at.seconds), one.file_name.clone());
            mods.iter()
                .any(|two| two.enabled && !own.mod_id.is_empty() && two.mod_id == own.mod_id && at(two) > at(own))
        };
        let old: Vec<String> =
            mods.iter().filter(|own| own.enabled).filter(newer).map(|one| one.file_name.clone()).collect();
        if old.is_empty() {
            return Err(cannot("delete one of its files"));
        }
        self.switch(old.clone(), false).await?;
        let what = format!("turned off {}: there is another file of the same mod", old.join(" and "));
        self.servers.act(self.id, "Doctor", Kind::ModDisable, &what);
        Ok(Step { what, off: old, added: Vec::new() })
    }

    async fn apply(&self, remedy: &Remedy) -> Result<Step> {
        match remedy {
            Remedy::Install { id, by } if flag(self.settings, "doctorInstallDeps") => {
                match self.install(id, by).await {
                    Ok(step) => Ok(step),
                    // Better without the one that needs it than without a server.
                    Err(error) => self.turn_off(by, false).await.map_err(|_| error),
                }
            }
            Remedy::Install { id, .. } => Err(cannot(format!("install {id}"))),
            Remedy::Off { who, sure } => self.turn_off(who, *sure).await,
            Remedy::TurnOffRepeated => self.turn_off_repeated().await,
            Remedy::Tell(advice) => Err(cannot(*advice)),
        }
    }
}

/// Leave the files as they were before these steps.
async fn undo_steps(servers: &Servers, id: &str, steps: &[Step]) -> Result<Vec<String>> {
    let steps = steps.to_vec();
    mods::with(servers, id, move |files, folder, _| {
        let mut undone = Vec::new();
        for step in steps.iter().rev() {
            for name in &step.added {
                // Turned off and not deleted, in case somebody uses it already.
                if files.is_file(&join(folder, name)) {
                    mods::turn(files, folder, name, false)?;
                    undone.push(format!("{name} is off"));
                }
            }
            for name in &step.off {
                let off = format!("{name}{}", mods::OFF);
                if files.is_file(&join(folder, &off)) && !files.is_file(&join(folder, name)) {
                    mods::turn(files, folder, &off, true)?;
                    undone.push(format!("{name} is on"));
                }
            }
        }
        Ok(undone)
    })
    .await
}

/// Undo the last repair because the owner wants it.
pub async fn undo(servers: &Servers, id: &str) -> Result<Vec<String>> {
    let db = &servers.accounts.db;
    let mut state = state(db, id);
    let Some(own) = state.incident.as_mut().filter(|own| own.can_undo()) else { return Ok(Vec::new()) };
    let undone = undo_steps(servers, id, &own.steps).await?;
    own.outcome = Outcome::Undone;
    own.changed = now();
    state.refused.extend(own.tried.iter().cloned());
    save(db, id, &state)?;
    Ok(undone)
}

impl Incident {
    pub fn can_undo(&self) -> bool {
        self.outcome == Outcome::Repaired && !self.steps.is_empty()
    }
}

/// Look at a server that failed before it was ready.
pub async fn treat(servers: &Servers, id: &str, said: &str) -> Result<Verdict> {
    let record = servers.find(id)?;
    let settings = &record.settings;
    if !flag(settings, "doctorEnabled") {
        return Ok(Verdict::Unknown);
    }
    let live = servers.live(id);
    let _files = live.files.clone().lock_owned().await;
    let db = &servers.accounts.db;
    let mut state = state(db, id);
    let had = state.incident.take().filter(|own| own.outcome == Outcome::Open);
    let troubles = diagnose(said);
    if troubles.is_empty() && had.as_ref().is_none_or(|own| own.steps.is_empty()) {
        return Ok(Verdict::Unknown);
    }
    let mut own = had.unwrap_or_else(|| Incident { opened: now(), ..Default::default() });
    own.changed = now();
    own.passes += 1;
    own.causes = troubles.iter().map(|one| one.cause.clone()).collect();
    own.advice.clear();
    own.causes.iter().for_each(|cause| live.say("warn", format!("Doctor: {cause}")));
    let patient = Patient {
        servers,
        id,
        settings,
        worked: state.worked,
        world: servers.files(id)?.is_file(&join(text(settings, "level"), "level.dat")),
    };
    let repair = text(settings, "doctorMode") != "observe" && mods::folder_of(&record.config).is_ok();
    let mut changed = false;
    for trouble in &troubles {
        let key = format!("{:?}", trouble.remedy);
        if let Remedy::Tell(advice) = trouble.remedy {
            own.advice.push(advice.into());
        } else if state.refused.contains(&key) {
            own.advice.push("The owner undid the repair of this: change the mods by hand".into());
        } else if repair && own.passes <= MOST_PASSES && own.tried.insert(key) {
            match patient.apply(&trouble.remedy).await {
                Ok(step) => {
                    live.say("info", format!("Doctor: {}", step.what));
                    own.steps.push(step);
                    changed = true;
                }
                Err(error) => own.advice.push(error.message),
            }
        }
    }
    let verdict = if changed {
        Verdict::Again
    } else {
        own.outcome = Outcome::GaveUp;
        own.advice.iter().for_each(|advice| live.say("warn", format!("Doctor: {advice}")));
        if !own.steps.is_empty() {
            live.say("warn", "Doctor: it still fails, so the mods are left as they were");
            undo_steps(servers, id, &own.steps).await?;
        }
        Verdict::Hopeless
    };
    state.incident = Some(own);
    save(db, id, &state)?;
    Ok(verdict)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What each loader wrote on 2026-12-28 with broken mods.
    #[test]
    fn understands_the_loaders() {
        let install = |id: &str, by: &str| Remedy::Install { id: id.into(), by: by.into() };
        let off = |who: &str, sure| Remedy::Off { who: who.into(), sure };
        let java = Remedy::Tell("Choose that version of Java in the settings of the server.");
        for (said, wanted) in [
            // Fabric.
            (
                "    - Mod 'Needer' (needer) 1.0.0 requires version 11 or later of cloth-config, which is missing!",
                vec![install("cloth-config", "needer")],
            ),
            (
                "  - Mod 'Javaer' (javaer) 1.0.0 requires version 99 or later of 'OpenJDK 64-Bit Server VM' (java), but only the wrong version is present: 21!",
                vec![java],
            ),
            (
                "  - Mod 'Gamer' (gamer) 1.0.0 requires version 1.16.5 of 'Minecraft' (minecraft), but only the wrong version is present: 1.21.11!",
                vec![off("gamer", false)],
            ),
            (
                "  - Mod 'Breaker' (breaker) 1.0.0 is incompatible with any version of mod 'Badmod' (badmod), yet a conflicting version is present: 1.0.0!",
                vec![off("breaker", false)],
            ),
            (
                "Could not execute entrypoint stage 'main' due to errors, provided by 'badmod' at 'bad.F'!\n    at a.b(C.java:1)\nCaused by: java.lang.NoClassDefFoundError: net/minecraft/client/Minecraft",
                vec![off("badmod", true)],
            ),
            // Quilt.
            (
                "Could not execute entrypoint stage 'main' due to errors, provided by 'badmod'!",
                vec![off("badmod", false)],
            ),
            (
                "-- Error 1 --\n\nNeeder requires version [11, ∞) of cloth-config, which is missing!\n\n- <mods>/fabric-missing.jar\n",
                vec![install("cloth-config", "fabric-missing.jar")],
            ),
            // NeoForge.
            (
                "Error during pre-loading phase: Mod needer requires cloth_config 11 or above\nCurrently, cloth_config is not installed\n",
                vec![install("cloth_config", "needer")],
            ),
            (
                "Failed to create mod instance. ModID: badmod, class bad.N\njava.lang.RuntimeException: Attempted to load class net/minecraft/client/Minecraft for invalid dist DEDICATED_SERVER",
                vec![off("badmod", true)],
            ),
            (
                "-- Mod loading issue for: slow --\nDetails:\n\tMod file: /data/mods/a.jar\n\tFailure message: Slow (slow) has failed to load correctly\n\t\tjava.lang.Boom\n",
                vec![off("slow", false)],
            ),
            // Forge.
            (
                "    Mod ID: 'cloth_config', Requested by: 'needer', Expected range: '[11,)', Actual version: '[MISSING]'\nnet.minecraftforge.fml.ModLoadingException: Mod §eneeder§r requires §6cloth_config§r §o11 or above§r\n§7Currently, §6cloth_config§r§7 is §o§nnot installed",
                vec![install("cloth_config", "needer")],
            ),
            (
                "Mod ID: 'minecraft', Requested by: 'gamer', Expected range: '[1.16.5,1.16.5]', Actual version: '1.20.1'",
                vec![off("gamer", false)],
            ),
            (
                "net.minecraftforge.fml.ModLoadingException: The Mod File /data/mods/forge-nomod.jar has mods that were not found",
                vec![off("forge-nomod.jar", false)],
            ),
            ("[10:00:00] [Server thread/INFO]: Done (3.2s)! For help, type \"help\"", vec![]),
        ] {
            let found: Vec<_> = diagnose(said).into_iter().map(|one| one.remedy).collect();
            assert_eq!(found, wanted, "{said}");
        }
        let java = diagnose(
            "java.lang.UnsupportedClassVersionError: a/B has been compiled by a more recent version of the Java Runtime (class file version 65.0)",
        );
        assert!(java[0].cause.ends_with("Java 21"));
    }
}
