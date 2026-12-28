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
CREATE TABLE IF NOT EXISTS sessions  (id INTEGER PRIMARY KEY AUTOINCREMENT, user TEXT NOT NULL,
                                      game TEXT NOT NULL, start INTEGER NOT NULL,
                                      seconds INTEGER NOT NULL, seen INTEGER NOT NULL);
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

/// Time in a game that GOG has not heard of yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaySession {
    pub id: i64,
    pub game: String,
    pub start: i64,
    pub seconds: u64,
}

/// A session that nobody has counted for this long is over, even if its end
/// was never written down. In seconds.
const ABANDONED: i64 = 180;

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

    fn init(mut conn: Connection) -> Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        let tx = conn.transaction()?;
        let known = "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name = 'sessions')";
        let known: bool = tx.query_row(known, [], |r| r.get(0))?;
        tx.execute_batch(SCHEMA)?;
        if !known {
            // Older versions only counted. Nobody told GOG about that time.
            tx.execute(
                "INSERT INTO sessions (user, game, start, seconds, seen)
                 SELECT '', id, last_played - seconds, seconds, 0 FROM playtime",
                [],
            )?;
        }
        tx.commit()?;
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

    /// Add `seconds` that have just passed in a game. With a user they also go
    /// into a session for GOG, a new one unless `session` is still there.
    /// Returns the id of the session.
    pub fn add_playtime(
        &self,
        game: &str,
        user: Option<&str>,
        session: Option<i64>,
        seconds: u64,
        now: i64,
    ) -> Result<Option<i64>> {
        let seconds = seconds as i64;
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO playtime VALUES (?1, ?2, ?3)
             ON CONFLICT (id) DO UPDATE SET seconds = seconds + ?2, last_played = ?3",
            params![game, seconds, now],
        )?;
        let mut known = None;
        if let Some(user) = user {
            let update = "UPDATE sessions SET seconds = seconds + ?2, seen = ?3 WHERE id = ?1";
            known = session;
            if tx.execute(update, params![session, seconds, now])? == 0 {
                tx.execute(
                    "INSERT INTO sessions (user, game, start, seconds, seen)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![user, game, now - seconds, seconds, now],
                )?;
                known = Some(tx.last_insert_rowid());
            }
        }
        tx.commit()?;
        Ok(known)
    }

    pub fn end_session(&self, id: i64) -> Result<()> {
        self.conn().execute("UPDATE sessions SET seen = 0 WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Sessions of a user that are over, the oldest first. Those without a user
    /// are from older versions and belong to whoever is signed in.
    pub fn ended_sessions(&self, user: &str, now: i64) -> Result<Vec<PlaySession>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, game, start, seconds FROM sessions
             WHERE user IN (?1, '') AND seen < ?2 ORDER BY id",
        )?;
        let rows = stmt.query_map(params![user, now - ABANDONED], |r| {
            Ok(PlaySession {
                id: r.get(0)?,
                game: r.get(1)?,
                start: r.get(2)?,
                seconds: r.get::<_, i64>(3)? as u64,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn remove_session(&self, id: i64) -> Result<()> {
        self.conn().execute("DELETE FROM sessions WHERE id = ?1", [id])?;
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
        assert_eq!(db.add_playtime("1", None, None, 60, 100).unwrap(), None);
        db.add_playtime("1", None, None, 30, 200).unwrap();
        assert_eq!(db.playtimes().unwrap()["1"], Playtime { seconds: 90, last_played: 200 });
        assert!(db.ended_sessions("", 9999).unwrap().is_empty());
    }

    #[test]
    fn sessions_wait_for_their_end() {
        let db = Db::in_memory().unwrap();
        let count = |id, seconds, now| db.add_playtime("1", Some("me"), id, seconds, now).unwrap();
        let id = count(None, 0, 1000);
        assert_eq!(count(id, 30, 1030), id);
        let ended = |now| db.ended_sessions("me", now).unwrap();
        assert!(ended(1040).is_empty());
        // Somebody pulled the plug.
        assert_eq!(ended(1300).len(), 1);
        count(id, 30, 1310);
        assert!(ended(1320).is_empty());
        db.end_session(id.unwrap()).unwrap();
        let all = ended(1320);
        assert_eq!((all[0].start, all[0].seconds), (1000, 60));
        assert!(db.ended_sessions("somebody else", 1320).unwrap().is_empty());

        // Signing out keeps them. After sending, the game may still go on.
        db.clear_account().unwrap();
        assert_eq!(ended(1320).len(), 1);
        db.remove_session(id.unwrap()).unwrap();
        let next = count(id, 30, 1340);
        assert_ne!(next, id);
        db.end_session(next.unwrap()).unwrap();
        assert_eq!((ended(1340)[0].start, ended(1340)[0].seconds), (1310, 30));
        assert_eq!(db.playtimes().unwrap()["1"].seconds, 90);
    }

    #[test]
    fn time_of_older_versions_is_reported_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.db");
        let old = Connection::open(&path).unwrap();
        old.execute_batch(
            "CREATE TABLE playtime (id TEXT PRIMARY KEY, seconds INTEGER NOT NULL,
                                    last_played INTEGER NOT NULL);
             INSERT INTO playtime VALUES ('1', 7200, 10000);",
        )
        .unwrap();
        drop(old);
        let db = Db::open(&path).unwrap();
        let all = db.ended_sessions("me", 10_001).unwrap();
        assert_eq!((all.len(), all[0].start, all[0].seconds), (1, 2800, 7200));
        db.remove_session(all[0].id).unwrap();
        drop(db);
        let db = Db::open(&path).unwrap();
        assert!(db.ended_sessions("me", 10_001).unwrap().is_empty());
        assert_eq!(db.playtimes().unwrap()["1"].seconds, 7200);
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
