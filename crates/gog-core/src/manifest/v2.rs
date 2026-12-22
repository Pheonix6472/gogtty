//! Content system generation 2. Port of gogdl's `v2.py` and `dependencies.py`.

use std::collections::HashSet;

use serde::Deserialize;

use super::{Build, Chunk, Entry, Manifest, Product, REDIST, Source, choose_language, galaxy_path};
use crate::api::Api;
use crate::error::Result;
use crate::http;
use crate::models::{Platform, id_string};
use crate::util::safe_relative;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Meta {
    #[serde(deserialize_with = "id_string")]
    base_product_id: String,
    install_directory: String,
    #[serde(default)]
    depots: Vec<Depot>,
    #[serde(default)]
    products: Vec<RawProduct>,
    dependencies: Option<Vec<String>>,
    #[serde(default)]
    script_interpreter: bool,
    client_id: Option<String>,
    client_secret: Option<String>,
}

#[derive(Deserialize)]
struct RawProduct {
    #[serde(rename = "productId", deserialize_with = "id_string")]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    temp_executable: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Depot {
    #[serde(deserialize_with = "id_string")]
    product_id: String,
    languages: Vec<String>,
    manifest: String,
    #[serde(default)]
    os_bitness: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct DepotManifest {
    depot: DepotItems,
}

#[derive(Deserialize)]
struct DepotItems {
    #[serde(default)]
    items: Vec<Item>,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum Item {
    DepotFile {
        path: String,
        #[serde(default)]
        chunks: Vec<RawChunk>,
        #[serde(default)]
        flags: Option<Vec<String>>,
    },
    DepotDirectory {
        path: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawChunk {
    md5: String,
    compressed_md5: String,
    size: u64,
    compressed_size: u64,
}

/// Split a depot listing into files and directories.
fn read_items(
    items: Vec<Item>,
    product: &str,
    entries: &mut Vec<Entry>,
    dirs: &mut Vec<std::path::PathBuf>,
) -> Result<()> {
    for item in items {
        match item {
            Item::DepotFile { path, chunks, flags } => {
                let support = flags.is_some_and(|f| f.iter().any(|f| f == "support"));
                let mut rel = safe_relative(&path)?;
                if support {
                    rel = std::path::Path::new(product).join(rel);
                }
                entries.push(Entry {
                    path: rel,
                    product: product.to_owned(),
                    size: chunks.iter().map(|c| c.size).sum(),
                    support,
                    executable: false,
                    source: Source::Chunks(
                        chunks
                            .into_iter()
                            .map(|c| Chunk {
                                md5: c.md5,
                                compressed_md5: c.compressed_md5,
                                size: c.size,
                                compressed_size: c.compressed_size,
                            })
                            .collect(),
                    ),
                });
            }
            Item::DepotDirectory { path } => dirs.push(safe_relative(&path)?),
            // Links only occur in macOS builds.
            Item::Other => {}
        }
    }
    Ok(())
}

pub async fn fetch(
    api: &Api,
    game: &str,
    build: &Build,
    language: &str,
    owned: &HashSet<String>,
) -> Result<Manifest> {
    let meta: Meta = http::zlib_json(api.http.get(&build.link), "the manifest").await?;
    let wanted = |id: &str| id == meta.base_product_id || id == game || owned.contains(id);
    let depots: Vec<&Depot> = meta
        .depots
        .iter()
        .filter(|d| wanted(&d.product_id))
        .filter(|d| {
            d.os_bitness.as_ref().is_none_or(|b| b.is_empty() || b.iter().any(|b| b == "64"))
        })
        .collect();
    let offered =
        depots.iter().flat_map(|d| &d.languages).map(String::as_str).filter(|l| *l != "*");
    let language = choose_language(offered, language);

    let (mut entries, mut dirs) = (Vec::new(), Vec::new());
    for depot in depots.iter().filter(|d| d.languages.iter().any(|l| l == "*" || *l == language)) {
        let url = format!(
            "{}/content-system/v2/meta/{}",
            api.endpoints.cdn,
            galaxy_path(&depot.manifest)?
        );
        let raw: DepotManifest = http::zlib_json(api.http.get(url), "a file list").await?;
        read_items(raw.depot.items, &depot.product_id, &mut entries, &mut dirs)?;
    }

    Ok(Manifest {
        game_id: game.to_owned(),
        platform: Platform::Windows,
        generation: 2,
        build_id: build.build_id.clone(),
        version: build.version_name.clone(),
        language,
        install_dir: meta.install_directory.clone(),
        products: meta
            .products
            .iter()
            .filter(|p| wanted(&p.id))
            .map(|p| Product {
                id: p.id.clone(),
                name: p.name.clone(),
                temp_executable: p.temp_executable.clone().unwrap_or_default(),
            })
            .collect(),
        dependencies: meta.dependencies.clone().unwrap_or_default(),
        script_interpreter: meta.script_interpreter,
        support_commands: Vec::new(),
        client_id: meta.client_id.clone(),
        client_secret: meta.client_secret.clone(),
        v1_timestamp: None,
        entries,
        dirs,
    })
}

// ---- redistributables --------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Redist {
    #[serde(rename = "dependencyId")]
    pub id: String,
    #[serde(default)]
    pub readable_name: String,
    pub manifest: String,
    pub executable: RedistExe,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RedistExe {
    pub path: String,
    #[serde(default)]
    pub arguments: String,
}

impl Redist {
    /// Shared installers live in `__redist`. The rest, such as DOSBox, belongs
    /// into the game directory.
    pub fn is_shared(&self) -> bool {
        self.executable.path.starts_with("__redist")
    }
}

pub async fn redist_list(api: &Api) -> Result<Vec<Redist>> {
    #[derive(Deserialize)]
    struct Repo {
        repository_manifest: String,
    }
    #[derive(Deserialize)]
    struct List {
        depots: Vec<Redist>,
    }
    let url = format!("{}/dependencies/repository?generation=2", api.endpoints.content);
    let repo: Repo = http::json(api.http.get(url), "the dependency list").await?;
    let list: List =
        http::zlib_json(api.http.get(repo.repository_manifest), "the dependency list").await?;
    Ok(list.depots)
}

pub async fn redist_entries(api: &Api, redist: &Redist) -> Result<Vec<Entry>> {
    let url = format!(
        "{}/content-system/v2/dependencies/meta/{}",
        api.endpoints.cdn,
        galaxy_path(&redist.manifest)?
    );
    let raw: DepotManifest = http::zlib_json(api.http.get(url), "a file list").await?;
    let mut entries = Vec::new();
    read_items(raw.depot.items, REDIST, &mut entries, &mut Vec::new())?;
    Ok(entries)
}

pub(super) async fn add_game_dependencies(api: &Api, manifest: &mut Manifest) -> Result<()> {
    if manifest.dependencies.is_empty() {
        return Ok(());
    }
    let list = redist_list(api).await?;
    let mut extra = Vec::new();
    for dep in list.iter().filter(|d| !d.is_shared() && manifest.dependencies.contains(&d.id)) {
        extra.extend(redist_entries(api, dep).await?);
    }
    // Files of the game take precedence over files of its dependencies.
    extra.append(&mut manifest.entries);
    manifest.entries = extra;
    Ok(())
}
