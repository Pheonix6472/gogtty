//! Signed CDN addresses. URL templates follow gogdl's `dl_utils.py`.

use std::collections::HashMap;
use std::sync::Arc;

use reqwest::StatusCode;
use reqwest::header::{CONTENT_RANGE, RANGE};
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::Mutex;

use crate::api::Api;
use crate::error::{Error, Result};
use crate::http;
use crate::manifest::{Manifest, REDIST, linux};
use crate::models::Platform;

#[derive(Debug, Clone, Deserialize)]
struct Endpoint {
    url_format: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    parameters: Value,
}

impl Endpoint {
    /// Address of `suffix` below this endpoint.
    fn build(&self, suffix: &str) -> String {
        let Some(params) = self.parameters.as_object().filter(|p| p.contains_key("path")) else {
            return format!("{}{suffix}", self.url);
        };
        let mut url = self.url_format.clone();
        for (key, value) in params {
            let mut text = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
            if key == "path" {
                text.push_str(suffix);
            }
            url = url.replace(&format!("{{{key}}}"), &text);
        }
        url
    }
}

#[derive(Deserialize)]
struct Links {
    urls: Vec<Endpoint>,
}

/// Hands out download addresses for one installation and renews them.
pub struct LinkProvider {
    api: Api,
    game: String,
    platform: Platform,
    language: String,
    v1_timestamp: Option<String>,
    cache: Mutex<HashMap<String, Arc<Vec<Endpoint>>>>,
}

impl LinkProvider {
    pub fn new(api: Api, manifest: &Manifest) -> Self {
        Self {
            api,
            game: manifest.game_id.clone(),
            platform: manifest.platform,
            language: manifest.language.clone(),
            v1_timestamp: manifest.v1_timestamp.clone(),
            cache: Mutex::default(),
        }
    }

    /// Address of `suffix` in the store of `product`. `attempt` selects among
    /// the mirrors GOG offers.
    pub async fn url(&self, product: &str, suffix: &str, attempt: usize) -> Result<String> {
        let mut cache = self.cache.lock().await;
        let endpoints = match cache.get(product) {
            Some(e) => e.clone(),
            None => {
                let fresh = Arc::new(self.request(product).await?);
                if fresh.is_empty() {
                    return Err(Error::Format("no download servers".into()));
                }
                cache.insert(product.to_owned(), fresh.clone());
                fresh
            }
        };
        Ok(endpoints[attempt % endpoints.len()].build(suffix))
    }

    /// Forget an address that stopped working.
    pub async fn expire(&self, product: &str) {
        self.cache.lock().await.remove(product);
    }

    async fn request(&self, product: &str) -> Result<Vec<Endpoint>> {
        let content = &self.api.endpoints.content;
        if product == REDIST {
            let url =
                format!("{content}/open_link?generation=2&_version=2&path=/dependencies/store/");
            let links: Links = http::json(self.api.http.get(url), "download servers").await?;
            return Ok(links.urls);
        }
        if self.platform == Platform::Linux {
            let link = linux::downlink(&self.api, &self.game, product, &self.language).await?;
            let url = resolve_downlink(&self.api, &link).await?;
            return Ok(vec![Endpoint { url_format: String::new(), url, parameters: Value::Null }]);
        }
        let url = match &self.v1_timestamp {
            Some(ts) => format!(
                "{content}/products/{product}/secure_link?_version=2&type=depot&path=/windows/{ts}/"
            ),
            None => {
                format!("{content}/products/{product}/secure_link?_version=2&generation=2&path=/")
            }
        };
        let links: Links = self.api.authed("download servers", |c| c.get(&url)).await?;
        Ok(links.urls)
    }
}

/// Turn an API downlink into the signed address of the file.
pub async fn resolve_downlink(api: &Api, downlink: &str) -> Result<String> {
    #[derive(Deserialize)]
    struct Raw {
        downlink: String,
    }
    // The token must only ever be sent to GOG.
    if !downlink.starts_with(&format!("{}/", api.endpoints.api)) {
        return Err(Error::Format("unexpected download address".into()));
    }
    let raw: Raw = api.authed("the installer", |c| c.get(downlink)).await?;
    Ok(raw.downlink)
}

pub async fn content_length(client: &reqwest::Client, url: &str) -> Result<u64> {
    let resp = http::send(client.get(url).header(RANGE, "bytes=0-0"), "the installer").await?;
    resp.headers()
        .get(CONTENT_RANGE)
        .and_then(|v| v.to_str().ok()?.rsplit('/').next()?.parse().ok())
        .ok_or_else(|| Error::Format("the server does not support partial downloads".into()))
}

/// Bytes `from..to` of a file.
pub async fn range(client: &reqwest::Client, url: &str, from: u64, to: u64) -> Result<Vec<u8>> {
    if from >= to {
        return Ok(Vec::new());
    }
    let req = client.get(url).header(RANGE, format!("bytes={from}-{}", to - 1));
    let resp = http::send(req, "the installer").await?;
    if resp.status() != StatusCode::PARTIAL_CONTENT {
        return Err(Error::Format("the server does not support partial downloads".into()));
    }
    let data = resp.bytes().await?;
    if data.len() as u64 != to - from {
        return Err(Error::Checksum("the installer".into()));
    }
    Ok(data.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates() {
        let e: Endpoint = serde_json::from_value(serde_json::json!({
            "url_format": "{base_url}/token=nva={expires_at}~dirs={dirs}~token={token}{path}",
            "parameters": {"base_url": "https://cdn.test", "expires_at": 123, "dirs": 4,
                           "token": "abc", "path": "/content/store/77"}
        }))
        .unwrap();
        assert_eq!(
            e.build("/ab/cd/abcd"),
            "https://cdn.test/token=nva=123~dirs=4~token=abc/content/store/77/ab/cd/abcd"
        );
        let open: Endpoint = serde_json::from_value(serde_json::json!({
            "url": "https://cdn.test/dep", "url_format": "https://cdn.test/dep", "parameters": []
        }))
        .unwrap();
        assert_eq!(open.build("/x"), "https://cdn.test/dep/x");
    }
}
