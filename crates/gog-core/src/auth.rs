//! OAuth token handling. The token flow follows gogdl's `auth.py` (GPL-3).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::endpoints::Endpoints;
use crate::error::{Error, Result};
use crate::{http, paths, util};

/// Public identifiers of the Galaxy client. Every third-party client uses them,
/// GOG does not hand out others.
pub const CLIENT_ID: &str = "46899977096215655";
const CLIENT_SECRET: &str = "9d85c43b1482497dbbce61f6e4aa173a433796eeae2ca8c5f6129f2dc4de46d9";
const REDIRECT: &str = "https://embed.gog.com/on_login_success?origin=client";

/// Page to open in the kiosk browser.
pub const LOGIN_URL: &str = "https://login.gog.com/auth?client_id=46899977096215655\
&redirect_uri=https%3A%2F%2Fembed.gog.com%2Fon_login_success%3Forigin%3Dclient\
&response_type=code&layout=client2";

#[derive(Clone, Serialize, Deserialize)]
pub struct Token {
    pub access_token: String,
    pub refresh_token: String,
    pub user_id: String,
    pub expires_in: i64,
    #[serde(default)]
    pub obtained_at: i64,
}

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Token").field("user_id", &self.user_id).finish_non_exhaustive()
    }
}

impl Token {
    fn is_fresh(&self) -> bool {
        util::now() < self.obtained_at + self.expires_in - 60
    }
}

#[derive(Clone)]
pub struct Auth {
    http: reqwest::Client,
    base: String,
    file: PathBuf,
    /// Tokens by client id. The Galaxy token is stored on disk, tokens for
    /// individual games only live in memory.
    tokens: Arc<Mutex<HashMap<String, Token>>>,
}

impl Auth {
    pub fn load(http: reqwest::Client, endpoints: &Endpoints, file: PathBuf) -> Self {
        let mut tokens = HashMap::new();
        if let Some(token) =
            std::fs::read(&file).ok().and_then(|data| serde_json::from_slice::<Token>(&data).ok())
        {
            tokens.insert(CLIENT_ID.to_owned(), token);
        }
        Self { http, base: endpoints.auth.clone(), file, tokens: Arc::new(Mutex::new(tokens)) }
    }

    pub async fn is_logged_in(&self) -> bool {
        self.tokens.lock().await.contains_key(CLIENT_ID)
    }

    pub async fn user_id(&self) -> Option<String> {
        self.tokens.lock().await.get(CLIENT_ID).map(|t| t.user_id.clone())
    }

    async fn request(&self, query: &[(&str, &str)]) -> Result<Token> {
        let req = self.http.get(format!("{}/token", self.base)).query(query);
        let mut token: Token = http::json(req, "the login service").await?;
        token.obtained_at = util::now();
        Ok(token)
    }

    /// Exchange the one-time code from the login page for tokens.
    pub async fn login_with_code(&self, code: &str) -> Result<()> {
        let token = self
            .request(&[
                ("client_id", CLIENT_ID),
                ("client_secret", CLIENT_SECRET),
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", REDIRECT),
            ])
            .await?;
        self.store(&token)?;
        let mut tokens = self.tokens.lock().await;
        tokens.clear();
        tokens.insert(CLIENT_ID.to_owned(), token);
        Ok(())
    }

    fn store(&self, token: &Token) -> Result<()> {
        paths::write_private(&self.file, &serde_json::to_vec(token)?)
    }

    pub async fn logout(&self) -> Result<()> {
        self.tokens.lock().await.clear();
        match std::fs::remove_file(&self.file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(Error::Io { path: self.file.clone(), source: e })
            }
            _ => Ok(()),
        }
    }

    /// A valid token for the GOG API itself.
    pub async fn token(&self) -> Result<Token> {
        self.token_inner(CLIENT_ID, CLIENT_SECRET, false).await
    }

    /// Fetch a new token even if the current one looks valid.
    pub async fn refresh(&self) -> Result<Token> {
        self.token_inner(CLIENT_ID, CLIENT_SECRET, true).await
    }

    /// A token scoped to one game, for its achievements and cloud saves.
    pub async fn game_token(&self, client_id: &str, client_secret: &str) -> Result<Token> {
        self.token().await?;
        self.token_inner(client_id, client_secret, false).await
    }

    async fn token_inner(&self, id: &str, secret: &str, force: bool) -> Result<Token> {
        // The lock is held during the request, so parallel callers wait for one
        // refresh instead of each starting their own.
        let mut tokens = self.tokens.lock().await;
        if let Some(token) = tokens.get(id).filter(|t| t.is_fresh() && !force) {
            return Ok(token.clone());
        }
        let refresh = tokens.get(CLIENT_ID).ok_or(Error::NotLoggedIn)?.refresh_token.clone();
        let mut query = vec![
            ("client_id", id),
            ("client_secret", secret),
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh.as_str()),
        ];
        if id != CLIENT_ID {
            query.push(("without_new_session", "1"));
        }
        let token = match self.request(&query).await {
            Ok(token) => token,
            Err(Error::Http { status: 400 | 401 | 403, .. }) if id == CLIENT_ID => {
                return Err(Error::LoginExpired);
            }
            Err(e) => return Err(e),
        };
        if id == CLIENT_ID {
            self.store(&token)?;
        }
        tokens.insert(id.to_owned(), token.clone());
        Ok(token)
    }
}

/// Extract the login code if `url` is the redirect that ends the login.
pub fn code_from_redirect(url: &str) -> Option<String> {
    let url = reqwest::Url::parse(url).ok()?;
    if url.scheme() != "https"
        || url.host_str() != Some("embed.gog.com")
        || url.path() != "/on_login_success"
    {
        return None;
    }
    url.query_pairs()
        .find(|(k, _)| k == "code")
        .map(|(_, v)| v.into_owned())
        .filter(|c| !c.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_real_redirect_yields_a_code() {
        let ok = "https://embed.gog.com/on_login_success?origin=client&code=abc-123";
        assert_eq!(code_from_redirect(ok).as_deref(), Some("abc-123"));
        for bad in [
            "http://embed.gog.com/on_login_success?code=x",
            "https://embed.gog.com.evil.test/on_login_success?code=x",
            "https://evil.test/on_login_success?code=x",
            "https://embed.gog.com/other?code=x",
            "https://embed.gog.com/on_login_success?code=",
        ] {
            assert_eq!(code_from_redirect(bad), None, "{bad}");
        }
    }

    #[test]
    fn debug_hides_tokens() {
        let t = Token {
            access_token: "SECRET-A".into(),
            refresh_token: "SECRET-R".into(),
            user_id: "1".into(),
            expires_in: 1,
            obtained_at: 0,
        };
        assert!(!format!("{t:?}").contains("SECRET"));
    }
}
