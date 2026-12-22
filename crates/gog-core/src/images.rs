//! Disk cache for cover art.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::error::{Error, IoContext, Result};
use crate::{http, util};

const MAX_IMAGE: u64 = 12 * 1024 * 1024;

#[derive(Clone)]
pub struct ImageCache {
    http: reqwest::Client,
    dir: PathBuf,
}

impl ImageCache {
    pub fn new(http: reqwest::Client, dir: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&dir).at(&dir)?;
        Ok(Self { http, dir })
    }

    pub fn path_for(&self, url: &str) -> PathBuf {
        self.dir.join(util::md5_hex(url.as_bytes()))
    }

    pub async fn fetch(&self, url: &str) -> Result<Vec<u8>> {
        let path = self.path_for(url);
        if let Ok(data) = tokio::fs::read(&path).await {
            return Ok(data);
        }
        let mut resp = http::send(self.http.get(url), "cover art").await?;
        let mut data = Vec::new();
        while let Some(chunk) = resp.chunk().await? {
            data.extend_from_slice(&chunk);
            if data.len() as u64 > MAX_IMAGE {
                return Err(Error::other("Image is too large"));
            }
        }
        // Parallel requests for one URL may race, each uses its own file.
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = path.with_extension(format!("tmp{n}"));
        tokio::fs::write(&tmp, &data).await.at(&tmp)?;
        tokio::fs::rename(&tmp, &path).await.at(&path)?;
        Ok(data)
    }

    /// Delete images that have not been written for `age`.
    pub fn prune(&self, age: Duration) {
        prune_dir(&self.dir, age);
    }
}

fn prune_dir(dir: &Path, age: Duration) {
    let Some(limit) = SystemTime::now().checked_sub(age) else { return };
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let old = entry.metadata().and_then(|m| m.modified()).is_ok_and(|m| m < limit);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
