//! Messages between the UI and the backend.

use gog_core::api::StoreQuery;
use gog_core::db::Playtime;
use gog_core::install::Task;
use gog_core::models::{
    Achievement, Friend, Game, GameDetails, Installed, Platform, Profile, StoreItem, StorePage,
    TimeToBeat, User,
};
use gog_core::saves::Direction;
use gog_run::launch::GameOptions;
use gog_run::runtimes::Tool;
use tokio::sync::oneshot;

use crate::art::{Canvas, Picture};
use crate::settings::Settings;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ImageKey {
    /// Vertical cover of a game, with the library's picture as a fallback.
    Cover(String, Option<String>),
    Url(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueOp {
    Pause,
    Resume,
    First,
    Cancel,
    /// Remove a finished or failed entry.
    Clear,
}

pub enum Request {
    /// Load everything for the start screen, first from disk, then from GOG.
    Start,
    Refresh,
    Login,
    LoginCode(String),
    /// Offer the page for signing in on a phone, or take it away.
    Phone(bool),
    Logout,
    Store(StoreQuery),
    Wishlist,
    SetWishlisted(String, bool),
    Checkout(String),
    /// Follow a link from a description.
    OpenLink(String),
    Details(String),
    Achievements(String),
    Friends,
    Profile(Friend),
    Image {
        key: ImageKey,
        width: u16,
        height: u16,
        canvas: Box<Canvas>,
    },
    InstallInfo {
        game: String,
        platform: Platform,
        language: String,
        library: std::path::PathBuf,
    },
    Enqueue(Task),
    Queue(String, QueueOp),
    Uninstall(String, bool),
    CheckUpdates,
    PlayTasks(String),
    Launch {
        game: String,
        task: usize,
        /// Skip the save sync, after the user chose to.
        skip_saves: bool,
    },
    SyncSaves(String, Direction),
    Options(String),
    SetOptions(String, GameOptions),
    SetSettings(Box<Settings>),
    InstallTool(Tool),
    Log(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadState {
    Queued,
    Running,
    Paused,
    Done(String),
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct Download {
    pub task: Task,
    pub state: DownloadState,
    pub done: u64,
    pub total: u64,
    /// Bytes per second from the network.
    pub speed: u64,
}

#[derive(Debug, Clone, Default)]
pub struct Library {
    pub games: Vec<Game>,
    pub installed: Vec<Installed>,
    pub playtimes: std::collections::HashMap<String, Playtime>,
}

#[derive(Debug, Clone)]
pub struct InstallInfo {
    pub download: u64,
    pub disk: u64,
    pub free: Option<u64>,
    /// The language that will be installed.
    pub language: String,
}

#[derive(Debug, Clone, Default)]
pub struct ToolState {
    pub versions: Vec<(Tool, Option<String>)>,
    /// Tool being downloaded, received and total bytes.
    pub busy: Option<(Tool, u64, u64)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Good,
    Error,
}

/// Errors arrive as text, already worded for the user.
pub type Answer<T> = Result<T, String>;

pub enum Event {
    Library(Library),
    User(Option<User>),
    /// Address of the page for phones, if there is one.
    Phone(Option<String>),
    /// The login came in through that page.
    PhoneDone,
    Store(StoreQuery, Answer<StorePage>),
    Wishlist(Answer<Vec<StoreItem>>),
    Details(String, Box<Answer<GameDetails>>),
    /// How long others needed to finish the game.
    Times(String, Answer<TimeToBeat>),
    /// Show the page of a product.
    Open(Box<StoreItem>),
    Achievements(String, Answer<Vec<Achievement>>),
    Friends(Answer<Vec<Friend>>),
    /// Friend id and profile, `None` if it is hidden.
    Profile(String, Answer<Option<Profile>>),
    Image(ImageKey, u16, u16, Option<Picture>),
    InstallInfo(String, Platform, String, Answer<InstallInfo>),
    Downloads(Vec<Download>),
    PlayTasks(String, Vec<String>),
    /// What is going on with the running game or window.
    Activity(Option<String>),
    SaveConflict(String, Vec<String>),
    /// Windows games need Proton first.
    ToolsMissing(String),
    Options(String, GameOptions),
    Tools(ToolState),
    Log(String, String),
    Toast(Level, String),
    /// Release the terminal, then answer.
    Suspend(oneshot::Sender<()>),
    Resume,
}
