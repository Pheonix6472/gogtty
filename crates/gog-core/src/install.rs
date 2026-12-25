//! Install, update, verify and uninstall games.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::api::Api;
use crate::db::Db;
use crate::download::{JOURNAL, Job, Mode, Outcome, Progress, delete_entry};
use crate::error::{Error, IoContext, Result};
use crate::links::LinkProvider;
use crate::manifest::{self, Manifest, linux, v2};
use crate::models::{Installed, Platform};
use crate::paths::Paths;
use crate::util::{resolve_case, safe_relative};

/// Marks a directory as created by gogtty. Uninstalling requires it.
const MARKER: &str = ".gogtty-game";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    Install,
    Update,
    Verify,
}

impl Action {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Install => "Installing",
            Self::Update => "Updating",
            Self::Verify => "Verifying",
        }
    }
}

/// An entry of the download queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub game_id: String,
    pub title: String,
    pub action: Action,
    pub platform: Platform,
    pub language: String,
    /// Directory that will contain the game's own directory.
    pub library: PathBuf,
}

#[derive(Clone)]
pub struct Installer {
    pub api: Api,
    pub db: Db,
    pub paths: Paths,
}

impl Installer {
    pub async fn run(
        &self,
        task: &Task,
        connections: usize,
        progress: Arc<Progress>,
        cancel: CancellationToken,
    ) -> Result<Outcome> {
        let id = &task.game_id;
        let existing = self.db.installed(id)?;
        let known = Manifest::load(&self.paths.manifest(id)).ok();

        let (target, root, mode) = match (&task.action, &existing) {
            (Action::Verify, Some(game)) => {
                let target = known.clone().ok_or_else(|| {
                    Error::other("The file list is missing. Update the game to restore it")
                })?;
                (target, game.path.clone(), Mode::Verify)
            }
            (Action::Verify, None) => return Err(Error::other("The game is not installed")),
            _ => {
                let owned: HashSet<String> = self.api.owned_ids().await?.into_iter().collect();
                let target =
                    manifest::fetch(&self.api, id, task.platform, &task.language, &owned).await?;
                let root = match &existing {
                    Some(game) => game.path.clone(),
                    None => self.new_root(&task.library, &target)?,
                };
                (target, root, Mode::Sync)
            }
        };
        if let Some(game) = &existing
            && !game.path.is_dir()
        {
            return Err(Error::other(format!(
                "{} is missing. Is the drive mounted?",
                game.path.display()
            )));
        }
        std::fs::create_dir_all(&root).at(&root)?;
        std::fs::write(root.join(MARKER), id).at(&root)?;

        let job = Job {
            http: self.api.http.clone(),
            links: LinkProvider::new(self.api.clone(), &target),
            target: &target,
            installed: if existing.is_some() { known.as_ref() } else { None },
            root: root.clone(),
            support: self.paths.support(id),
            mode,
            connections,
            progress: progress.clone(),
            cancel: cancel.clone(),
        };
        let outcome = job.run().await?;
        if target.platform == Platform::Windows {
            self.install_redist(&target, connections, progress, cancel).await?;
        }

        target.save(&self.paths.manifest(id))?;
        self.db.set_installed(&Installed {
            game_id: id.clone(),
            title: task.title.clone(),
            platform: target.platform,
            path: root,
            version: target.version.clone(),
            build_id: target.build_id.clone(),
            language: target.language.clone(),
            dlcs: target.products.iter().map(|p| p.id.clone()).filter(|p| p != id).collect(),
            size: target.total_size(),
            update_available: None,
        })?;
        Ok(outcome)
    }

    /// Never install into a directory that belongs to something else.
    fn new_root(&self, library: &Path, target: &Manifest) -> Result<PathBuf> {
        let name = safe_relative(&target.install_dir)?;
        let name = name.to_string_lossy().replace(['/', '\\'], "_");
        for n in 1..100 {
            let dir = library.join(if n == 1 { name.clone() } else { format!("{name} ({n})") });
            let free = match std::fs::read_dir(&dir) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
                Err(e) => return Err(Error::Io { path: dir, source: e }),
                Ok(mut entries) => entries.next().is_none(),
            };
            let ours =
                std::fs::read_to_string(dir.join(MARKER)).is_ok_and(|id| id == target.game_id);
            if free || ours {
                return Ok(dir);
            }
        }
        Err(Error::other("No free directory name for the game"))
    }

    /// Download the setup programs that the first launch will need.
    async fn install_redist(
        &self,
        target: &Manifest,
        connections: usize,
        progress: Arc<Progress>,
        cancel: CancellationToken,
    ) -> Result<()> {
        let mut wanted: HashSet<&str> = target.dependencies.iter().map(String::as_str).collect();
        if target.script_interpreter {
            wanted.insert("ISI");
        }
        if wanted.is_empty() {
            return Ok(());
        }
        let list = v2::redist_list(&self.api).await?;
        for dep in list.iter().filter(|d| d.is_shared() && wanted.contains(d.id.as_str())) {
            let marker = self.paths.redist().join(format!("{}.version", dep.id));
            if std::fs::read_to_string(&marker).is_ok_and(|v| v == dep.manifest) {
                continue;
            }
            let bundle = Manifest {
                game_id: dep.id.clone(),
                build_id: dep.manifest.clone(),
                entries: v2::redist_entries(&self.api, dep).await?,
                dirs: Vec::new(),
                ..target.clone()
            };
            Job {
                http: self.api.http.clone(),
                links: LinkProvider::new(self.api.clone(), &bundle),
                target: &bundle,
                installed: None,
                root: self.paths.redist(),
                support: self.paths.redist(),
                mode: Mode::Sync,
                connections,
                progress: progress.clone(),
                cancel: cancel.clone(),
            }
            .run()
            .await?;
            std::fs::write(&marker, &dep.manifest).at(&marker)?;
        }
        Ok(())
    }

    /// Remove the files gogtty installed. Files created by the game stay unless
    /// `everything` is set, which also removes the Proton prefix.
    pub fn uninstall(&self, id: &str, everything: bool) -> Result<()> {
        let game =
            self.db.installed(id)?.ok_or_else(|| Error::other("The game is not installed"))?;
        let marker = game.path.join(MARKER);
        if game.path.exists() {
            if !std::fs::read_to_string(&marker).is_ok_and(|m| m == id) {
                return Err(Error::other(format!(
                    "{} was not created by gogtty, so it is left alone",
                    game.path.display()
                )));
            }
            if everything {
                std::fs::remove_dir_all(&game.path).at(&game.path)?;
            } else {
                let manifest = Manifest::load(&self.paths.manifest(id))?;
                for entry in manifest.entries.iter().filter(|e| !e.support) {
                    delete_entry(&game.path, &entry.path);
                }
                for dir in manifest.dirs.iter().rev() {
                    let _ = std::fs::remove_dir(resolve_case(&game.path, dir));
                }
                for name in [MARKER, JOURNAL] {
                    let _ = std::fs::remove_file(game.path.join(name));
                }
                // Only succeeds if nothing else is left.
                let _ = std::fs::remove_dir(&game.path);
            }
        }
        let mut extra = vec![self.paths.support(id)];
        if everything {
            extra.push(self.paths.prefix(id));
        }
        for dir in extra.iter().filter(|d| d.exists()) {
            std::fs::remove_dir_all(dir).at(dir)?;
        }
        let _ = std::fs::remove_file(self.paths.manifest(id));
        self.db.remove_installed(id)
    }

    /// Delete what a cancelled installation left behind.
    pub fn discard(&self, task: &Task) -> Result<()> {
        let id = &task.game_id;
        if task.action != Action::Install || self.db.installed(id)?.is_some() {
            return Ok(());
        }
        for dir in std::fs::read_dir(&task.library).into_iter().flatten().flatten() {
            let path = dir.path();
            if std::fs::read_to_string(path.join(MARKER)).is_ok_and(|m| m == *id) {
                std::fs::remove_dir_all(&path).at(&path)?;
            }
        }
        let support = self.paths.support(id);
        if support.exists() {
            std::fs::remove_dir_all(&support).at(&support)?;
        }
        Ok(())
    }

    /// Version waiting on GOG's side, if it differs from the installed one.
    pub async fn check_update(&self, game: &Installed) -> Result<Option<String>> {
        let id = &game.game_id;
        let (build, version) = match game.platform {
            Platform::Linux => {
                let v = linux::latest_version(&self.api, id, &game.language).await?;
                (v.clone(), v)
            }
            Platform::Windows => {
                let b = manifest::latest_build(&self.api, id).await?;
                (b.as_ref().map(|b| b.build_id.clone()), b.map(|b| b.version_name))
            }
        };
        let update = build
            .filter(|b| *b != game.build_id)
            .and(version)
            .map(|v| if v.is_empty() { "new build".to_owned() } else { v });
        if update != game.update_available {
            self.db
                .set_installed(&Installed { update_available: update.clone(), ..game.clone() })?;
        }
        Ok(update)
    }
}
