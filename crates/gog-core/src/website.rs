//! The user's session on www.gog.com.
//!
//! Profiles are pages of the website. It ignores the token gogtty uses for
//! everything else and shows such visitors what strangers may see, even on the
//! user's own profile. So the browser window can hand over the session of the
//! website. It goes to www.gog.com only.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use reqwest::header::{COOKIE, HeaderValue};
use serde::Deserialize;

use crate::api::Api;
use crate::error::{Error, Result};
use crate::{http, paths};

#[derive(Clone)]
pub(crate) struct Website {
    file: PathBuf,
    cookies: Arc<Mutex<Option<HeaderValue>>>,
}

fn header(cookies: &str) -> Option<HeaderValue> {
    let mut value = HeaderValue::from_str(cookies.trim()).ok().filter(|v| !v.is_empty())?;
    // Keeps it out of debug output.
    value.set_sensitive(true);
    Some(value)
}

impl Website {
    pub fn load(file: PathBuf) -> Self {
        let cookies = std::fs::read_to_string(&file).ok().and_then(|c| header(&c));
        Self { file, cookies: Arc::new(Mutex::new(cookies)) }
    }

    fn lock(&self) -> MutexGuard<'_, Option<HeaderValue>> {
        self.cookies.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn cookies(&self) -> Option<HeaderValue> {
        self.lock().clone()
    }

    fn forget(&self) {
        *self.lock() = None;
        let _ = std::fs::remove_file(&self.file);
    }
}

impl Api {
    /// Whether profiles are loaded the way the user sees them on the website.
    pub fn on_website(&self) -> bool {
        self.website.lock().is_some()
    }

    pub fn leave_website(&self) {
        self.website.forget();
    }

    /// Take over a session, given as the value of a `Cookie` header.
    pub async fn enter_website(&self, cookies: &str) -> Result<()> {
        let value = header(cookies).ok_or_else(|| Error::other("The website sent no session"))?;
        let Some(name) = self.website_user(&value).await? else {
            // The names tell what is missing, the values are secret.
            let names: Vec<_> = cookies.split("; ").filter_map(|c| c.split('=').next()).collect();
            tracing::warn!("gog.com does not know the session with the cookies {names:?}");
            return Err(Error::other("You are not signed in on gog.com"));
        };
        let me = self.user().await?.name;
        if !name.eq_ignore_ascii_case(&me) {
            let text = format!("gog.com is signed in as {name}, but gogtty as {me}");
            return Err(Error::Other(text));
        }
        paths::write_private(&self.website.file, value.as_bytes())?;
        *self.website.lock() = Some(value);
        Ok(())
    }

    /// Name of the user a session belongs to, `None` if it has ended.
    async fn website_user(&self, cookies: &HeaderValue) -> Result<Option<String>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Raw {
            #[serde(default)]
            is_logged_in: bool,
            username: Option<String>,
        }
        let url = format!("{}/userData.json", self.endpoints.www);
        let req = self.http.get(url).header(COOKIE, cookies);
        let raw: Raw = http::json(req, "gog.com").await?;
        Ok(raw.username.filter(|_| raw.is_logged_in))
    }

    /// Forget the session if the website has ended it. Worth a look whenever
    /// something on a profile is missing.
    pub(crate) async fn check_website(&self) {
        let Some(cookies) = self.website.cookies() else { return };
        if matches!(self.website_user(&cookies).await, Ok(None)) {
            tracing::info!("the session on gog.com has ended");
            self.website.forget();
        }
    }

    /// Load a page below a profile, as the user if there is a session.
    pub(crate) async fn profile_page(&self, path: &str, what: &str) -> Result<String> {
        if let Some(cookies) = self.website.cookies() {
            let url = format!("{}{path}", self.endpoints.www);
            let req = self.http.get(url).header(COOKIE, cookies);
            return Ok(http::send(req, what).await?.text().await?);
        }
        let url = format!("{}{path}", self.endpoints.embed);
        self.authed_text(what, |c| c.get(&url)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_stay_secret() {
        let value = header("a=SECRET; b=2\n").unwrap();
        assert_eq!(value, "a=SECRET; b=2");
        assert!(!format!("{value:?}").contains("SECRET"));
        assert!(header(" \n").is_none() && header("a=1\r\nHost: evil").is_none());
    }
}
