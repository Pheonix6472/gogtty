//! Cloud saves.
//!
//! The protocol follows gogdl's `saves.py` (GPL-3). The decision what to copy
//! is different: gogtty remembers the hashes of the last sync, so it can tell
//! which side changed and never has to guess from timestamps.

use std::collections::{BTreeSet, HashMap};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use reqwest::header::{CONTENT_ENCODING, ETAG};
use serde::{Deserialize, Serialize};

use crate::api::Api;
use crate::auth::Token;
use crate::db::{Db, SyncedFile};
use crate::error::{Error, IoContext, Result};
use crate::http;
use crate::util::{self, md5_hex, safe_relative};

/// Hash GOG stores for deleted files.
const DELETED: &str = "aadd86936a80ee8a369579c3926f1b3c";
/// Marks requests as a sync client, as gogdl and Galaxy do.
const AGENT: &str = "GOGGalaxyCommunicationService/2.0.13.27 (Windows_32bit) \
                     dont_sync_marker/true installation_source/gog";
const MAX_FILE: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Location {
    pub name: String,
    /// Contains variables such as `<?DOCUMENTS?>`.
    pub location: String,
}

/// Save locations of a game, or `None` if it does not support cloud saves.
pub async fn locations(api: &Api, client_id: &str) -> Result<Option<Vec<Location>>> {
    let url = format!(
        "{}/components/galaxy_client/clients/{client_id}?component_version=2.0.45",
        api.endpoints.remote_config
    );
    let raw: serde_json::Value = match http::json(api.http.get(url), "save settings").await {
        Err(Error::Http { status: 404, .. }) => return Ok(None),
        other => other?,
    };
    let cloud = &raw["content"]["Windows"]["cloudStorage"];
    if cloud["enabled"].as_bool() != Some(true) {
        return Ok(None);
    }
    let mut list: Vec<Location> =
        serde_json::from_value(cloud["locations"].clone()).unwrap_or_default();
    if list.is_empty() {
        list.push(Location {
            name: "__default".into(),
            location: format!(
                "<?APPLICATION_DATA_LOCAL?>/GOG.com/Galaxy/Applications/{client_id}/Storage/Shared/Files"
            ),
        });
    }
    Ok(Some(list))
}

/// The user's folder behind a variable, inside a Proton prefix.
#[cfg(unix)]
fn user_folder(variable: &str, prefix: &Path) -> Option<PathBuf> {
    let folder = match variable {
        "SAVED_GAMES" => "Saved Games",
        "DOCUMENTS" => "Documents",
        "APPLICATION_DATA_LOCAL" => "AppData/Local",
        "APPLICATION_DATA_LOCAL_LOW" => "AppData/LocalLow",
        "APPLICATION_DATA_ROAMING" => "AppData/Roaming",
        _ => return None,
    };
    Some(prefix.join("drive_c/users/steamuser").join(folder))
}

/// The user's folder behind a variable. There is no prefix on Windows.
#[cfg(windows)]
fn user_folder(variable: &str, _prefix: &Path) -> Option<PathBuf> {
    crate::system::save_folder(variable)
}

/// Resolve a location as the game sees it.
pub fn resolve(location: &str, install: &Path, prefix: &Path) -> Result<PathBuf> {
    let unified = location.replace('\\', "/");
    let (base, rest) = match unified.strip_prefix("<?").and_then(|r| r.split_once("?>")) {
        Some((var, rest)) => {
            let base = match var {
                "INSTALL" => install.to_path_buf(),
                other => user_folder(other, prefix)
                    .ok_or_else(|| Error::other(format!("Unknown save location {other}")))?,
            };
            (base, rest)
        }
        None => return Err(Error::other(format!("Unknown save location {location}"))),
    };
    if rest.trim_matches('/').is_empty() {
        return Ok(base);
    }
    Ok(util::resolve_case(&base, &safe_relative(rest)?))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Before a launch: bring newer cloud saves in, also send local changes.
    Both,
    /// The user settled a conflict.
    KeepLocal,
    KeepCloud,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub uploaded: usize,
    pub downloaded: usize,
    pub deleted: usize,
    /// Files changed on both sides. Nothing was touched if there are any.
    pub conflicts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    Upload(String),
    Download(String),
    DeleteLocal(String),
    DeleteCloud(String),
}

/// Three-way comparison of local files, cloud files and the last sync.
///
/// `same` tells whether local and cloud content of a path are identical.
fn plan(
    local: &HashMap<String, String>,
    cloud: &HashMap<String, String>,
    synced: &HashMap<String, SyncedFile>,
    same: impl Fn(&str) -> bool,
    direction: Direction,
) -> (Vec<Step>, Vec<String>) {
    let mut steps = Vec::new();
    let mut conflicts = Vec::new();
    let paths: BTreeSet<&String> = local.keys().chain(cloud.keys()).collect();
    for path in paths {
        let (l, c, s) = (local.get(path), cloud.get(path), synced.get(path));
        let local_changed = l != s.map(|s| &s.local_md5);
        let cloud_changed = c != s.map(|s| &s.cloud_hash);
        if l.is_some() && c.is_some() && same(path) {
            continue;
        }
        let up = |p: &String| match l {
            Some(_) => Step::Upload(p.clone()),
            None => Step::DeleteCloud(p.clone()),
        };
        let down = |p: &String| match c {
            Some(_) => Step::Download(p.clone()),
            None => Step::DeleteLocal(p.clone()),
        };
        match (local_changed, cloud_changed, direction) {
            (false, false, _) => {}
            (true, false, Direction::Both | Direction::KeepLocal) => steps.push(up(path)),
            (false, true, Direction::Both | Direction::KeepCloud) => steps.push(down(path)),
            (_, _, Direction::KeepLocal) => steps.push(up(path)),
            (_, _, Direction::KeepCloud) => steps.push(down(path)),
            // New on one side only, never synced: nothing can be lost.
            (true, true, Direction::Both) if s.is_none() && c.is_none() => steps.push(up(path)),
            (true, true, Direction::Both) if s.is_none() && l.is_none() => steps.push(down(path)),
            (true, true, Direction::Both) => conflicts.push(path.clone()),
        }
    }
    (steps, conflicts)
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        other => other.at(dir)?,
    };
    for entry in entries {
        let entry = entry.at(dir)?;
        let kind = entry.file_type().at(dir)?;
        if kind.is_dir() {
            walk(root, &entry.path(), out)?;
        } else if kind.is_file()
            && let Some(rel) = entry.path().strip_prefix(root).ok().and_then(Path::to_str)
        {
            // The cloud separates folders with slashes on every system.
            out.push(rel.replace(std::path::MAIN_SEPARATOR, "/"));
        }
    }
    Ok(())
}

/// Windows does not tell `Save` and `save` apart, so a file goes by the name the
/// other side knows. Otherwise it would count as two files that overwrite each
/// other.
fn use_known_spelling<'a>(names: &mut [String], known: impl Iterator<Item = &'a String>) {
    let mut spelling = HashMap::new();
    for name in known {
        spelling.entry(name.to_lowercase()).or_insert(name);
    }
    for name in names {
        if let Some(known) = spelling.get(&name.to_lowercase()) {
            name.clone_from(known);
        }
    }
}

pub struct Sync<'a> {
    pub api: &'a Api,
    pub db: &'a Db,
    pub game: &'a str,
    pub client_id: &'a str,
    pub client_secret: &'a str,
    /// Overwritten and deleted local files are copied here first.
    pub backup: PathBuf,
}

struct CloudFile {
    hash: String,
}

impl Sync<'_> {
    /// Synchronise one location with the directory `root`.
    pub async fn run(
        &self,
        location: &Location,
        root: &Path,
        direction: Direction,
    ) -> Result<Report> {
        let token = self.api.auth.game_token(self.client_id, self.client_secret).await?;
        let cloud = self.list(&token, &location.name).await?;
        let synced = self.db.synced_files(self.game, &location.name)?;

        let mut names = Vec::new();
        walk(root, root, &mut names)?;
        if cfg!(windows) {
            use_known_spelling(&mut names, cloud.keys().chain(synced.keys()));
        }
        let mut local = HashMap::new();
        for name in names {
            let path = root.join(&name);
            if path.metadata().at(&path)?.len() > MAX_FILE {
                return Err(Error::other(format!("Save file {name} is too large to sync")));
            }
            local.insert(name, md5_hex(&std::fs::read(&path).at(&path)?));
        }
        let hashes: HashMap<String, String> =
            cloud.iter().map(|(k, v)| (k.clone(), v.hash.clone())).collect();

        // Without a common history, equal content must not count as a conflict.
        let mut equal = BTreeSet::new();
        for (name, md5) in &local {
            let known = synced.get(name);
            let unknown = known.is_none_or(|s| s.local_md5 != *md5)
                && hashes.get(name) != known.map(|s| &s.cloud_hash);
            if unknown && hashes.contains_key(name) {
                let content = self.download(&token, &location.name, name).await?;
                if md5_hex(&content) == *md5 {
                    equal.insert(name.clone());
                }
            }
        }

        let (steps, conflicts) = plan(&local, &hashes, &synced, |p| equal.contains(p), direction);
        let mut report = Report { conflicts, ..Report::default() };
        if !report.conflicts.is_empty() {
            return Ok(report);
        }

        let mut state: HashMap<String, SyncedFile> = local
            .iter()
            .filter_map(|(name, md5)| {
                let cloud_hash = hashes.get(name)?.clone();
                Some((name.clone(), SyncedFile { local_md5: md5.clone(), cloud_hash }))
            })
            .collect();
        for step in steps {
            match step {
                Step::Upload(name) => {
                    let path = root.join(&name);
                    let hash = self.upload(&token, &location.name, &name, &path).await?;
                    let local_md5 = local[&name].clone();
                    state.insert(name, SyncedFile { local_md5, cloud_hash: hash });
                    report.uploaded += 1;
                }
                Step::Download(name) => {
                    let data = self.download(&token, &location.name, &name).await?;
                    let rel = safe_relative(&name)?;
                    let path = root.join(&rel);
                    self.back_up(root, &rel)?;
                    if let Some(dir) = path.parent() {
                        std::fs::create_dir_all(dir).at(dir)?;
                    }
                    let tmp = path.with_extension("gogpart");
                    std::fs::write(&tmp, &data).at(&tmp)?;
                    std::fs::rename(&tmp, &path).at(&path)?;
                    let cloud_hash = hashes[&name].clone();
                    state.insert(name, SyncedFile { local_md5: md5_hex(&data), cloud_hash });
                    report.downloaded += 1;
                }
                Step::DeleteLocal(name) => {
                    let rel = safe_relative(&name)?;
                    self.back_up(root, &rel)?;
                    let path = root.join(&rel);
                    std::fs::remove_file(&path).at(&path)?;
                    state.remove(&name);
                    report.deleted += 1;
                }
                Step::DeleteCloud(name) => {
                    let url = self.url(&token, &location.name, &name);
                    let req = self.request(reqwest::Method::DELETE, &url, &token);
                    match http::send(req, "cloud saves").await {
                        Ok(_) | Err(Error::Http { status: 404, .. }) => {}
                        Err(e) => return Err(e),
                    }
                    state.remove(&name);
                    report.deleted += 1;
                }
            }
        }
        self.db.replace_synced_files(self.game, &location.name, &state)?;
        Ok(report)
    }

    fn back_up(&self, root: &Path, rel: &Path) -> Result<()> {
        let from = root.join(rel);
        if !from.exists() {
            return Ok(());
        }
        let to = self.backup.join(rel);
        if let Some(dir) = to.parent() {
            std::fs::create_dir_all(dir).at(dir)?;
        }
        std::fs::copy(&from, &to).at(&to)?;
        Ok(())
    }

    fn request(
        &self,
        method: reqwest::Method,
        url: &str,
        token: &Token,
    ) -> reqwest::RequestBuilder {
        self.api
            .request(method, url)
            .bearer_auth(&token.access_token)
            .header("User-Agent", AGENT)
            .header("X-Object-Meta-User-Agent", AGENT)
    }

    fn url(&self, token: &Token, location: &str, name: &str) -> String {
        let mut path = String::new();
        for b in format!("{location}/{name}").bytes() {
            if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
                path.push(b as char);
            } else {
                path.push_str(&format!("%{b:02X}"));
            }
        }
        format!("{}/v1/{}/{}/{path}", self.api.endpoints.cloud, token.user_id, self.client_id)
    }

    async fn list(&self, token: &Token, location: &str) -> Result<HashMap<String, CloudFile>> {
        #[derive(Deserialize)]
        struct Raw {
            name: String,
            hash: String,
        }
        let url = format!("{}/v1/{}/{}", self.api.endpoints.cloud, token.user_id, self.client_id);
        let req =
            self.request(reqwest::Method::GET, &url, token).header("Accept", "application/json");
        let raw: Vec<Raw> = match http::json(req, "cloud saves").await {
            Err(Error::Http { status: 404, .. }) => Vec::new(),
            other => other?,
        };
        let prefix = format!("{location}/");
        Ok(raw
            .into_iter()
            .filter(|f| f.hash != DELETED)
            .filter_map(|f| {
                Some((f.name.strip_prefix(&prefix)?.to_owned(), CloudFile { hash: f.hash }))
            })
            .collect())
    }

    async fn download(&self, token: &Token, location: &str, name: &str) -> Result<Vec<u8>> {
        let url = self.url(token, location, name);
        let resp =
            http::send(self.request(reqwest::Method::GET, &url, token), "a cloud save").await?;
        // Depending on the headers, the HTTP client has already unpacked it.
        let data = resp.bytes().await?;
        if data.starts_with(&[0x1f, 0x8b]) {
            let mut plain = Vec::new();
            flate2::read::GzDecoder::new(&data[..])
                .take(MAX_FILE)
                .read_to_end(&mut plain)
                .map_err(|_| Error::Checksum(name.to_owned()))?;
            return Ok(plain);
        }
        Ok(data.into())
    }

    async fn upload(
        &self,
        token: &Token,
        location: &str,
        name: &str,
        path: &Path,
    ) -> Result<String> {
        let data = std::fs::read(path).at(path)?;
        let modified: chrono::DateTime<chrono::Utc> =
            path.metadata().and_then(|m| m.modified()).at(path)?.into();
        let mut gz =
            flate2::GzBuilder::new().mtime(0).write(Vec::new(), flate2::Compression::new(6));
        gz.write_all(&data).at(path)?;
        let packed = gz.finish().at(path)?;
        let hash = md5_hex(&packed);
        let req = self
            .request(reqwest::Method::PUT, &self.url(token, location, name), token)
            .header(
                "X-Object-Meta-LocalLastModified",
                modified.to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
            )
            .header(ETAG, &hash)
            .header(CONTENT_ENCODING, "gzip")
            .body(packed);
        http::send(req, "a cloud save").await?;
        Ok(hash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(items: &[(&str, &str)]) -> HashMap<String, String> {
        items.iter().map(|(a, b)| ((*a).into(), (*b).into())).collect()
    }
    fn synced(items: &[(&str, &str, &str)]) -> HashMap<String, SyncedFile> {
        items
            .iter()
            .map(|(p, l, c)| {
                ((*p).into(), SyncedFile { local_md5: (*l).into(), cloud_hash: (*c).into() })
            })
            .collect()
    }

    #[test]
    fn one_sided_changes_flow_to_the_other_side() {
        let local = map(&[("a", "l2"), ("b", "l1"), ("new", "n")]);
        let cloud = map(&[("a", "c1"), ("b", "c2"), ("other", "o")]);
        let last = synced(&[("a", "l1", "c1"), ("b", "l1", "c1")]);
        let (steps, conflicts) = plan(&local, &cloud, &last, |_| false, Direction::Both);
        assert!(conflicts.is_empty());
        assert_eq!(
            steps,
            [
                Step::Upload("a".into()),
                Step::Download("b".into()),
                Step::Upload("new".into()),
                Step::Download("other".into()),
            ]
        );
    }

    #[test]
    fn deletions_follow_the_last_sync() {
        let last = synced(&[("a", "l", "c"), ("b", "l", "c")]);
        let (steps, _) =
            plan(&map(&[("a", "l")]), &map(&[("b", "c")]), &last, |_| false, Direction::Both);
        assert_eq!(steps, [Step::DeleteLocal("a".into()), Step::DeleteCloud("b".into())]);
    }

    #[test]
    fn double_changes_are_conflicts_until_settled() {
        let (local, cloud) = (map(&[("a", "l2")]), map(&[("a", "c2")]));
        for last in [synced(&[("a", "l1", "c1")]), synced(&[])] {
            let run = |d| plan(&local, &cloud, &last, |_| false, d);
            assert_eq!(run(Direction::Both), (vec![], vec!["a".to_owned()]));
            assert_eq!(run(Direction::KeepLocal).0, [Step::Upload("a".into())]);
            assert_eq!(run(Direction::KeepCloud).0, [Step::Download("a".into())]);
        }
        let (steps, conflicts) = plan(&local, &cloud, &synced(&[]), |_| true, Direction::Both);
        assert!(steps.is_empty() && conflicts.is_empty());
    }

    #[test]
    fn deleted_here_but_changed_there_is_a_conflict() {
        let last = synced(&[("a", "l1", "c1")]);
        let (steps, conflicts) =
            plan(&map(&[]), &map(&[("a", "c2")]), &last, |_| false, Direction::Both);
        assert!(steps.is_empty());
        assert_eq!(conflicts, ["a"]);
    }

    #[test]
    fn spelling_follows_the_cloud() {
        let mut names = ["saves/A.sav".to_owned(), "new.sav".to_owned()];
        use_known_spelling(&mut names, ["Saves/a.sav".to_owned(), "x".to_owned()].iter());
        assert_eq!(names, ["Saves/a.sav", "new.sav"]);
    }

    #[test]
    fn locations_resolve_into_the_prefix() {
        let (i, p) = (Path::new("/g"), Path::new("/p"));
        assert_eq!(resolve("<?INSTALL?>/saves", i, p).unwrap(), Path::new("/g/saves"));
        let documents = resolve("<?DOCUMENTS?>\\My Games\\X", i, p).unwrap();
        #[cfg(unix)]
        assert_eq!(documents, Path::new("/p/drive_c/users/steamuser/Documents/My Games/X"));
        #[cfg(windows)]
        assert!(documents.is_absolute() && documents.ends_with("My Games/X"));
        assert!(resolve("<?INSTALL?>/../../etc", i, p).is_err());
        assert!(resolve("<?NOPE?>/x", i, p).is_err());
        assert!(resolve("/etc", i, p).is_err());
    }
}
