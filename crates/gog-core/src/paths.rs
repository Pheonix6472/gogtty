use std::path::{Path, PathBuf};

use crate::error::{IoContext, Result};
use crate::system;

/// All locations gogtty writes to.
#[derive(Debug, Clone)]
pub struct Paths {
    pub data: PathBuf,
    pub cache: PathBuf,
    pub runtime: PathBuf,
    pub default_games: PathBuf,
}

/// Folder named by a variable, or the usual place in the home directory.
fn folder(var: &str, home: &Path, fallback: &str) -> PathBuf {
    match std::env::var_os(var).map(PathBuf::from) {
        Some(p) if p.is_absolute() => p,
        _ => home.join(fallback),
    }
}

impl Paths {
    pub fn from_env() -> Result<Self> {
        let home = std::env::home_dir()
            .filter(|h| h.is_absolute())
            .ok_or_else(|| crate::Error::other("There is no home directory"))?;
        let default_games = home.join("Games").join("gogtty");
        if cfg!(windows) {
            let data = folder("LOCALAPPDATA", &home, r"AppData\Local").join("gogtty");
            let cache = data.join("cache");
            return Self { runtime: cache.join("run"), data, cache, default_games }.prepare();
        }
        let cache = folder("XDG_CACHE_HOME", &home, ".cache").join("gogtty");
        let runtime = match std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) {
            Some(p) if p.is_absolute() => p.join("gogtty"),
            _ => cache.join("run"),
        };
        Self {
            data: folder("XDG_DATA_HOME", &home, ".local/share").join("gogtty"),
            cache,
            runtime,
            default_games,
        }
        .prepare()
    }

    /// Everything below one directory. Used by tests and the demo mode.
    pub fn under(root: &Path) -> Result<Self> {
        Self {
            data: root.join("data"),
            cache: root.join("cache"),
            runtime: root.join("run"),
            default_games: root.join("games"),
        }
        .prepare()
    }

    fn prepare(self) -> Result<Self> {
        for dir in [&self.data, &self.cache, &self.runtime] {
            // The directories hold tokens and browser sessions.
            system::create_private_dir(dir).at(dir)?;
        }
        Ok(self)
    }

    pub fn database(&self) -> PathBuf {
        self.data.join("library.db")
    }
    pub fn auth(&self) -> PathBuf {
        self.data.join("auth.json")
    }
    /// Session of www.gog.com.
    pub fn website(&self) -> PathBuf {
        self.data.join("website-session")
    }
    pub fn log(&self) -> PathBuf {
        self.cache.join("gogtty.log")
    }
    pub fn images(&self) -> PathBuf {
        self.cache.join("images")
    }
    pub fn browser(&self) -> PathBuf {
        self.data.join("browser")
    }
    pub fn runtimes(&self) -> PathBuf {
        self.data.join("runtimes")
    }
    pub fn redist(&self) -> PathBuf {
        self.data.join("redist")
    }
    pub fn manifest(&self, game: &str) -> PathBuf {
        self.data.join("manifests").join(format!("{game}.json"))
    }
    pub fn support(&self, game: &str) -> PathBuf {
        self.data.join("support").join(game)
    }
    pub fn prefix(&self, game: &str) -> PathBuf {
        self.data.join("prefixes").join(game)
    }
    pub fn save_backups(&self, game: &str) -> PathBuf {
        self.data.join("save-backups").join(game)
    }
    pub fn game_log(&self, game: &str) -> PathBuf {
        self.cache.join("logs").join(format!("{game}.log"))
    }
}

/// Write a file that only the user can read, replacing the old one atomically.
pub fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut file = system::create_private_file(&tmp).at(&tmp)?;
    file.write_all(data).at(&tmp)?;
    file.sync_all().at(&tmp)?;
    drop(file);
    std::fs::rename(&tmp, path).at(path)
}
