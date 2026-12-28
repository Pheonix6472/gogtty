//! Counts how long a game runs.
//!
//! Whoever watches the game does this, and not the interface. So the time also
//! counts without a network and after gogtty was closed, and a power failure
//! takes no more than the last half minute.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gog_core::Result;
use gog_core::db::Db;
use gog_core::util::now;
use serde::{Deserialize, Serialize};

/// How often the time is written down.
pub const EVERY: Duration = Duration::from_secs(30);

/// Where the time of a game goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub database: PathBuf,
    pub game: String,
    /// Whose time it is on GOG. `None` keeps it on this computer.
    pub user: Option<String>,
}

pub struct Counter {
    db: Db,
    record: Record,
    session: Option<i64>,
    /// Everything before this moment is written down.
    counted: Instant,
    due: Instant,
}

impl Counter {
    /// The game starts now.
    pub fn start(record: &Record) -> Result<Self> {
        let now = Instant::now();
        let mut counter = Self {
            db: Db::open(&record.database)?,
            record: record.clone(),
            session: None,
            counted: now,
            due: now + EVERY,
        };
        counter.write()?;
        Ok(counter)
    }

    /// To be called often while the game runs.
    pub fn tick(&mut self) -> Result<()> {
        if Instant::now() < self.due {
            return Ok(());
        }
        // Also after a failure. The next attempt makes up for it.
        self.due = Instant::now() + EVERY;
        self.write()
    }

    pub fn finish(mut self) -> Result<()> {
        self.write()?;
        self.session.map_or(Ok(()), |id| self.db.end_session(id))
    }

    fn write(&mut self) -> Result<()> {
        // What is left of a second counts the next time.
        let passed = self.counted.elapsed().as_secs();
        let Record { game, user, .. } = &self.record;
        self.session = self.db.add_playtime(game, user.as_deref(), self.session, passed, now())?;
        self.counted += Duration::from_secs(passed);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_while_the_game_runs() {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("library.db");
        let db = Db::open(&database).unwrap();
        let record = Record { database, game: "7".into(), user: Some("me".into()) };
        let seconds = || db.playtimes().unwrap()["7"].seconds;

        let mut counter = Counter::start(&record).unwrap();
        assert!(db.playtimes().unwrap()["7"].last_played > 0);
        // As if the game had started earlier.
        counter.counted -= Duration::from_secs(40);
        counter.tick().unwrap();
        assert_eq!(seconds(), 0, "too early");
        counter.due = Instant::now();
        counter.tick().unwrap();
        assert_eq!(seconds(), 40);
        assert!(db.ended_sessions("me", now()).unwrap().is_empty());

        counter.counted -= Duration::from_secs(25);
        counter.finish().unwrap();
        assert_eq!(seconds(), 65);
        let ended = db.ended_sessions("me", now()).unwrap();
        assert_eq!((ended.len(), ended[0].seconds), (1, 65));
    }
}
