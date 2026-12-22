//! Content system generation 1. Port of gogdl's `v1.py`.

use std::collections::HashSet;

use serde::Deserialize;
use serde_json::Value;

use super::{Build, Entry, Manifest, Product, Source, SupportCommand, choose_language};
use crate::api::Api;
use crate::error::{Error, Result};
use crate::http;
use crate::models::{Platform, id_string};
use crate::util::safe_relative;

#[derive(Deserialize)]
struct Meta {
    product: RawProduct,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawProduct {
    timestamp: Value,
    install_directory: String,
    #[serde(rename = "rootGameID", deserialize_with = "id_string")]
    root: String,
    #[serde(default, rename = "gameIDs")]
    games: Vec<GameId>,
    #[serde(default)]
    depots: Vec<Depot>,
    #[serde(default, rename = "support_commands")]
    support: Vec<Support>,
}

#[derive(Deserialize)]
struct GameId {
    #[serde(rename = "gameID", deserialize_with = "id_string")]
    id: String,
    #[serde(default)]
    name: Value,
}

#[derive(Deserialize)]
struct Support {
    #[serde(rename = "gameID", deserialize_with = "id_string")]
    id: String,
    #[serde(default)]
    languages: Vec<String>,
    executable: String,
}

/// Either game files or a reference to a redistributable.
#[derive(Deserialize)]
struct Depot {
    redist: Option<String>,
    #[serde(default)]
    languages: Vec<String>,
    #[serde(default, rename = "gameIDs")]
    games: Vec<Value>,
    #[serde(default)]
    manifest: String,
}

#[derive(Deserialize)]
struct DepotManifest {
    depot: Files,
}

#[derive(Deserialize)]
struct Files {
    files: Vec<Record>,
}

#[derive(Deserialize)]
struct Record {
    path: String,
    directory: Option<Value>,
    #[serde(default)]
    offset: u64,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    hash: String,
    #[serde(default)]
    support: bool,
}

fn plain(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), str::to_owned)
}

pub async fn fetch(
    api: &Api,
    game: &str,
    build: &Build,
    language: &str,
    owned: &HashSet<String>,
) -> Result<Manifest> {
    let meta: Meta = http::zlib_json(api.http.get(&build.link), "the manifest").await?;
    let product = meta.product;
    let timestamp = plain(&product.timestamp);
    if !timestamp.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(Error::Format("bad build timestamp".into()));
    }
    let wanted = |id: &str| id == product.root || id == game || owned.contains(id);
    let depots: Vec<(&Depot, String)> = product
        .depots
        .iter()
        .filter(|d| d.redist.is_none())
        .filter_map(|d| {
            let ids: Vec<String> = d.games.iter().map(plain).collect();
            ids.iter().any(|id| wanted(id)).then(|| (d, ids[0].clone()))
        })
        .collect();
    let offered = depots
        .iter()
        .flat_map(|(d, _)| &d.languages)
        .map(String::as_str)
        .filter(|l| *l != "Neutral");
    let language = choose_language(offered, language);
    let matches = |langs: &[String]| {
        langs.is_empty() || langs.iter().any(|l| l == "Neutral" || *l == language)
    };

    let (mut entries, mut dirs) = (Vec::new(), Vec::new());
    for (depot, id) in depots.iter().filter(|(d, _)| matches(&d.languages)) {
        let file = safe_relative(&depot.manifest)?;
        let url = format!(
            "{}/content-system/v1/manifests/{id}/windows/{timestamp}/{}",
            api.endpoints.cdn,
            file.display()
        );
        let raw: DepotManifest = http::zlib_json(api.http.get(url), "a file list").await?;
        for rec in raw.depot.files {
            let mut path = safe_relative(&rec.path)?;
            if rec.directory.is_some() {
                dirs.push(path);
                continue;
            }
            if rec.support {
                path = std::path::Path::new(id).join(path);
            }
            entries.push(Entry {
                path,
                product: id.clone(),
                size: rec.size,
                support: rec.support,
                executable: false,
                source: Source::MainBin { offset: rec.offset, md5: rec.hash },
            });
        }
    }

    Ok(Manifest {
        game_id: game.to_owned(),
        platform: Platform::Windows,
        generation: 1,
        build_id: build.build_id.clone(),
        version: build.version_name.clone(),
        install_dir: product.install_directory.clone(),
        products: product
            .games
            .iter()
            .filter(|g| wanted(&g.id))
            .map(|g| Product {
                id: g.id.clone(),
                name: g.name["en"].as_str().or(g.name.as_str()).unwrap_or("").to_owned(),
                temp_executable: String::new(),
            })
            .collect(),
        dependencies: product.depots.iter().filter_map(|d| d.redist.clone()).collect(),
        script_interpreter: false,
        support_commands: product
            .support
            .iter()
            .filter(|s| wanted(&s.id) && matches(&s.languages))
            .map(|s| SupportCommand { product: s.id.clone(), executable: s.executable.clone() })
            .collect(),
        client_id: None,
        client_secret: None,
        v1_timestamp: Some(timestamp.clone()),
        language,
        entries,
        dirs,
    })
}
