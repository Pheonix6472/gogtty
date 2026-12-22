use serde::{Deserialize, Deserializer, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Linux,
    Windows,
}

impl Platform {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Linux => "linux",
            Self::Windows => "windows",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Linux => "Linux",
            Self::Windows => "Windows (Proton)",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "linux" => Some(Self::Linux),
            "windows" => Some(Self::Windows),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Game {
    pub id: String,
    pub title: String,
    pub slug: String,
    pub cover: Option<String>,
    pub genre: String,
    pub linux: bool,
    pub windows: bool,
    /// GOG marked the game as updated since it was last opened there.
    pub updated: bool,
    pub hidden: bool,
}

impl Game {
    pub fn preferred_platform(&self) -> Platform {
        if self.linux { Platform::Linux } else { Platform::Windows }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Installed {
    pub game_id: String,
    pub title: String,
    pub platform: Platform,
    pub path: std::path::PathBuf,
    pub version: String,
    pub build_id: String,
    pub language: String,
    pub dlcs: Vec<String>,
    pub size: u64,
    pub update_available: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GameDetails {
    pub id: String,
    pub title: String,
    pub slug: String,
    pub description: crate::util::RichText,
    pub developers: String,
    pub publisher: String,
    pub release_date: String,
    pub genres: Vec<String>,
    pub features: Vec<String>,
    pub languages: Vec<String>,
    pub systems: Vec<String>,
    pub size: u64,
    pub cover: Option<String>,
    pub screenshots: Vec<String>,
    pub price: Option<Price>,
    pub rating: Option<f32>,
}

/// Hours other players needed, as shown on the store page.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TimeToBeat {
    pub main: Option<f32>,
    pub with_sides: Option<f32>,
    /// Everything done, the 100% run.
    pub complete: Option<f32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Price {
    pub final_price: String,
    pub base_price: String,
    /// Percent off, 0 when not on sale.
    pub discount: u8,
    pub free: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StoreItem {
    pub id: String,
    pub slug: String,
    pub title: String,
    pub cover: Option<String>,
    pub price: Option<Price>,
    pub rating: Option<f32>,
    pub release_date: String,
    pub developers: String,
    pub genres: Vec<String>,
    pub systems: Vec<String>,
    pub coming_soon: bool,
}

#[derive(Debug, Clone, Default)]
pub struct StorePage {
    pub items: Vec<StoreItem>,
    pub page: u32,
    pub pages: u32,
    pub total: u32,
}

#[derive(Debug, Clone, Default)]
pub struct User {
    pub id: String,
    pub name: String,
    pub country: String,
    pub currency: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Friend {
    pub id: String,
    pub name: String,
}

/// What a friend shows on their profile.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Profile {
    /// The games played last, newest first.
    pub games: Vec<PlayedGame>,
    /// Number of all games.
    pub total: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlayedGame {
    pub id: String,
    pub title: String,
    /// Store page.
    pub url: String,
    pub seconds: u64,
    /// Unix time, zero if unknown.
    pub last_played: i64,
    /// Achievements in percent.
    pub achievements: Option<f32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Achievement {
    pub name: String,
    pub description: String,
    pub unlocked: Option<String>,
    pub rarity: f32,
    pub visible: bool,
}

/// GOG switches between numbers and strings for ids.
pub fn id_string<'de, D: Deserializer<'de>>(de: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Id {
        Num(u64),
        Text(String),
    }
    Ok(match Id::deserialize(de)? {
        Id::Num(n) => n.to_string(),
        Id::Text(s) => s,
    })
}
