//! One description for all of GOG's distribution formats.
//!
//! The format-specific parsers are ports of gogdl (GPL-3), see docs/CREDITS.md.

pub mod linux;
pub mod v1;
pub mod v2;

use std::collections::HashSet;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::api::Api;
use crate::error::{Error, IoContext, Result};
use crate::models::Platform;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Chunk {
    pub md5: String,
    pub compressed_md5: String,
    pub size: u64,
    pub compressed_size: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Source {
    /// Content system v2: separately compressed chunks.
    Chunks(Vec<Chunk>),
    /// Content system v1: a slice of `main.bin`.
    MainBin {
        offset: u64,
        md5: String,
    },
    /// Member of the ZIP archive inside a Linux installer. `start..end` covers
    /// the local header and the data.
    Zip {
        start: u64,
        end: u64,
        crc32: u32,
    },
    Link(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Relative to the install directory, or to the support directory.
    pub path: PathBuf,
    pub product: String,
    pub size: u64,
    #[serde(default)]
    pub support: bool,
    #[serde(default)]
    pub executable: bool,
    pub source: Source,
}

impl Entry {
    pub fn download_size(&self) -> u64 {
        match &self.source {
            Source::Chunks(c) => c.iter().map(|c| c.compressed_size).sum(),
            Source::MainBin { .. } => self.size,
            Source::Zip { start, end, .. } => end - start,
            Source::Link(_) => 0,
        }
    }

    /// Whether both entries describe the same file content.
    pub fn same_content(&self, other: &Self) -> bool {
        if self.size != other.size || self.executable != other.executable {
            return false;
        }
        match (&self.source, &other.source) {
            (Source::Chunks(a), Source::Chunks(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.md5 == b.md5)
            }
            (Source::MainBin { md5: a, .. }, Source::MainBin { md5: b, .. }) => a == b,
            (Source::Zip { crc32: a, .. }, Source::Zip { crc32: b, .. }) => a == b,
            (Source::Link(a), Source::Link(b)) => a == b,
            _ => false,
        }
    }
}

/// Product id used for redistributables, which have their own CDN path.
pub const REDIST: &str = "redist";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Product {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub temp_executable: String,
}

/// Setup program of a v1 game, stored in the support directory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SupportCommand {
    pub product: String,
    pub executable: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub game_id: String,
    pub platform: Platform,
    pub generation: u8,
    pub build_id: String,
    pub version: String,
    pub language: String,
    pub install_dir: String,
    pub products: Vec<Product>,
    pub dependencies: Vec<String>,
    pub script_interpreter: bool,
    pub support_commands: Vec<SupportCommand>,
    /// Credentials of the game for achievements and cloud saves.
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    /// Path component of v1 downloads.
    #[serde(default)]
    pub v1_timestamp: Option<String>,
    pub entries: Vec<Entry>,
    pub dirs: Vec<PathBuf>,
}

impl Manifest {
    pub fn total_size(&self) -> u64 {
        self.entries.iter().map(|e| e.size).sum()
    }

    pub fn download_size(&self) -> u64 {
        self.entries.iter().map(Entry::download_size).sum()
    }

    pub fn load(path: &std::path::Path) -> Result<Self> {
        Ok(serde_json::from_slice(&std::fs::read(path).at(path)?)?)
    }

    pub fn save(&self, path: &std::path::Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).at(dir)?;
        }
        crate::paths::write_private(path, &serde_json::to_vec(self)?)
    }

    /// Later entries win, as DLC may replace files of the base game.
    pub(crate) fn dedup(&mut self) {
        let mut seen = HashSet::new();
        self.entries.reverse();
        self.entries.retain(|e| seen.insert((e.support, e.path.to_string_lossy().to_lowercase())));
        self.entries.reverse();
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Build {
    pub build_id: String,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub version_name: String,
    pub generation: u8,
    pub link: String,
}

/// Newest public Windows build.
pub async fn latest_build(api: &Api, game: &str) -> Result<Option<Build>> {
    #[derive(Deserialize)]
    struct Raw {
        #[serde(default)]
        items: Vec<Build>,
    }
    let url = format!("{}/products/{game}/os/windows/builds?generation=2", api.endpoints.content);
    let raw: Raw = match crate::http::json(api.http.get(url), "the build list").await {
        Err(Error::Http { status: 404, .. }) => return Ok(None),
        other => other?,
    };
    let public = raw.items.iter().position(|b| b.branch.is_none());
    Ok(raw.items.into_iter().nth(public.unwrap_or(0)))
}

/// Load everything needed to install `game`.
pub async fn fetch(
    api: &Api,
    game: &str,
    platform: Platform,
    language: &str,
    owned: &HashSet<String>,
) -> Result<Manifest> {
    if platform == Platform::Linux {
        return linux::fetch(api, game, language, owned).await;
    }
    let build = latest_build(api, game)
        .await?
        .ok_or_else(|| Error::other("GOG offers no Windows build of this game"))?;
    let mut manifest = match build.generation {
        1 => v1::fetch(api, game, &build, language, owned).await?,
        2 => v2::fetch(api, game, &build, language, owned).await?,
        n => return Err(Error::other(format!("Unknown content system generation {n}"))),
    };
    v2::add_game_dependencies(api, &mut manifest).await?;
    manifest.dedup();
    Ok(manifest)
}

/// Client id and secret of a game's current Windows build.
pub async fn game_credentials(api: &Api, game: &str) -> Result<Option<(String, String)>> {
    let Some(build) = latest_build(api, game).await? else { return Ok(None) };
    if build.generation != 2 {
        return Ok(None);
    }
    let meta: serde_json::Value =
        crate::http::zlib_json(api.http.get(&build.link), "the manifest").await?;
    Ok(meta["clientId"]
        .as_str()
        .zip(meta["clientSecret"].as_str())
        .map(|(a, b)| (a.to_owned(), b.to_owned())))
}

/// Languages the UI offers, as code and English name.
pub const LANGUAGES: &[(&str, &str)] = &[
    ("en-US", "English"),
    ("de-DE", "German"),
    ("fr-FR", "French"),
    ("es-ES", "Spanish"),
    ("it-IT", "Italian"),
    ("pl-PL", "Polish"),
    ("pt-BR", "Portuguese"),
    ("ru-RU", "Russian"),
    ("cs-CZ", "Czech"),
    ("hu-HU", "Hungarian"),
    ("tr-TR", "Turkish"),
    ("ja-JP", "Japanese"),
    ("ko-KR", "Korean"),
    ("zh-Hans", "Chinese"),
];

pub fn language_name(code: &str) -> &'static str {
    let short = code.split('-').next().unwrap_or(code);
    LANGUAGES
        .iter()
        .find(|(c, _)| *c == code || c.split('-').next() == Some(short))
        .map_or("English", |(_, name)| name)
}

fn language_matches(offered: &str, wanted: &str) -> bool {
    let short = |s: &str| s.split(['-', '_']).next().unwrap_or("").to_ascii_lowercase();
    offered.eq_ignore_ascii_case(wanted)
        || offered.eq_ignore_ascii_case(language_name(wanted))
        || (short(offered) == short(wanted) && offered.len() <= 5)
}

/// Pick the wanted language, English, or whatever exists.
pub fn choose_language<'a>(offered: impl Iterator<Item = &'a str> + Clone, wanted: &str) -> String {
    for candidate in [wanted, "en-US"] {
        if let Some(found) = offered
            .clone()
            .find(|o| o.eq_ignore_ascii_case(candidate))
            .or_else(|| offered.clone().find(|o| language_matches(o, candidate)))
        {
            return found.to_owned();
        }
    }
    offered.clone().next().unwrap_or("en-US").to_owned()
}

/// CDN layout: `ab/cd/abcd…`.
pub fn galaxy_path(hash: &str) -> Result<String> {
    if hash.len() < 5 || !hash.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(Error::Format(format!("bad hash {hash:?}")));
    }
    Ok(format!("{}/{}/{hash}", &hash[..2], &hash[2..4]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages() {
        let v2 = ["de-DE", "en-US", "pt-BR"];
        assert_eq!(choose_language(v2.into_iter(), "de-DE"), "de-DE");
        assert_eq!(choose_language(v2.into_iter(), "pl-PL"), "en-US");
        let v1 = ["French", "German"];
        assert_eq!(choose_language(v1.into_iter(), "de-DE"), "German");
        assert_eq!(choose_language(v1.into_iter(), "pl-PL"), "French");
        assert_eq!(choose_language(["en", "de"].into_iter(), "de-DE"), "de");
    }

    #[test]
    fn galaxy_paths() {
        assert_eq!(galaxy_path("0bc5827e").unwrap(), "0b/c5/0bc5827e");
        assert!(galaxy_path("../../etc").is_err());
        assert!(galaxy_path("ab").is_err());
    }
}
