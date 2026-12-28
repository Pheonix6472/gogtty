//! What has to run for a game. The supervisor gets it as a private JSON file.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::playtime::Record;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub label: String,
    pub argv: Vec<String>,
    /// End of the command line, passed on as it is. Only for Windows, where
    /// every program takes its command line apart by itself.
    pub line: String,
    pub env: BTreeMap<String, String>,
    pub cwd: Option<PathBuf>,
    /// Create this file once the step has succeeded.
    pub marker: Option<PathBuf>,
    /// Wait for all processes the step leaves behind, for games that start
    /// through a launcher and exit early.
    pub wait_for_children: bool,
    /// Folder of the game. Windows waits until no program in it runs anymore.
    pub home: Option<PathBuf>,
    /// Changes the system, so Windows has to ask the user first.
    pub admin: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    /// Preparation. A failure is logged and does not stop the launch.
    pub setup: Vec<Step>,
    pub main: Step,
    pub log: Option<PathBuf>,
    /// The supervisor runs inside gamescope and handles Super+Q.
    pub in_gamescope: bool,
    /// Console gogtty runs on. Enables the evdev watcher.
    pub tty: Option<String>,
    /// Written when the main step starts, holds its exit code afterwards.
    pub status: Option<PathBuf>,
    /// Count the time of the main step.
    pub record: Option<Record>,
}

impl Plan {
    pub fn load(path: &Path) -> gog_core::Result<Self> {
        use gog_core::error::IoContext;
        Ok(serde_json::from_slice(&std::fs::read(path).at(path)?)?)
    }

    pub fn save(&self, path: &Path) -> gog_core::Result<()> {
        gog_core::paths::write_private(path, &serde_json::to_vec(self)?)
    }
}
