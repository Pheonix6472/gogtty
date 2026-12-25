//! GOG API client, manifests, downloads, cloud saves and the local database.

pub mod api;
pub mod auth;
pub mod db;
pub mod download;
pub mod endpoints;
pub mod error;
pub mod http;
pub mod images;
pub mod install;
pub mod links;
pub mod manifest;
pub mod models;
pub mod paths;
pub mod pusher;
pub mod saves;
pub mod social;
#[cfg_attr(unix, path = "system/unix.rs")]
#[cfg_attr(windows, path = "system/windows.rs")]
pub mod system;
pub mod util;
mod website;

pub use error::{Error, Result};
