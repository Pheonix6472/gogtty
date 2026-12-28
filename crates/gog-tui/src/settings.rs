use std::path::PathBuf;

use gog_core::api::Locale;
use gog_core::manifest::LANGUAGES;
use gog_core::models::User;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub library: PathBuf,
    pub game_language: String,
    pub store_language: String,
    pub prefer_linux: bool,
    pub connections: usize,
    pub check_updates: bool,
    pub cloud_saves: bool,
    /// Start comet for achievements, and tell GOG about playtime.
    pub galaxy: bool,
    /// Show friends which game is running.
    pub status: bool,
    pub desktop_gamescope: bool,
    /// Connector for games on a console. Empty means the largest monitor.
    pub output: String,
    pub refresh: u32,
    pub adaptive_sync: bool,
    /// Mouse speed in percent, for games and for gogtty on a console.
    pub mouse_games: u32,
    pub mouse_ui: u32,
    pub gamescope_args: String,
    pub images: bool,
    pub list_view: bool,
    pub setup_done: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            library: PathBuf::new(),
            game_language: system_language().into(),
            store_language: "en-US".into(),
            prefer_linux: true,
            connections: 8,
            check_updates: true,
            cloud_saves: true,
            galaxy: true,
            status: true,
            desktop_gamescope: false,
            output: String::new(),
            refresh: 0,
            adaptive_sync: false,
            mouse_games: 100,
            mouse_ui: 100,
            gamescope_args: String::new(),
            images: true,
            list_view: false,
            setup_done: false,
        }
    }
}

/// Such as `de_DE.UTF-8`, or `de_DE` on Windows.
#[cfg(windows)]
fn lang() -> String {
    gog_core::system::locale().replace('-', "_")
}

#[cfg(unix)]
fn lang() -> String {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|v| !v.is_empty()))
        .unwrap_or_default()
}

fn system_language() -> &'static str {
    from_lang(&lang())
}

fn from_lang(lang: &str) -> &'static str {
    let tag = lang.split('.').next().unwrap_or("").replace('_', "-");
    let short = tag.split('-').next().unwrap_or("");
    let codes = || LANGUAGES.iter().map(|(code, _)| *code);
    codes()
        .find(|c| *c == tag)
        .or_else(|| codes().find(|c| !short.is_empty() && c.split('-').next() == Some(short)))
        .unwrap_or("en-US")
}

/// Prices follow the account's country, or the system's while signed out.
pub fn locale(settings: &Settings, user: Option<&User>) -> Locale {
    let (country, currency) = match user {
        Some(u) if !u.country.is_empty() && !u.currency.is_empty() => {
            (u.country.clone(), u.currency.clone())
        }
        _ if cfg!(windows) => region(&[lang()]),
        _ => {
            region(&["LC_MONETARY", "LC_ALL", "LANG"].map(|v| std::env::var(v).unwrap_or_default()))
        }
    };
    Locale { country, currency, language: settings.store_language.clone() }
}

fn region(vars: &[String]) -> (String, String) {
    let country = vars
        .iter()
        .filter_map(|v| v.split('.').next()?.split_once('_').map(|(_, c)| c.to_owned()))
        .find(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_uppercase()))
        .unwrap_or_else(|| "US".into());
    let currency = match country.as_str() {
        "AT" | "BE" | "CY" | "DE" | "EE" | "ES" | "FI" | "FR" | "GR" | "HR" | "IE" | "IT"
        | "LT" | "LU" | "LV" | "MT" | "NL" | "PT" | "SI" | "SK" => "EUR",
        "GB" => "GBP",
        "PL" => "PLN",
        "CH" => "CHF",
        "SE" => "SEK",
        "NO" => "NOK",
        "DK" => "DKK",
        "CA" => "CAD",
        "AU" => "AUD",
        "BR" => "BRL",
        "CN" => "CNY",
        _ => "USD",
    };
    (country, currency.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_locale() {
        assert_eq!(from_lang("de_DE.UTF-8"), "de-DE");
        assert_eq!(from_lang("de_AT.UTF-8"), "de-DE");
        assert_eq!(from_lang("C"), "en-US");
        assert_eq!(from_lang("pl_PL"), "pl-PL");
        let region = |s: &str| region(&[s.to_owned()]);
        assert_eq!(region("pl_PL"), ("PL".into(), "PLN".into()));
        assert_eq!(region("de_DE.UTF-8"), ("DE".into(), "EUR".into()));
        assert_eq!(region("C.UTF-8"), ("US".into(), "USD".into()));
    }

    #[test]
    fn unknown_fields_are_fine() {
        let s: Settings = serde_json::from_str(r#"{"connections": 4, "gone": true}"#).unwrap();
        assert_eq!(s.connections, 4);
        assert!(s.cloud_saves);
    }
}
