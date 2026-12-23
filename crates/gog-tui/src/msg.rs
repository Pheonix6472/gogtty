//! Messages between the UI and the backend.

use std::collections::HashMap;

use gog_core::api::StoreQuery;
use gog_core::db::Playtime;
use gog_core::install::Task;
use gog_core::models::{
    Achievement, Circle, Friend, FriendGames, Game, GameDetails, Installed, Message, Platform,
    Presence, Profile, Room, StoreItem, StorePage, TimeToBeat, User,
};
use gog_core::pusher::News;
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

/// A change to a friendship.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bond {
    Invite,
    Accept,
    Decline,
    /// Take back an unanswered request.
    Cancel,
    Remove,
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
    /// Friends, friend requests, chats and who is online.
    Friends,
    Bond(Friend, Bond),
    /// Profile of the user with this name.
    Profile(String),
    FriendGames(Friend),
    /// Sign in on gog.com to see what friends may see.
    Website,
    /// Messages with a friend, by id. The newest ones or those before another.
    Messages {
        friend: String,
        room: Option<String>,
        before: Option<String>,
    },
    Say {
        friend: String,
        room: Option<String>,
        text: String,
    },
    /// Mark a chat as read up to a message.
    Read {
        room: String,
        message: String,
    },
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
    pub playtimes: HashMap<String, Playtime>,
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
    Circle(Answer<Circle>),
    /// Everybody who is online, by id.
    Presence(HashMap<String, Presence>),
    Rooms(Vec<Room>),
    /// Name as in the request, and the profile.
    Profile(String, Box<Answer<Profile>>),
    /// Friend id and games, `None` if they are hidden.
    FriendGames(String, Answer<Option<FriendGames>>),
    /// Whether profiles are loaded with the session of the website.
    Website(bool),
    /// The room and its messages.
    Messages {
        friend: String,
        older: bool,
        answer: Answer<(String, Vec<Message>)>,
    },
    /// The room, and the message as GOG stored it.
    Said {
        friend: String,
        room: Option<String>,
        answer: Answer<Option<Message>>,
    },
    /// Whether news arrive on their own.
    Live(bool),
    News(News),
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
