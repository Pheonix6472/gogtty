//! Local state in SQLite. Values are JSON, so fields can be added freely.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::Result;
use crate::models::{Game, Installed};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS games     (id TEXT PRIMARY KEY, data TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS installed (id TEXT PRIMARY KEY, data TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS kv        (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS playtime  (id TEXT PRIMARY KEY, seconds INTEGER NOT NULL,
                                      last_played INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS saves     (game TEXT, location TEXT, path TEXT,
                                      local_md5 TEXT NOT NULL, cloud_hash TEXT NOT NULL,
                                      PRIMARY KEY (game, location, path));
";

#[derive(Clone)]
pub struct Db(Arc<Mutex<Connection>>);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Playtime {
    pub seconds: u64,
    pub last_played: i64,
}

/// Hashes of a save file at the time of the last sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncedFile {
    pub local_md5: String,
    pub cloud_hash: String,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self(Arc::new(Mutex::new(conn))))
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn all<T: DeserializeOwned>(&self, sql: &str) -> Result<Vec<T>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            // Skip rows an older version wrote in another shape.
            if let Ok(value) = serde_json::from_str(&row?) {
                out.push(value);
            }
        }
        Ok(out)
    }

    pub fn games(&self) -> Result<Vec<Game>> {
        let mut games: Vec<Game> = self.all("SELECT data FROM games")?;
        games.sort_by_key(|g| g.title.to_lowercase());
        Ok(games)
    }

    pub fn replace_games(&self, games: &[Game]) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM games", [])?;
        for g in games {
            tx.execute(
                "INSERT OR REPLACE INTO games VALUES (?1, ?2)",
                params![g.id, serde_json::to_string(g)?],
            )?;
        }
        Ok(tx.commit()?)
    }

    pub fn all_installed(&self) -> Result<Vec<Installed>> {
        self.all("SELECT data FROM installed")
    }

    pub fn installed(&self, id: &str) -> Result<Option<Installed>> {
        let row: Option<String> = self
            .conn()
            .query_row("SELECT data FROM installed WHERE id = ?1", [id], |r| r.get(0))
            .optional()?;
        Ok(row.map(|r| serde_json::from_str(&r)).transpose()?)
    }

    pub fn set_installed(&self, game: &Installed) -> Result<()> {
        self.conn().execute(
            "INSERT OR REPLACE INTO installed VALUES (?1, ?2)",
            params![game.game_id, serde_json::to_string(game)?],
        )?;
        Ok(())
    }

    pub fn remove_installed(&self, id: &str) -> Result<()> {
        self.conn().execute("DELETE FROM installed WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let row: Option<String> = self
            .conn()
            .query_row("SELECT value FROM kv WHERE key = ?1", [key], |r| r.get(0))
            .optional()?;
        Ok(row.and_then(|r| serde_json::from_str(&r).ok()))
    }

    pub fn set<T: Serialize>(&self, key: &str, value: &T) -> Result<()> {
        self.conn().execute(
            "INSERT OR REPLACE INTO kv VALUES (?1, ?2)",
            params![key, serde_json::to_string(value)?],
        )?;
        Ok(())
    }

    pub fn playtimes(&self) -> Result<HashMap<String, Playtime>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT id, seconds, last_played FROM playtime")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get(0)?,
                Playtime { seconds: r.get::<_, i64>(1)? as u64, last_played: r.get(2)? },
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn add_playtime(&self, id: &str, seconds: u64, now: i64) -> Result<()> {
        self.conn().execute(
            "INSERT INTO playtime VALUES (?1, ?2, ?3)
             ON CONFLICT (id) DO UPDATE SET seconds = seconds + ?2, last_played = ?3",
            params![id, seconds as i64, now],
        )?;
        Ok(())
    }

    pub fn synced_files(&self, game: &str, location: &str) -> Result<HashMap<String, SyncedFile>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT path, local_md5, cloud_hash FROM saves WHERE game = ?1 AND location = ?2",
        )?;
        let rows = stmt.query_map([game, location], |r| {
            Ok((r.get(0)?, SyncedFile { local_md5: r.get(1)?, cloud_hash: r.get(2)? }))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn replace_synced_files(
        &self,
        game: &str,
        location: &str,
        files: &HashMap<String, SyncedFile>,
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM saves WHERE game = ?1 AND location = ?2", [game, location])?;
        for (path, f) in files {
            tx.execute(
                "INSERT INTO saves VALUES (?1, ?2, ?3, ?4, ?5)",
                params![game, location, path, f.local_md5, f.cloud_hash],
            )?;
        }
        Ok(tx.commit()?)
    }

    /// Forget everything tied to the account. Installed games stay.
    pub fn clear_account(&self) -> Result<()> {
        self.conn()
            .execute_batch("DELETE FROM games; DELETE FROM kv WHERE key LIKE 'account.%';")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playtime_adds_up() {
        let db = Db::in_memory().unwrap();
        db.add_playtime("1", 60, 100).unwrap();
        db.add_playtime("1", 30, 200).unwrap();
        assert_eq!(db.playtimes().unwrap()["1"], Playtime { seconds: 90, last_played: 200 });
    }

    #[test]
    fn kv_roundtrip() {
        let db = Db::in_memory().unwrap();
        assert_eq!(db.get::<u32>("x").unwrap(), None);
        db.set("x", &5u32).unwrap();
        db.set("account.y", &6u32).unwrap();
        db.clear_account().unwrap();
        assert_eq!(db.get::<u32>("x").unwrap(), Some(5));
        assert_eq!(db.get::<u32>("account.y").unwrap(), None);
    }
}
