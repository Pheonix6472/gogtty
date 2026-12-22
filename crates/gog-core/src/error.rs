use std::path::PathBuf;

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Errors are worded for the person in front of the UI.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("You are not signed in to GOG")]
    NotLoggedIn,
    #[error("GOG rejected the saved login. Please sign in again")]
    LoginExpired,
    #[error("Cannot reach {host}. Check your internet connection")]
    Offline { host: String },
    #[error("GOG answered with HTTP {status} for {what}")]
    Http { status: u16, what: String },
    #[error("GOG sent an answer gogtty does not understand ({0})")]
    Format(String),
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("Not enough disk space: {need} needed, {free} free")]
    NoSpace { need: String, free: String },
    #[error("The manifest contains an unsafe path: {0}")]
    UnsafePath(String),
    #[error("Checksum mismatch in {0}")]
    Checksum(String),
    #[error("Cancelled")]
    Cancelled,
    #[error("Database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("{0}")]
    Other(String),
}

impl Error {
    pub fn other(msg: impl Into<String>) -> Self {
        Self::Other(msg.into())
    }

    /// Built without the URL's query, which may carry tokens.
    pub fn from_reqwest(err: &reqwest::Error) -> Self {
        let host = err.url().and_then(|u| u.host_str()).unwrap_or("the server").to_owned();
        if err.is_decode() {
            return Self::Format(format!("from {host}"));
        }
        if let Some(status) = err.status() {
            return Self::Http { status: status.as_u16(), what: host };
        }
        Self::Offline { host }
    }

    pub fn is_auth(&self) -> bool {
        matches!(
            self,
            Self::NotLoggedIn | Self::LoginExpired | Self::Http { status: 401 | 403, .. }
        )
    }
}

impl From<reqwest::Error> for Error {
    fn from(err: reqwest::Error) -> Self {
        Self::from_reqwest(&err)
    }
}

impl From<serde_json::Error> for Error {
    fn from(err: serde_json::Error) -> Self {
        Self::Format(err.to_string())
    }
}

/// Attach the path to an I/O error.
pub trait IoContext<T> {
    fn at(self, path: impl Into<PathBuf>) -> Result<T>;
}

impl<T> IoContext<T> for std::io::Result<T> {
    fn at(self, path: impl Into<PathBuf>) -> Result<T> {
        self.map_err(|source| Error::Io { path: path.into(), source })
    }
}
