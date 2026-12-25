//! Downloads GE-Proton, umu-launcher and comet into the user's directory.
//! Windows only needs comet.
//!
//! Each file comes from the project's GitHub release and has to match the
//! SHA-256 digest GitHub publishes for it.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use gog_core::error::IoContext;
use gog_core::util::hex;
use gog_core::{Error, Result, http};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::session::which;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Proton,
    Umu,
    Comet,
}

impl Tool {
    /// The ones this system needs.
    pub const ALL: &[Self] =
        if cfg!(windows) { &[Self::Comet] } else { &[Self::Proton, Self::Umu, Self::Comet] };

    pub fn label(self) -> &'static str {
        match self {
            Self::Proton => "GE-Proton",
            Self::Umu => "umu-launcher",
            Self::Comet => "comet",
        }
    }

    pub fn purpose(self) -> &'static str {
        match self {
            Self::Proton => "runs Windows games",
            Self::Umu => "starts Proton outside of Steam",
            Self::Comet => "achievements and playtime sync",
        }
    }

    fn dir(self) -> &'static str {
        match self {
            Self::Proton => "proton",
            Self::Umu => "umu",
            Self::Comet => "comet",
        }
    }

    fn repo(self) -> &'static str {
        match self {
            Self::Proton => "GloriousEggroll/proton-ge-custom",
            Self::Umu => "Open-Wine-Components/umu-launcher",
            Self::Comet => "imLinguin/comet",
        }
    }

    fn wants(self, asset: &str) -> bool {
        match self {
            Self::Proton => {
                asset.ends_with(".tar.gz") && !asset.contains("aarch64") && !asset.contains("arm64")
            }
            Self::Umu => asset.ends_with("-zipapp.tar"),
            Self::Comet if cfg!(windows) => asset == "comet-x86_64-pc-windows-msvc.exe",
            Self::Comet => {
                asset == "comet-x86_64-unknown-linux-gnu" || asset == "dummy-service.zip"
            }
        }
    }

    /// Program or directory whose presence proves the tool is complete.
    fn entry(self) -> &'static str {
        match self {
            Self::Proton => "proton",
            Self::Umu => "umu-run",
            Self::Comet => COMET,
        }
    }
}

const COMET: &str = if cfg!(windows) { "comet.exe" } else { "comet" };

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Installed {
    version: String,
}

#[derive(Debug, Default)]
pub struct ToolProgress {
    pub total: AtomicU64,
    pub done: AtomicU64,
}

#[derive(Clone)]
pub struct Runtimes {
    root: PathBuf,
    http: reqwest::Client,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
    browser_download_url: String,
}

impl Runtimes {
    pub fn new(root: PathBuf, http: reqwest::Client) -> Self {
        Self { root, http }
    }

    pub fn dir(&self, tool: Tool) -> PathBuf {
        self.root.join(tool.dir())
    }

    /// Path of the tool's program. A umu-run installed by the distribution is
    /// preferred over the private copy.
    pub fn program(&self, tool: Tool) -> Option<PathBuf> {
        if tool == Tool::Umu
            && let Some(p) = which("umu-run")
        {
            return Some(p);
        }
        let path = self.dir(tool).join(tool.entry());
        path.is_file().then_some(path)
    }

    pub fn dummy_service(&self) -> Option<PathBuf> {
        let path = self.dir(Tool::Comet).join("GalaxyCommunication.exe");
        path.is_file().then_some(path)
    }

    pub fn version(&self, tool: Tool) -> Option<String> {
        if tool == Tool::Umu && which("umu-run").is_some() {
            return Some("system package".into());
        }
        let data = std::fs::read(self.dir(tool).join("gogtty.json")).ok()?;
        self.program(tool)?;
        serde_json::from_slice::<Installed>(&data).ok().map(|i| i.version)
    }

    /// Install the newest release. Returns its version.
    pub async fn install(&self, tool: Tool, progress: Arc<ToolProgress>) -> Result<String> {
        let url = format!("https://api.github.com/repos/{}/releases/latest", tool.repo());
        let release: Release = http::json(self.http.get(url), "the release list").await?;
        if self.version(tool).as_ref() == Some(&release.tag_name) {
            return Ok(release.tag_name);
        }
        let assets: Vec<&Asset> = release.assets.iter().filter(|a| tool.wants(&a.name)).collect();
        if assets.is_empty() {
            return Err(Error::other(format!("{} has no usable download", tool.label())));
        }
        progress.total.store(assets.iter().map(|a| a.size).sum(), Relaxed);
        progress.done.store(0, Relaxed);

        std::fs::create_dir_all(&self.root).at(&self.root)?;
        let staging = self.root.join(format!("{}.new", tool.dir()));
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging).at(&staging)?;
        for asset in assets {
            let file = staging.join("download");
            self.download(asset, &file, &progress).await?;
            let (name, dir) = (asset.name.clone(), staging.clone());
            tokio::task::spawn_blocking(move || unpack(&name, &file, &dir))
                .await
                .map_err(|e| Error::other(e.to_string()))??;
        }
        let info = Installed { version: release.tag_name.clone() };
        let json = staging.join("gogtty.json");
        std::fs::write(&json, serde_json::to_vec(&info)?).at(&json)?;
        if !staging.join(tool.entry()).is_file() {
            return Err(Error::other(format!("The {} archive looks different", tool.label())));
        }

        let target = self.dir(tool);
        let old = self.root.join(format!("{}.old", tool.dir()));
        let _ = std::fs::remove_dir_all(&old);
        if target.exists() {
            std::fs::rename(&target, &old).at(&target)?;
        }
        std::fs::rename(&staging, &target).at(&target)?;
        let _ = std::fs::remove_dir_all(&old);
        Ok(release.tag_name)
    }

    async fn download(&self, asset: &Asset, to: &Path, progress: &ToolProgress) -> Result<()> {
        use tokio::io::AsyncWriteExt;
        let want = asset
            .digest
            .as_deref()
            .and_then(|d| d.strip_prefix("sha256:"))
            .ok_or_else(|| Error::other(format!("{} has no published checksum", asset.name)))?;
        let mut resp = http::send(self.http.get(&asset.browser_download_url), &asset.name).await?;
        let mut file = tokio::fs::File::create(to).await.at(to)?;
        let mut hash = Sha256::new();
        while let Some(chunk) = resp.chunk().await? {
            hash.update(&chunk);
            file.write_all(&chunk).await.at(to)?;
            progress.done.fetch_add(chunk.len() as u64, Relaxed);
        }
        file.flush().await.at(to)?;
        // Windows cannot rename open files.
        drop(file);
        if hex(hash.finalize()) != want {
            return Err(Error::Checksum(asset.name.clone()));
        }
        Ok(())
    }
}

fn unpack(name: &str, file: &Path, dir: &Path) -> Result<()> {
    let open = || std::fs::File::open(file).at(file);
    if name.ends_with(".tar.gz") {
        untar(flate2::read::GzDecoder::new(std::io::BufReader::new(open()?)), dir)?;
    } else if name.ends_with(".tar") {
        untar(open()?, dir)?;
    } else if name.ends_with(".zip") {
        let mut zip = zip::ZipArchive::new(open()?).map_err(|e| Error::other(e.to_string()))?;
        zip.extract(dir).map_err(|e| Error::other(e.to_string()))?;
        flatten(dir, "GalaxyCommunication.exe")?;
    } else {
        let target = dir.join(COMET);
        std::fs::rename(file, &target).at(&target)?;
        return gog_core::system::set_executable(&target, true).at(&target);
    }
    std::fs::remove_file(file).at(file)
}

/// Unpack an archive without its top-level directory.
fn untar(data: impl Read, dir: &Path) -> Result<()> {
    let mut archive = tar::Archive::new(data);
    archive.set_preserve_permissions(true);
    let mut links = Vec::new();
    for entry in archive.entries().at(dir)? {
        let mut entry = entry.at(dir)?;
        let path = entry.path().at(dir)?.into_owned();
        let rel: PathBuf = path.components().skip(1).collect();
        if rel.as_os_str().is_empty() {
            continue;
        }
        if entry.header().entry_type().is_hard_link() {
            // Hard link targets name the top-level directory as well.
            if let Some(target) = entry.link_name().at(dir)? {
                links.push((target.components().skip(1).collect::<PathBuf>(), rel));
            }
            continue;
        }
        let safe = rel.components().all(|c| matches!(c, std::path::Component::Normal(_)));
        if !safe {
            return Err(Error::UnsafePath(path.display().to_string()));
        }
        let target = dir.join(&rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).at(parent)?;
        }
        entry.unpack(&target).at(&target)?;
    }
    for (from, to) in links {
        let safe = |p: &Path| p.components().all(|c| matches!(c, std::path::Component::Normal(_)));
        if !safe(&from) || !safe(&to) {
            return Err(Error::UnsafePath(to.display().to_string()));
        }
        let to = dir.join(to);
        std::fs::hard_link(dir.join(from), &to).at(&to)?;
    }
    Ok(())
}

/// Move a file from any depth below `dir` to its top.
fn flatten(dir: &Path, name: &str) -> Result<()> {
    let mut open = vec![dir.to_path_buf()];
    while let Some(d) = open.pop() {
        for entry in std::fs::read_dir(&d).at(&d)?.flatten() {
            if entry.path().is_dir() {
                open.push(entry.path());
            } else if entry.file_name() == name && d != dir {
                let to = dir.join(name);
                std::fs::rename(entry.path(), &to).at(&to)?;
                return Ok(());
            }
        }
    }
    Ok(())
}
