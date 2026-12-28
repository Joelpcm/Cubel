//! Copies of the worlds and of whole servers, and putting them back.

use crate::{
    accounts::time,
    archive::{Names, check_room, pack, unpack},
    connect::{Code, Error, Result},
    crypto,
    db::now,
    install::OWN,
    proto::{Backup, BackupOperation, BackupReason, BackupScope, ServerActionKind, ServerStatus as Status},
    rooted::{Rooted, join},
    servers::{DOWN, Live, Record, Servers, find, save},
    settings::text,
};
use anyhow::Context;
use parking_lot::Mutex;
use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};
use tokio::sync::OwnedMutexGuard;

/// The copies that the panel makes by itself before something dangerous.
const KEEP_SAFETY: usize = 3;
const SAVING: Duration = Duration::from_secs(120);

/// What is happening with the copies of a server.
#[derive(Default)]
pub struct Operation {
    restoring: AtomicBool,
    running: AtomicBool,
    done: AtomicU64,
    total: AtomicU64,
    error: Mutex<String>,
}

/// Ends the operation however it ends.
struct Running<'a>(&'a Operation);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.running.store(false, Relaxed);
    }
}

/// Tells the copy to stop when nobody waits for it.
struct Abandoned(Arc<AtomicBool>);

impl Drop for Abandoned {
    fn drop(&mut self) {
        self.0.store(true, Relaxed);
    }
}

/// What to copy, and why.
#[derive(Clone, Debug, Default)]
pub struct Order {
    pub scope: BackupScope,
    /// Only for `Paths`.
    pub paths: Vec<String>,
    pub reason: BackupReason,
    pub task: String,
}

/// What a whole copy needs to be put back besides its files.
#[derive(Serialize, Deserialize)]
pub(crate) struct Before {
    pub config: crate::proto::Server,
    pub settings: crate::settings::Settings,
    pub installed: Option<crate::install::Installed>,
    pub pack: Option<crate::packs::Installed>,
}

pub fn list(tx: &Transaction, server: &str) -> Result<Vec<Backup>> {
    let all: Vec<String> = tx
        .prepare("SELECT data FROM backups WHERE server_id = ?1 ORDER BY rowid DESC")?
        .query_map([server], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    all.iter().map(|data| serde_json::from_str(data).map_err(Error::internal)).collect()
}

fn missing() -> Error {
    Error::new(Code::NotFound, "there is no such backup")
}

impl Servers {
    /// Where the copies of a server are.
    pub fn backups_of(&self, id: &str) -> PathBuf {
        self.backups.join(id)
    }

    pub fn backup_operation(&self, id: &str) -> BackupOperation {
        let live = self.live(id);
        let own = &live.operation;
        BackupOperation {
            restoring: own.restoring.load(Relaxed),
            running: own.running.load(Relaxed),
            bytes_done: own.done.load(Relaxed) as i64,
            bytes_total: own.total.load(Relaxed) as i64,
            error: own.error.lock().clone(),
        }
    }

    /// Only one thing at a time touches all the files of a server.
    fn hold(&self, live: &Live) -> Result<OwnedMutexGuard<()>> {
        live.files
            .clone()
            .try_lock_owned()
            .map_err(|_| Error::new(Code::FailedPrecondition, "something else is using the files of the server: wait"))
    }

    /// Copy now, waiting until it ends.
    pub async fn back_up(&self, id: &str, order: Order) -> anyhow::Result<Backup> {
        let live = self.live(id);
        let _files = self.hold(&live)?;
        self.back_up_held(id, &live, order).await
    }

    /// Begin a copy.
    pub fn begin_backup(self: &Arc<Self>, id: &str, order: Order) -> Result<()> {
        self.find(id)?;
        let (servers, live, id) = (self.clone(), self.live(id), id.to_owned());
        let files = self.hold(&live)?;
        tokio::spawn(async move {
            // It says by itself what goes wrong.
            let _ = servers.back_up_held(&id, &live, order).await;
            drop(files);
        });
        Ok(())
    }

    /// The same, for who already holds the files.
    pub(crate) async fn back_up_held(&self, id: &str, live: &Live, order: Order) -> anyhow::Result<Backup> {
        let own = &live.operation;
        own.restoring.store(false, Relaxed);
        own.done.store(0, Relaxed);
        own.total.store(0, Relaxed);
        own.error.lock().clear();
        own.running.store(true, Relaxed);
        let _running = Running(own);
        let safety = matches!(order.reason, BackupReason::BeforeUpdate | BackupReason::BeforeRestore);
        self.rouse(id).await?;
        let paused = if live.status() == Status::Running || live.status() == Status::Unhealthy {
            Some(self.pause_saving(id, live).await)
        } else {
            None
        };
        let done = self.copy(id, live, order).await;
        drop(paused);
        match &done {
            Ok(backup) => {
                live.say("info", format!("backup made: {}", backup.name));
                if safety {
                    self.keep_newest(id, |other| other.reason == backup.reason, KEEP_SAFETY, 0, 0)?;
                }
            }
            Err(error) => {
                live.say("error", format!("the backup failed: {error:#}"));
                *own.error.lock() = format!("{error:#}");
            }
        }
        done
    }

    /// Have the game write everything and nothing more, until the answer is dropped.
    async fn pause_saving(&self, id: &str, live: &Live) -> Paused {
        let paused = Paused { engine: self.engine.clone(), container: crate::servers::container(id) };
        let (_, mut news) = self.console(id, 1);
        for command in ["save-off", "save-all flush"] {
            if let Err(error) = self.engine.input(&paused.container, command).await {
                tracing::warn!("{id}: {error:#}");
            }
        }
        let saved = async {
            while let Ok(line) = news.recv().await {
                if !line.is_command
                    && (line.message.contains("Saved the game") || line.message.contains("Saved the world"))
                {
                    return true;
                }
                // Folia does not have these commands.
                if line.message.rsplit("]: ").next() == Some("save-all flush<--[HERE]") {
                    return false;
                }
            }
            false
        };
        if !tokio::time::timeout(SAVING, saved).await.unwrap_or_default() {
            live.say("warn", "the game did not say that it saved the world: the backup has what it wrote until now");
        }
        paused
    }

    async fn copy(&self, id: &str, live: &Live, order: Order) -> anyhow::Result<Backup> {
        let record = self.find(id)?;
        let files = self.files(id)?;
        let paths = match order.scope {
            BackupScope::Full => vec![String::new()],
            BackupScope::Paths => order.paths.iter().map(|path| path.trim_matches('/').to_owned()).collect(),
            _ => {
                let level = text(&record.settings, "level");
                let all = ["", "_nether", "_the_end"].map(|end| format!("{level}{end}"));
                all.into_iter().filter(|path| files.is_folder(path)).collect()
            }
        };
        anyhow::ensure!(!paths.is_empty(), "there is no world yet");
        let folder = self.backups_of(id);
        std::fs::create_dir_all(&folder)?;
        let scope = match order.scope {
            BackupScope::Full => "server",
            BackupScope::Paths => "files",
            _ => "world",
        };
        let at = chrono::Utc::now().format("%Y-%m-%d_%H-%M-%S");
        let name = format!("{at}_{scope}_{}.zip", &crypto::new_id()[..4]);
        let (path, unfinished) = (folder.join(&name), folder.join(format!("{name}.part")));

        let stop = Arc::new(AtomicBool::default());
        let _abandoned = Abandoned(stop.clone());
        let task = tokio::task::spawn_blocking({
            // Only what this needs, so that the server can be forgotten.
            let (operation, paths, unfinished) = (live.operation.clone(), paths.clone(), unfinished.clone());
            move || {
                let done = (|| {
                    let mut total = 0;
                    for path in &paths {
                        files.walk(path, &mut |inside, folder| {
                            if !folder {
                                total +=
                                    files.reader(inside).and_then(|file| file.metadata()).map_or(0, |meta| meta.len());
                            }
                            Ok(())
                        })?;
                    }
                    operation.total.store(total, Relaxed);
                    check_room(&folder, total)?;
                    let out = std::fs::File::create_new(&unfinished)?;
                    pack(&files, &paths, Names::Whole, io::BufWriter::new(&out), &mut |bytes| {
                        operation.done.fetch_add(bytes, Relaxed);
                        if stop.load(Relaxed) { Err(io::Error::other("it was cancelled")) } else { Ok(()) }
                    })?;
                    out.sync_all()?;
                    std::fs::rename(&unfinished, &path)?;
                    anyhow::Ok(std::fs::metadata(&path)?.len())
                })();
                if done.is_err() {
                    let _ = std::fs::remove_file(&unfinished);
                }
                done
            }
        });
        let size = task.await??;
        let backup = Backup {
            name: name.clone(),
            size: size as i64,
            created_at: Some(time(now())),
            scope: match order.scope {
                BackupScope::Unspecified => BackupScope::World as i32,
                scope => scope as i32,
            },
            reason: order.reason as i32,
            mc_version: record.config.mc_version.clone(),
            modpack_version_id: record.pack.as_ref().map(|pack| pack.version.clone()).unwrap_or_default(),
            paths,
            task_id: order.task,
        };
        let before =
            Before { config: record.config, settings: record.settings, installed: record.installed, pack: record.pack };
        let (data, server) = (serde_json::to_string(&backup)?, serde_json::to_string(&before)?);
        let kept = self.accounts.db.with(|tx| {
            tx.execute("INSERT INTO backups VALUES (?1, ?2, ?3, ?4, ?5)", params![id, name, now(), data, server])
        });
        if kept.is_err() {
            let _ = std::fs::remove_file(self.backups_of(id).join(&name));
        }
        kept?;
        Ok(backup)
    }

    /// Delete the oldest of some copies. Zero days or copies is no limit, and
    /// age alone never leaves fewer than `least`.
    pub fn keep_newest(
        &self,
        id: &str,
        which: impl Fn(&Backup) -> bool,
        most: usize,
        days: i64,
        least: usize,
    ) -> Result<()> {
        let mut all = self.accounts.db.with(|tx| list(tx, id))?;
        all.retain(which);
        for (place, backup) in all.iter().enumerate() {
            let made = backup.created_at.map_or(0, |at| at.seconds);
            let old = days > 0 && made < now() - days * 86400 && place >= least;
            if old || (most > 0 && place >= most) {
                self.delete_backup(id, &backup.name)?;
            }
        }
        Ok(())
    }

    pub fn delete_backup(&self, id: &str, name: &str) -> Result<()> {
        // The name comes from the database from here on, so it is a plain one.
        self.accounts.db.with(|tx| {
            match tx.execute("DELETE FROM backups WHERE server_id = ?1 AND name = ?2", [id, name])? {
                0 => Err(missing()),
                _ => Ok(()),
            }
        })?;
        match std::fs::remove_file(self.backups_of(id).join(name)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(Error::internal(error)),
            _ => Ok(()),
        }
    }

    fn backup(&self, id: &str, name: &str) -> Result<(Backup, Before)> {
        let row: Option<(String, String)> = self.accounts.db.with(|tx| {
            tx.query_row("SELECT data, server FROM backups WHERE server_id = ?1 AND name = ?2", [id, name], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()
        })?;
        let (data, server) = row.ok_or_else(missing)?;
        let read = |error: serde_json::Error| Error::internal(error);
        Ok((serde_json::from_str(&data).map_err(read)?, serde_json::from_str(&server).map_err(read)?))
    }

    pub fn backup_size(&self, id: &str, name: &str) -> Result<u64> {
        self.backup(id, name)?;
        std::fs::metadata(self.backups_of(id).join(name)).map(|meta| meta.len()).map_err(|_| missing())
    }

    /// Begin to put a copy back. The server must be stopped, and waits.
    pub fn begin_restore(self: &Arc<Self>, id: &str, name: &str, safety: bool, who: &str) -> Result<()> {
        let (backup, before) = self.backup(id, name)?;
        let live = self.live(id);
        let files = self.hold(&live)?;
        if !DOWN.contains(&live.status()) {
            return Err(Error::new(Code::FailedPrecondition, "stop the server before restoring a backup"));
        }
        let (servers, id, who) = (self.clone(), id.to_owned(), who.to_owned());
        tokio::spawn(async move {
            let own = &live.operation;
            let name = backup.name.clone();
            let done = async {
                if safety {
                    let order = Order {
                        scope: backup.scope(),
                        paths: backup.paths.clone(),
                        reason: BackupReason::BeforeRestore,
                        ..Default::default()
                    };
                    // There may be nothing to lose yet.
                    let folder = servers.files(&id)?;
                    if order.scope == BackupScope::Full || backup.paths.iter().any(|path| folder.is_folder(path)) {
                        servers.back_up_held(&id, &live, order).await.context("copying first what there is now")?;
                    }
                }
                own.restoring.store(true, Relaxed);
                own.done.store(0, Relaxed);
                own.total.store(backup.size as u64, Relaxed);
                own.error.lock().clear();
                own.running.store(true, Relaxed);
                let _running = Running(own);
                servers.put_back(&id, backup, before).await
            };
            match done.await {
                Ok(()) => {
                    live.say("info", format!("backup restored: {name}"));
                    servers.act(&id, &who, ServerActionKind::BackupRestore, name);
                }
                Err(error) => {
                    live.say("error", format!("the backup could not be restored: {error:#}"));
                    *own.error.lock() = format!("{error:#}");
                }
            }
            drop(files);
        });
        Ok(())
    }

    async fn put_back(&self, id: &str, backup: Backup, before: Before) -> anyhow::Result<()> {
        let archive = self.backups_of(id).join(&backup.name);
        let source = io::BufReader::new(std::fs::File::open(&archive).context("the file of the backup")?);
        let home = self.home(id);
        if backup.scope() == BackupScope::Full {
            let staged = self.imports.stage()?;
            let new = staged.path().join("new");
            let old = staged.path().join("old");
            tokio::task::spawn_blocking(move || {
                std::fs::create_dir(&new)?;
                unpack(&backup.name, source, &Rooted::open(&new)?, &new, "", &|_| {})?;
                // From here on it is quick, and it can go back.
                std::fs::rename(&home, &old)?;
                if let Err(error) = std::fs::rename(&new, &home) {
                    std::fs::rename(&old, &home)?;
                    return Err(error.into());
                }
                drop(staged);
                anyhow::Ok(())
            })
            .await??;
            self.accounts.db.with(|tx| {
                let mut record: Record = find(tx, id)?;
                let config = &mut record.config;
                config.mod_loader = before.config.mod_loader;
                config.mc_version = before.config.mc_version;
                config.docker_image = before.config.docker_image;
                config.modpack_id = before.config.modpack_id;
                config.modpack_version_id = before.config.modpack_version_id;
                config.modpack_update_version_id.clear();
                record.settings = before.settings;
                record.installed = before.installed;
                record.pack = before.pack;
                save(tx, &record)
            })?;
            return Ok(());
        }
        let files = self.files(id)?;
        tokio::task::spawn_blocking(move || {
            // Inside of the server, so that nothing planted there leads out of it.
            let staged = format!("{OWN}/restore-{}", crypto::new_id());
            let done = (|| {
                unpack(&backup.name, source, &files, &home, &staged, &|_| {})?;
                for (index, path) in backup.paths.iter().enumerate() {
                    let old = format!("{staged}/old-{index}");
                    match files.rename(path, &old) {
                        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
                        _ => {}
                    }
                    if let Some((above, _)) = path.rsplit_once('/') {
                        files.create_folder(above)?;
                    }
                    if let Err(error) = files.rename(&join(&staged, path), path) {
                        let _ = files.rename(&old, path);
                        return Err(error.into());
                    }
                }
                anyhow::Ok(())
            })();
            let _ = files.remove(&staged);
            done
        })
        .await?
    }
}

/// While it lives the game does not write the world by itself.
struct Paused {
    engine: Arc<dyn crate::engine::Engine>,
    container: String,
}

impl Drop for Paused {
    fn drop(&mut self) {
        let (engine, container) = (self.engine.clone(), self.container.clone());
        tokio::spawn(async move {
            if let Err(error) = engine.input(&container, "save-on").await {
                tracing::warn!("{container} may not be saving its world: {error:#}");
            }
        });
    }
}
