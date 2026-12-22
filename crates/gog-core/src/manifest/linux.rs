//! Native Linux games.
//!
//! GOG ships them as a shell script with a ZIP archive attached. The archive's
//! directory is read with range requests, so only the game files are
//! downloaded. The idea and field handling come from gogdl's `linux.py`.

use std::collections::HashSet;
use std::path::PathBuf;

use serde::Deserialize;

use super::{Entry, Manifest, Product, Source, choose_language};
use crate::api::Api;
use crate::error::{Error, Result};
use crate::http;
use crate::links;
use crate::models::{Platform, id_string};
use crate::util::{clean, safe_relative};

const PREFIX: &str = "data/noarch/";

#[derive(Deserialize)]
struct RawProduct {
    #[serde(deserialize_with = "id_string")]
    id: String,
    title: String,
    #[serde(default)]
    slug: String,
    downloads: Option<Downloads>,
    #[serde(default)]
    expanded_dlcs: Vec<RawProduct>,
}

#[derive(Deserialize)]
struct Downloads {
    #[serde(default)]
    installers: Vec<Installer>,
}

#[derive(Deserialize, Clone)]
struct Installer {
    os: String,
    language: String,
    version: Option<String>,
    files: Vec<InstallerFile>,
}

#[derive(Deserialize, Clone)]
struct InstallerFile {
    downlink: String,
}

async fn product(api: &Api, id: &str) -> Result<RawProduct> {
    let url = format!("{}/products/{id}?expand=downloads,expanded_dlcs", api.endpoints.api);
    http::json(api.http.get(url), "product data").await
}

fn pick(product: &RawProduct, language: &str) -> Option<Installer> {
    let linux: Vec<&Installer> =
        product.downloads.as_ref()?.installers.iter().filter(|i| i.os == "linux").collect();
    let language = choose_language(linux.iter().map(|i| i.language.as_str()), language);
    linux.into_iter().find(|i| i.language == language && !i.files.is_empty()).cloned()
}

/// Version of the current Linux installer.
pub async fn latest_version(api: &Api, game: &str, language: &str) -> Result<Option<String>> {
    Ok(pick(&product(api, game).await?, language).map(|i| i.version.unwrap_or_default()))
}

/// Address of the API call that yields the signed installer URL.
pub async fn downlink(api: &Api, game: &str, product_id: &str, language: &str) -> Result<String> {
    let root = product(api, game).await?;
    let found = if product_id == game {
        pick(&root, language)
    } else {
        root.expanded_dlcs.iter().find(|d| d.id == product_id).and_then(|d| pick(d, language))
    };
    found
        .map(|i| i.files[0].downlink.clone())
        .ok_or_else(|| Error::other("GOG offers no Linux installer for this game"))
}

pub async fn fetch(
    api: &Api,
    game: &str,
    language: &str,
    owned: &HashSet<String>,
) -> Result<Manifest> {
    let root = product(api, game).await?;
    let installer = pick(&root, language)
        .ok_or_else(|| Error::other("GOG offers no Linux installer for this game"))?;

    let mut sources = vec![(root.id.clone(), root.title.clone(), installer.clone())];
    for dlc in root.expanded_dlcs.iter().filter(|d| owned.contains(&d.id)) {
        if let Some(i) = pick(dlc, language) {
            sources.push((dlc.id.clone(), dlc.title.clone(), i));
        }
    }

    let mut entries = Vec::new();
    let mut products = Vec::new();
    for (id, title, installer) in sources {
        let url = links::resolve_downlink(api, &installer.files[0].downlink).await?;
        entries.extend(read_archive(api, &url, &id).await?);
        products.push(Product { id, name: clean(&title), temp_executable: String::new() });
    }

    let mut manifest = Manifest {
        game_id: game.to_owned(),
        platform: Platform::Linux,
        generation: 0,
        build_id: installer.version.clone().unwrap_or_default(),
        version: installer.version.unwrap_or_default(),
        language: installer.language,
        install_dir: if root.slug.is_empty() { game.to_owned() } else { root.slug },
        products,
        dependencies: Vec::new(),
        script_interpreter: false,
        support_commands: Vec::new(),
        client_id: None,
        client_secret: None,
        v1_timestamp: None,
        entries,
        dirs: Vec::new(),
    };
    manifest.dedup();
    Ok(manifest)
}

// ---- ZIP over HTTP -----------------------------------------------------

fn u16_at(d: &[u8], at: usize) -> Option<u64> {
    Some(u64::from(u16::from_le_bytes(d.get(at..at + 2)?.try_into().ok()?)))
}
fn u32_at(d: &[u8], at: usize) -> Option<u64> {
    Some(u64::from(u32::from_le_bytes(d.get(at..at + 4)?.try_into().ok()?)))
}
fn u64_at(d: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(d.get(at..at + 8)?.try_into().ok()?))
}

fn rfind(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).rposition(|w| w == needle)
}

/// Where the central directory is, in file coordinates.
#[derive(Debug, PartialEq)]
struct Directory {
    /// Offset of the ZIP inside the installer.
    base: u64,
    start: u64,
    size: u64,
}

fn locate_directory(tail: &[u8], tail_start: u64) -> Option<Directory> {
    let eocd = rfind(tail, b"PK\x05\x06")?;
    let (size, offset) = (u32_at(tail, eocd + 12)?, u32_at(tail, eocd + 16)?);
    if offset != 0xFFFF_FFFF && size != 0xFFFF_FFFF {
        let start = (tail_start + eocd as u64).checked_sub(size)?;
        return Some(Directory { base: start.checked_sub(offset)?, start, size });
    }
    // ZIP64: the real record directly precedes the locator.
    let rec = rfind(&tail[..eocd], b"PK\x06\x06")?;
    let (size, offset) = (u64_at(tail, rec + 40)?, u64_at(tail, rec + 48)?);
    let start = (tail_start + rec as u64).checked_sub(size)?;
    Some(Directory { base: start.checked_sub(offset)?, start, size })
}

struct Member {
    name: String,
    crc32: u32,
    size: u64,
    offset: u64,
    mode: u32,
}

fn parse_directory(mut d: &[u8]) -> Option<Vec<Member>> {
    let mut members = Vec::new();
    while d.starts_with(b"PK\x01\x02") {
        let (name_len, extra_len, comment_len) =
            (u16_at(d, 28)? as usize, u16_at(d, 30)? as usize, u16_at(d, 32)? as usize);
        let mut size = u32_at(d, 24)?;
        let compressed = u32_at(d, 20)?;
        let mut offset = u32_at(d, 42)?;
        let name = String::from_utf8_lossy(d.get(46..46 + name_len)?).into_owned();
        let mut extra = d.get(46 + name_len..46 + name_len + extra_len)?;
        while extra.len() >= 4 {
            let (id, len) = (u16_at(extra, 0)?, u16_at(extra, 2)? as usize);
            let field = extra.get(4..4 + len)?;
            if id == 1 {
                // Only the overflowing values are present, in this order.
                let mut at = 0;
                let mut next = || {
                    at += 8;
                    u64_at(field, at - 8)
                };
                if size == 0xFFFF_FFFF {
                    size = next()?;
                }
                if compressed == 0xFFFF_FFFF {
                    next()?;
                }
                if offset == 0xFFFF_FFFF {
                    offset = next()?;
                }
            }
            extra = &extra[4 + len..];
        }
        members.push(Member {
            name,
            crc32: u32_at(d, 16)? as u32,
            size,
            offset,
            mode: (u32_at(d, 38)? >> 16) as u32,
        });
        d = d.get(46 + name_len + extra_len + comment_len..)?;
    }
    Some(members)
}

async fn read_archive(api: &Api, url: &str, product: &str) -> Result<Vec<Entry>> {
    let bad = || Error::Format("the Linux installer is not in the expected format".into());
    let total = links::content_length(&api.http, url).await?;
    let tail_start = total.saturating_sub(66 * 1024);
    let tail = links::range(&api.http, url, tail_start, total).await?;
    let dir = locate_directory(&tail, tail_start).ok_or_else(bad)?;
    if dir.size > 512 * 1024 * 1024 {
        return Err(bad());
    }
    let raw = links::range(&api.http, url, dir.start, dir.start + dir.size).await?;
    let members = parse_directory(&raw).ok_or_else(bad)?;

    // A member ends where the next one begins.
    let mut starts: Vec<u64> = members.iter().map(|m| m.offset + dir.base).collect();
    starts.push(dir.start);
    starts.sort_unstable();

    let mut entries = Vec::new();
    for m in members {
        let Some(rel) = m.name.strip_prefix(PREFIX) else { continue };
        if rel.is_empty() || rel.ends_with('/') {
            continue;
        }
        let start = m.offset + dir.base;
        let end = *starts.get(starts.partition_point(|s| *s <= start)).ok_or_else(bad)?;
        let path: PathBuf = safe_relative(rel)?;
        let mut source = Source::Zip { start, end, crc32: m.crc32 };
        let is_link = m.mode & 0o170_000 == 0o120_000;
        if is_link {
            let data = links::range(&api.http, url, start, end).await?;
            let target = unpack_member(&data, m.size).ok_or_else(bad)?;
            source = Source::Link(String::from_utf8(target).map_err(|_| bad())?);
        }
        entries.push(Entry {
            path,
            product: product.to_owned(),
            size: if is_link { 0 } else { m.size },
            support: false,
            executable: !is_link && m.mode & 0o111 != 0,
            source,
        });
    }
    if entries.is_empty() {
        return Err(bad());
    }
    Ok(entries)
}

/// Offset of the data and whether it is deflated, from a local file header.
pub(crate) fn local_header(data: &[u8]) -> Option<(usize, bool)> {
    if !data.starts_with(b"PK\x03\x04") {
        return None;
    }
    let deflated = match u16_at(data, 8)? {
        0 => false,
        8 => true,
        _ => return None,
    };
    Some((30 + u16_at(data, 26)? as usize + u16_at(data, 28)? as usize, deflated))
}

fn unpack_member(data: &[u8], size: u64) -> Option<Vec<u8>> {
    use std::io::Read;
    let (at, deflated) = local_header(data)?;
    let body = data.get(at..)?;
    let mut out = Vec::new();
    if deflated {
        flate2::read::DeflateDecoder::new(body).take(size).read_to_end(&mut out).ok()?;
    } else {
        out.extend_from_slice(body.get(..size as usize)?);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_directory_behind_a_shell_script() {
        // 100 bytes of script, 50 of members, 20 of directory, then the record.
        let mut tail = vec![0u8; 20];
        tail.extend(b"PK\x05\x06\0\0\0\0\x01\0\x01\0");
        tail.extend(20u32.to_le_bytes());
        tail.extend(50u32.to_le_bytes());
        tail.extend([0, 0]);
        assert_eq!(
            locate_directory(&tail, 150),
            Some(Directory { base: 100, start: 150, size: 20 })
        );
        assert_eq!(locate_directory(b"nothing here", 0), None);
    }

    #[test]
    fn truncated_directory_is_an_error() {
        assert!(parse_directory(b"PK\x01\x02short").is_none());
    }
}
