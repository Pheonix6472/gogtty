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

/// Another user of GOG.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Friend {
    pub id: String,
    pub name: String,
    /// Address of the picture.
    pub avatar: Option<String>,
}

/// Friends and open friend requests.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Circle {
    pub friends: Vec<Friend>,
    /// Users who want to become friends.
    pub received: Vec<Friend>,
    /// Users who have not answered yet.
    pub sent: Vec<Friend>,
}

/// What somebody who is online does.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Presence {
    /// Id of the game they play.
    pub game: Option<String>,
    /// Text the game sets, such as the current level.
    pub text: String,
}

/// A chat between the user and one friend.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Room {
    pub id: String,
    /// Id of the friend.
    pub friend: String,
    pub unread: u32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Message {
    pub id: String,
    /// Id of the user who wrote it.
    pub sender: String,
    pub text: String,
    /// Unix time.
    pub time: i64,
}

/// The profile page of a user.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Profile {
    pub user: Friend,
    /// Day the account was created.
    pub since: String,
    /// Day of becoming friends with the signed-in user.
    pub friends_since: String,
    pub bio: String,
    pub stats: Stats,
    /// Main colour of the background picture.
    pub color: Option<[u8; 3]>,
    /// The user hides everything below.
    pub hidden: bool,
    pub recent: Vec<PlayedGame>,
    pub achievements: Vec<Earned>,
    pub activities: Vec<Activity>,
    pub friends: Vec<(Friend, Stats)>,
}

/// Totals of a user, as far as they are visible.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Stats {
    pub games: Option<u64>,
    pub achievements: Option<u64>,
    pub hours: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Earned {
    pub name: String,
    pub description: String,
    /// Such as `Rare`.
    pub rarity: String,
}

/// An entry of the feed on a profile.
#[derive(Debug, Clone, PartialEq)]
pub struct Activity {
    /// Unix time.
    pub time: i64,
    /// Name and store page of the game it is about.
    pub game: Option<(String, String)>,
    pub kind: ActivityKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ActivityKind {
    Started,
    /// Played for this many seconds in total.
    Playtime(u64),
    Earned(Vec<Earned>),
    /// Achievements in percent.
    Progress(f32),
    Review {
        title: String,
        text: String,
        rating: Option<f32>,
    },
    Topic {
        forum: String,
        title: String,
        url: String,
        text: String,
    },
    Post(String),
}

/// Games on the profile of a user.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FriendGames {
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
    /// Address of a picture without its size.
    pub image: Option<String>,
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
