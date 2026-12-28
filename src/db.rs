//! SQLite storage and its migrations.

use anyhow::Result;
use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::{
    fs::{OpenOptions, Permissions},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
};

/// Each one runs once, in order. Never edit one that has been released.
const MIGRATIONS: &[&str] = &[
    include_str!("migrations/1_accounts.sql"),
    include_str!("migrations/2_servers.sql"),
    include_str!("migrations/3_modpacks.sql"),
    include_str!("migrations/4_tasks.sql"),
    include_str!("migrations/5_proxy.sql"),
    include_str!("migrations/6_health.sql"),
    include_str!("migrations/7_modules.sql"),
    include_str!("migrations/8_doctor.sql"),
];

pub struct Db(Mutex<Connection>);

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        // Hashes of passwords are nobody else's business. SQLite gives its
        // other files the same mode.
        let file = OpenOptions::new().append(true).create(true).mode(0o600).open(path)?;
        file.set_permissions(Permissions::from_mode(0o600))?;
        Self::prepare(Connection::open(path)?)
    }

    pub fn in_memory() -> Result<Self> {
        Self::prepare(Connection::open_in_memory()?)
    }

    fn prepare(mut conn: Connection) -> Result<Self> {
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;")?;
        let done: usize = conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))?.try_into()?;
        anyhow::ensure!(done <= MIGRATIONS.len(), "the data was written by a newer version of Cubel");
        for (index, sql) in MIGRATIONS.iter().enumerate().skip(done) {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", index as i64 + 1)?;
            tx.commit()?;
        }
        Ok(Self(Mutex::new(conn)))
    }

    /// Run some short queries: all of them count, or none if it fails.
    pub fn with<T, E: From<rusqlite::Error>>(&self, run: impl FnOnce(&Transaction) -> Result<T, E>) -> Result<T, E> {
        let mut conn = self.0.lock();
        let tx = conn.transaction()?;
        let done = run(&tx)?;
        tx.commit()?;
        Ok(done)
    }
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

pub fn setting(tx: &Transaction, key: &str) -> rusqlite::Result<Option<String>> {
    tx.query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| row.get(0)).optional()
}

pub fn set_setting(tx: &Transaction, key: &str, value: &str) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO settings VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_data_private_and_undoes_what_fails() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("panel.db");
        std::fs::write(&path, "").unwrap();
        std::fs::set_permissions(&path, Permissions::from_mode(0o644)).unwrap();
        let db = Db::open(&path).unwrap();
        let failed: Result<()> = db.with(|tx| {
            set_setting(tx, "a", "1")?;
            anyhow::bail!("no")
        });
        assert!(failed.is_err());
        assert_eq!(db.with(|tx| setting(tx, "a")).unwrap(), None);
        db.with(|tx| set_setting(tx, "a", "2")).unwrap();
        drop(db);
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(Db::open(&path).unwrap().with(|tx| setting(tx, "a")).unwrap().as_deref(), Some("2"));
    }
}
