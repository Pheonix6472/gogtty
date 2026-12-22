use std::time::Duration;

use reqwest::{RequestBuilder, Response, StatusCode};
use serde::de::DeserializeOwned;

use crate::error::{Error, Result};

pub const USER_AGENT: &str = concat!("gogtty/", env!("CARGO_PKG_VERSION"));

pub fn client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .pool_idle_timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| Error::other(format!("HTTP client: {e}")))
}

/// Send a request. Retries connection failures, HTTP 429 and server errors.
pub async fn send(req: RequestBuilder, what: &str) -> Result<Response> {
    let mut delay = Duration::from_millis(400);
    for attempt in 0.. {
        let this = req.try_clone().ok_or_else(|| Error::other("request cannot be repeated"))?;
        let last = attempt >= 3;
        match this.send().await {
            Ok(resp) => {
                let status = resp.status();
                if status.is_success() {
                    return Ok(resp);
                }
                let transient = status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS;
                if last || !transient {
                    return Err(Error::Http { status: status.as_u16(), what: what.to_owned() });
                }
            }
            Err(e) if last || e.is_builder() || e.is_redirect() => return Err(e.into()),
            Err(e) => tracing::debug!("{what}: retrying after {}", Error::from_reqwest(&e)),
        }
        tokio::time::sleep(delay).await;
        delay *= 3;
    }
    unreachable!()
}

pub async fn json<T: DeserializeOwned>(req: RequestBuilder, what: &str) -> Result<T> {
    let body = send(req, what).await?.bytes().await?;
    serde_json::from_slice(&body).map_err(|e| Error::Format(format!("{what}: {e}")))
}

/// Manifests are zlib streams, some older ones plain JSON.
pub async fn zlib_json<T: DeserializeOwned>(req: RequestBuilder, what: &str) -> Result<T> {
    use std::io::Read;
    let body = send(req, what).await?.bytes().await?;
    let mut plain = Vec::new();
    let data: &[u8] = match flate2::read::ZlibDecoder::new(&body[..]).read_to_end(&mut plain) {
        Ok(_) => &plain,
        Err(_) => &body,
    };
    serde_json::from_slice(data).map_err(|e| Error::Format(format!("{what}: {e}")))
}
