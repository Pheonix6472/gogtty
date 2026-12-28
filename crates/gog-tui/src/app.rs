//! State of the UI and everything that changes it. Drawing is in `draw.rs`.

mod friends;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use gog_core::api::{StoreQuery, StoreSort};
use gog_core::install::{Action as Job, Task};
use gog_core::manifest::{LANGUAGES, language_name};
use gog_core::models::{
    Achievement, Friend, Game, GameDetails, Installed, Platform, StoreItem, TimeToBeat, User,
};
use gog_core::saves::Direction;
use gog_core::util::human_size;
use gog_run::display::{self, Output};
use gog_run::launch::GameOptions;
use gog_run::runtimes::Tool;
use gog_run::session::Session;
use ratatui::layout::Rect;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;

use crate::art::Pixels;
use crate::images::Images;
use crate::input::Input;
use crate::msg::{
    Answer, Bond, Download, DownloadState, Event, ImageKey, InstallInfo, Level, Library, QueueOp,
    Request, ToolState,
};
use crate::settings::Settings;
use crate::theme::Theme;
pub use friends::{GameSort, Relation, Social};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Library,
    Store,
    Wishlist,
    Downloads,
    Friends,
    Settings,
}

impl Page {
    pub const ALL: [Self; 6] = [
        Self::Library,
        Self::Store,
        Self::Wishlist,
        Self::Downloads,
        Self::Friends,
        Self::Settings,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Library => "Library",
            Self::Store => "Store",
            Self::Wishlist => "Wishlist",
            Self::Downloads => "Downloads",
            Self::Friends => "Friends",
            Self::Settings => "Settings",
        }
    }
}

/// Part of the screen that has the focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Zone {
    Side,
    Bar,
    Tabs,
    #[default]
    Body,
}

#[derive(Debug, Clone, Default)]
pub struct View {
    pub zone: Zone,
    pub bar: usize,
    pub item: usize,
    /// First visible line or row of cards.
    pub scroll: usize,
    /// Selected link of a text.
    pub link: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    About,
    Achievements,
    Options,
    // On the page of a user.
    Profile,
    Games,
    /// The friends of the user.
    Circle,
    Chat,
}

impl Tab {
    pub fn label(self) -> &'static str {
        match self {
            Self::About => "About",
            Self::Achievements => "Achievements",
            Self::Options => "Options",
            Self::Profile => "Profile",
            Self::Games => "Games",
            Self::Circle => "Friends",
            Self::Chat => "Chat",
        }
    }
}

pub struct Detail {
    pub id: String,
    pub title: String,
    pub cover: ImageKey,
    /// Set for games that are not in the library.
    pub item: Option<StoreItem>,
    pub tab: Tab,
    pub view: View,
}

#[derive(Debug, Clone, Default)]
pub enum Load<T> {
    #[default]
    Idle,
    Loading,
    Ready(T),
    Failed(String),
}

impl<T> From<Answer<T>> for Load<T> {
    fn from(a: Answer<T>) -> Self {
        match a {
            Ok(v) => Self::Ready(v),
            Err(e) => Self::Failed(e),
        }
    }
}

impl<T> Load<T> {
    pub fn ready(&self) -> Option<&T> {
        if let Self::Ready(v) = self { Some(v) } else { None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    All,
    Installed,
    Updates,
    NotInstalled,
    Linux,
    Hidden,
}

impl Filter {
    const ALL: &[Self] = if cfg!(windows) {
        &[Self::All, Self::Installed, Self::Updates, Self::NotInstalled, Self::Hidden]
    } else {
        &[Self::All, Self::Installed, Self::Updates, Self::NotInstalled, Self::Linux, Self::Hidden]
    };

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All games",
            Self::Installed => "Installed",
            Self::Updates => "With updates",
            Self::NotInstalled => "Not installed",
            Self::Linux => "Linux native",
            Self::Hidden => "Hidden",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    Title,
    Installed,
    LastPlayed,
    Playtime,
    Genre,
}

impl Sort {
    const ALL: [Self; 5] =
        [Self::Title, Self::Installed, Self::LastPlayed, Self::Playtime, Self::Genre];

    pub fn label(self) -> &'static str {
        match self {
            Self::Title => "Title",
            Self::Installed => "Installed first",
            Self::LastPlayed => "Last played",
            Self::Playtime => "Playtime",
            Self::Genre => "Genre",
        }
    }
}

/// Where an edited value goes.
#[derive(Debug, Clone)]
pub enum Apply {
    Settings(fn(&mut Settings, &str) -> Result<(), &'static str>),
    Options(String, fn(&mut GameOptions, &str) -> Result<(), &'static str>),
    InstallFolder,
    LoginCode,
    AddFriend,
}

#[derive(Debug, Clone)]
pub enum Action {
    None,
    Go(Page),
    Open(String),
    Search,
    PickFilter,
    PickSort,
    SetFilter(Filter),
    SetSort(Sort),
    ToggleView,
    PickStoreSort,
    StoreSort(StoreSort),
    StoreLinux,
    Refresh,
    Play(String, usize),
    PlayUnsynced(String),
    PlayTasks(String),
    InstallDialog(String),
    InstallPlatform,
    InstallLanguage(String),
    InstallStart,
    Enqueue(String, Job),
    Queue(String, QueueOp),
    QueueMenu(String),
    Manage(String),
    AskUninstall(String),
    Uninstall(String, bool),
    SyncSaves(String, Direction),
    Log(String),
    Buy(StoreItem),
    Link(String),
    Friend(Friend),
    Chat(Friend),
    AllFriends,
    AddFriend,
    Bond(Friend, Bond),
    AskRemove(Friend),
    /// Sign in on gog.com for the profiles of friends.
    Website,
    PickGameSort,
    SortGames(GameSort),
    Wish(String, bool),
    CheckUpdates,
    Set(Apply, String),
    /// Title, labels with values, current value.
    Choose(String, Vec<(String, String)>, String, Apply),
    Ask {
        title: String,
        hint: String,
        value: String,
        apply: Apply,
    },
    Tool(Tool),
    MissingTools,
    Login,
    LoginPaste,
    AskLogout,
    Logout,
    Setup(usize),
    SetupDone,
    Help,
    About,
    AskQuit,
    Quit,
    Close,
}

pub struct Menu {
    pub title: String,
    pub text: String,
    pub items: Vec<(String, Action)>,
    pub sel: usize,
}

pub struct InstallDialog {
    pub id: String,
    pub title: String,
    pub platforms: Vec<Platform>,
    pub platform: Platform,
    pub language: String,
    pub library: std::path::PathBuf,
    pub info: Load<InstallInfo>,
    pub sel: usize,
}

#[derive(Debug, Clone, Default)]
pub struct RemoteLogin {
    /// Page of gogtty that takes the login back.
    pub phone: Option<String>,
    /// Show GOG's own address as text, for doing it by hand.
    pub by_hand: bool,
}

pub enum Overlay {
    Menu(Menu),
    Prompt {
        title: String,
        hint: String,
        input: Input,
        apply: Apply,
        /// Set for signing in on another device.
        remote: Option<RemoteLogin>,
    },
    Install(Box<InstallDialog>),
    Text {
        title: String,
        body: String,
        scroll: usize,
    },
    /// First-run assistant, covers the whole screen.
    Setup {
        step: usize,
        sel: usize,
    },
}

pub struct Toast {
    pub level: Level,
    pub text: String,
    until: Instant,
}

pub struct Store {
    pub query: StoreQuery,
    pub search: Input,
    pub items: Vec<StoreItem>,
    pub total: u32,
    pub pages: u32,
    pub loading: bool,
    pub error: Option<String>,
    due: Option<Instant>,
}

/// What a click on a region does.
#[derive(Debug, Clone)]
pub enum Hit {
    Side(usize),
    Bar(usize),
    Tab(usize),
    Item(usize),
    Overlay(usize),
    Act(Box<Action>),
}

pub struct Button {
    pub label: String,
    pub action: Action,
    pub primary: bool,
}

/// A line of the settings page or the options tab.
pub struct Row {
    pub section: Option<&'static str>,
    pub label: String,
    pub value: String,
    pub help: &'static str,
    pub action: Action,
}

/// Sent to the main loop.
#[derive(Default)]
pub struct Terminal {
    pub suspend: Option<oneshot::Sender<()>>,
    pub resume: bool,
}

pub struct App {
    tx: UnboundedSender<Request>,
    pub theme: Theme,
    pub images: Images,
    pub session: Session,
    pub settings: Settings,
    pub user: Option<User>,
    pub library: Library,
    pub filter: Filter,
    pub sort: Sort,
    pub search: Input,
    /// The search field of the current page takes all keys.
    pub typing: bool,
    pub store: Store,
    pub wishlist: Load<Vec<StoreItem>>,
    pub social: Social,
    pub details: HashMap<String, Load<GameDetails>>,
    pub times: HashMap<String, Load<TimeToBeat>>,
    pub achievements: HashMap<String, Load<Vec<Achievement>>>,
    pub options: HashMap<String, GameOptions>,
    pub downloads: Vec<Download>,
    pub tools: ToolState,
    pub activity: Option<String>,
    pub page: Page,
    pages: [View; 6],
    pub detail: Option<Detail>,
    /// Pages that led to the current one through links.
    trail: Vec<Detail>,
    /// Connected monitors.
    pub outputs: Vec<Output>,
    pub overlays: Vec<Overlay>,
    pub toasts: Vec<Toast>,
    pub terminal: Terminal,
    /// The page for phones was asked for.
    phone: bool,
    pub quit: bool,
    // Written while drawing, read when handling input.
    pub hits: Vec<(Rect, Hit)>,
    pub columns: usize,
    pub page_rows: usize,
    pub scroll_max: usize,
    /// Addresses in the text on screen and the line each one starts on.
    pub links: Vec<(usize, String)>,
    /// Pictures for the framebuffer.
    pub pictures: Vec<(Rect, Arc<Pixels>)>,
}

fn menu(
    title: impl Into<String>,
    text: impl Into<String>,
    items: Vec<(String, Action)>,
) -> Overlay {
    Overlay::Menu(Menu { title: title.into(), text: text.into(), items, sel: 0 })
}

fn on_off(value: bool) -> String {
    if value { "On" } else { "Off" }.into()
}

fn follow(value: Option<bool>) -> String {
    value.map_or("Use general setting".into(), on_off)
}

fn three_way(v: &str) -> Option<bool> {
    match v {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

fn percent(value: u32) -> String {
    format!("{value}%")
}

fn percents() -> Vec<(String, String)> {
    [25, 50, 75, 100, 125, 150, 200, 300, 400].map(|n| (percent(n), n.to_string())).to_vec()
}

impl App {
    pub fn new(
        tx: UnboundedSender<Request>,
        theme: Theme,
        images: Images,
        session: Session,
        settings: Settings,
    ) -> Self {
        let mut app = Self {
            tx,
            theme,
            images,
            session,
            user: None,
            library: Library::default(),
            filter: Filter::All,
            sort: Sort::Title,
            search: Input::default(),
            typing: false,
            store: Store {
                query: StoreQuery { page: 1, ..StoreQuery::default() },
                search: Input::default(),
                items: Vec::new(),
                total: 0,
                pages: 0,
                loading: false,
                error: None,
                due: None,
            },
            wishlist: Load::Idle,
            social: Social::default(),
            details: HashMap::new(),
            times: HashMap::new(),
            achievements: HashMap::new(),
            options: HashMap::new(),
            downloads: Vec::new(),
            tools: ToolState::default(),
            activity: None,
            page: Page::Library,
            pages: Default::default(),
            detail: None,
            trail: Vec::new(),
            outputs: gog_run::display::outputs(),
            overlays: Vec::new(),
            toasts: Vec::new(),
            terminal: Terminal::default(),
            phone: false,
            quit: false,
            hits: Vec::new(),
            columns: 1,
            page_rows: 1,
            scroll_max: 0,
            links: Vec::new(),
            pictures: Vec::new(),
            settings,
        };
        if !app.settings.setup_done {
            app.overlays.push(Overlay::Setup { step: 0, sel: 0 });
        }
        app.send(Request::Start);
        app
    }

    pub fn send(&self, request: Request) {
        let _ = self.tx.send(request);
    }

    pub fn sender(&self) -> UnboundedSender<Request> {
        self.tx.clone()
    }

    fn toast(&mut self, level: Level, text: impl Into<String>) {
        let seconds = if level == Level::Error { 12 } else { 5 };
        let text = text.into();
        self.toasts.retain(|t| t.text != text);
        self.toasts.push(Toast {
            level,
            text,
            until: Instant::now() + Duration::from_secs(seconds),
        });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    pub fn view(&self) -> &View {
        match (&self.detail, &self.social.open) {
            (Some(d), _) => &d.view,
            (None, Some(v)) => &v.view,
            (None, None) => &self.pages[self.page as usize],
        }
    }

    pub fn view_mut(&mut self) -> &mut View {
        match (&mut self.detail, &mut self.social.open) {
            (Some(d), _) => &mut d.view,
            (None, Some(v)) => &mut v.view,
            (None, None) => &mut self.pages[self.page as usize],
        }
    }

    // Lookups -----------------------------------------------------------------

    pub fn game(&self, id: &str) -> Option<&Game> {
        self.library.games.iter().find(|g| g.id == id)
    }

    pub fn installed(&self, id: &str) -> Option<&Installed> {
        self.library.installed.iter().find(|g| g.game_id == id)
    }

    pub fn download(&self, id: &str) -> Option<&Download> {
        self.downloads.iter().find(|d| d.task.game_id == id)
    }

    /// Whether a job for the game is waiting, paused or running.
    fn in_queue(&self, id: &str) -> bool {
        self.download(id)
            .is_some_and(|d| !matches!(d.state, DownloadState::Done(_) | DownloadState::Failed(_)))
    }

    pub fn wished(&self, id: &str) -> bool {
        self.wishlist.ready().is_some_and(|w| w.iter().any(|i| i.id == id))
    }

    pub fn active_downloads(&self) -> usize {
        self.downloads
            .iter()
            .filter(|d| matches!(d.state, DownloadState::Queued | DownloadState::Running))
            .count()
    }

    fn title(&self, id: &str) -> String {
        self.game(id)
            .map(|g| g.title.clone())
            .or_else(|| self.installed(id).map(|g| g.title.clone()))
            .unwrap_or_default()
    }

    /// Games of the library page in display order. Installed games stay
    /// visible while signed out.
    pub fn shown_games(&self) -> Vec<Game> {
        let needle = self.search.text().to_lowercase();
        let installed: HashSet<&str> =
            self.library.installed.iter().map(|g| g.game_id.as_str()).collect();
        let known: HashSet<&str> = self.library.games.iter().map(|g| g.id.as_str()).collect();
        let extra = self.library.installed.iter().filter(|i| !known.contains(i.game_id.as_str()));
        let extra = extra.map(|i| Game {
            id: i.game_id.clone(),
            title: i.title.clone(),
            linux: i.platform == Platform::Linux,
            windows: i.platform == Platform::Windows,
            ..Game::default()
        });
        let mut games: Vec<Game> = self
            .library
            .games
            .iter()
            .cloned()
            .chain(extra)
            .filter(|g| g.hidden == (self.filter == Filter::Hidden))
            .filter(|g| match self.filter {
                Filter::All | Filter::Hidden => true,
                Filter::Installed => installed.contains(g.id.as_str()),
                Filter::NotInstalled => !installed.contains(g.id.as_str()),
                Filter::Linux => g.linux,
                Filter::Updates => {
                    self.installed(&g.id).is_some_and(|i| i.update_available.is_some())
                }
            })
            .filter(|g| {
                g.title.to_lowercase().contains(&needle) || g.genre.to_lowercase().contains(&needle)
            })
            .collect();
        let played = |g: &Game| self.library.playtimes.get(&g.id).copied().unwrap_or_default();
        let name = |g: &Game| {
            let t = g.title.to_lowercase();
            t.strip_prefix("the ").map(str::to_owned).unwrap_or(t)
        };
        match self.sort {
            Sort::Title => games.sort_by_cached_key(name),
            Sort::Installed => {
                games.sort_by_cached_key(|g| (!installed.contains(g.id.as_str()), name(g)));
            }
            Sort::LastPlayed => {
                games.sort_by_cached_key(|g| (-played(g).last_played, name(g)));
            }
            Sort::Playtime => {
                games.sort_by_cached_key(|g| (std::cmp::Reverse(played(g).seconds), name(g)));
            }
            Sort::Genre => games.sort_by_cached_key(|g| (g.genre.clone(), name(g))),
        }
        games
    }

    /// Whether the current page shows cards next to each other.
    pub fn is_grid(&self) -> bool {
        self.detail.is_none()
            && match self.page {
                Page::Library => !self.settings.list_view,
                Page::Store | Page::Wishlist => true,
                _ => false,
            }
    }

    /// Number of selectable entries in the body. Zero for plain text.
    pub fn body_len(&self) -> usize {
        if let Some(d) = &self.detail {
            return if d.tab == Tab::Options { self.option_rows(&d.id).len() } else { 0 };
        }
        match self.page {
            Page::Library => self.shown_games().len(),
            Page::Store => self.store.items.len(),
            Page::Wishlist => self.wishlist.ready().map_or(0, Vec::len),
            Page::Downloads => self.downloads.len(),
            Page::Friends if self.social.open.is_some() => self.visit_len(),
            Page::Friends => self.social.people().len(),
            Page::Settings => self.setting_rows().len(),
        }
    }

    fn item_action(&self, n: usize) -> Action {
        if let Some(d) = &self.detail {
            return match d.tab {
                Tab::Options => {
                    self.option_rows(&d.id).into_iter().nth(n).map_or(Action::None, |r| r.action)
                }
                Tab::About => {
                    let link = d.view.link.and_then(|n| self.links.get(n));
                    link.map_or(Action::None, |(_, url)| Action::Link(url.clone()))
                }
                _ => Action::None,
            };
        }
        let open = |id: Option<String>| id.map_or(Action::None, Action::Open);
        match self.page {
            Page::Library => open(self.shown_games().get(n).map(|g| g.id.clone())),
            Page::Store => open(self.store.items.get(n).map(|i| i.id.clone())),
            Page::Wishlist => {
                open(self.wishlist.ready().and_then(|w| w.get(n)).map(|i| i.id.clone()))
            }
            Page::Downloads => self
                .downloads
                .get(n)
                .map_or(Action::None, |d| Action::QueueMenu(d.task.game_id.clone())),
            Page::Friends if self.social.open.is_some() => self.visit_action(n),
            Page::Friends => self.person_action(n),
            Page::Settings => {
                self.setting_rows().into_iter().nth(n).map_or(Action::None, |r| r.action)
            }
        }
    }

    pub fn tabs(&self) -> Vec<Tab> {
        match &self.detail {
            Some(d) if d.item.is_none() => vec![Tab::About, Tab::Achievements, Tab::Options],
            Some(_) => Vec::new(),
            None => self.visit_tabs(),
        }
    }

    /// Buttons above the body.
    pub fn bar(&self) -> Vec<Button> {
        let b = |label: &str, action| Button { label: label.into(), action, primary: false };
        let p = |label: &str, action| Button { label: label.into(), action, primary: true };
        if let Some(d) = &self.detail {
            let id = || d.id.clone();
            if let Some(item) = &d.item {
                let mut bar = Vec::new();
                if item.coming_soon {
                    bar.push(b("Coming soon", Action::None));
                } else {
                    let label = match &item.price {
                        Some(p) if p.free => "Get for free".to_owned(),
                        Some(p) => format!("Buy for {}", p.final_price),
                        None => "Buy".into(),
                    };
                    bar.push(p(&label, Action::Buy(item.clone())));
                }
                let wished = self.wished(&d.id);
                let label = if wished { "♥ On your wishlist" } else { "♥ Add to wishlist" };
                bar.push(b(label, Action::Wish(id(), !wished)));
                return bar;
            }
            let mut bar = Vec::new();
            if self.in_queue(&d.id) {
                bar.push(p("↓ Show download", Action::Go(Page::Downloads)));
            }
            match self.installed(&d.id) {
                Some(i) => {
                    if !self.in_queue(&d.id) {
                        bar.push(p("▶ Play", Action::Play(id(), 0)));
                        if i.update_available.is_some() {
                            bar.push(b("↑ Update", Action::Enqueue(id(), Job::Update)));
                        }
                    }
                    bar.push(b("Manage ▾", Action::Manage(id())));
                }
                None if !self.in_queue(&d.id) => {
                    bar.push(p("↓ Install", Action::InstallDialog(id())));
                }
                None => {}
            }
            return bar;
        }
        match self.page {
            Page::Library => vec![
                b("", Action::Search),
                b(&format!("{} ▾", self.filter.label()), Action::PickFilter),
                b(&format!("Sort: {} ▾", self.sort.label()), Action::PickSort),
                b(if self.settings.list_view { "Grid" } else { "List" }, Action::ToggleView),
            ],
            Page::Store => {
                let mut bar = vec![
                    b("", Action::Search),
                    b(&format!("{} ▾", self.store_sort()), Action::PickStoreSort),
                ];
                if !cfg!(windows) {
                    let linux = self.store.query.linux_only;
                    let label = if linux { "Linux only" } else { "All systems" };
                    bar.push(b(label, Action::StoreLinux));
                }
                bar
            }
            Page::Downloads => vec![b("Check for updates", Action::CheckUpdates)],
            Page::Friends if self.social.open.is_some() => self.visit_bar(),
            Page::Friends => self.friends_bar(),
            Page::Wishlist => vec![b("Refresh", Action::Refresh)],
            Page::Settings => Vec::new(),
        }
    }

    fn store_sort(&self) -> &'static str {
        match self.store.query.sort {
            StoreSort::Trending if !self.store.query.search.is_empty() => "Best match",
            sort => sort.label(),
        }
    }

    fn has_search(&self) -> bool {
        self.detail.is_none() && matches!(self.page, Page::Library | Page::Store)
    }

    // Settings ------------------------------------------------------------------

    pub fn setting_rows(&self) -> Vec<Row> {
        let s = &self.settings;
        let mut rows = Vec::new();
        let mut section = None;
        let mut row = |head: &'static str, label: &str, value: String, help, action| {
            if cfg!(windows) && NOT_ON_WINDOWS.contains(&label) {
                return;
            }
            let first = section != Some(head);
            section = Some(head);
            rows.push(Row {
                section: first.then_some(head),
                label: label.into(),
                value,
                help,
                action,
            });
        };
        macro_rules! toggle {
            ($head:expr, $label:expr, $field:ident, $help:expr) => {
                row(
                    $head,
                    $label,
                    on_off(s.$field),
                    $help,
                    Action::Set(
                        Apply::Settings(|s, _| {
                            s.$field = !s.$field;
                            Ok(())
                        }),
                        String::new(),
                    ),
                )
            };
        }
        let languages = || {
            LANGUAGES.iter().map(|(c, n)| ((*n).to_owned(), (*c).to_owned())).collect::<Vec<_>>()
        };

        match &self.user {
            Some(u) => row(
                "Account",
                "GOG account",
                u.name.clone(),
                "Sign out. Installed games stay on this computer.",
                Action::AskLogout,
            ),
            None => {
                row(
                    "Account",
                    "Sign in to GOG",
                    "Opens GOG's own page".into(),
                    "gogtty never sees your password, only a login token.",
                    Action::Login,
                );
                row(
                    "Account",
                    "Sign in on another device",
                    String::new(),
                    "Shows a QR code. For remote shells or if the window does not work.",
                    Action::LoginPaste,
                );
            }
        }

        row(
            "Games",
            "Install folder",
            s.library.display().to_string(),
            "New games go here. You can choose another folder for every game.",
            Action::Ask {
                title: "Install folder".into(),
                hint: FOLDER_HINT.into(),
                value: s.library.display().to_string(),
                apply: Apply::Settings(|s, v| {
                    s.library = folder(v)?;
                    Ok(())
                }),
            },
        );
        row(
            "Games",
            "Game language",
            language_name(&s.game_language).into(),
            "Used for new installations if the game offers it.",
            Action::Choose(
                "Game language".into(),
                languages(),
                s.game_language.clone(),
                Apply::Settings(|s, v| {
                    s.game_language = v.into();
                    Ok(())
                }),
            ),
        );
        toggle!(
            "Games",
            "Prefer Linux versions",
            prefer_linux,
            "Suggest the native build if there is one."
        );
        toggle!(
            "Games",
            "Check for updates at start",
            check_updates,
            "Looks for new builds of installed games."
        );
        toggle!(
            "Games",
            "Sync cloud saves",
            cloud_saves,
            "Before and after playing. Replaced local files are backed up."
        );
        toggle!(
            "Games",
            "Achievements and playtime",
            galaxy,
            "Shared with GOG. Runs comet next to games for Windows."
        );
        toggle!(
            "Games",
            "Show what I play",
            status,
            "Your friends on GOG see you online with the game while it runs."
        );
        row(
            "Games",
            "Parallel downloads",
            s.connections.to_string(),
            "Connections per download. More can be faster, or annoy your router.",
            Action::Choose(
                "Parallel downloads".into(),
                ["2", "4", "8", "12", "16"].map(|n| (n.into(), n.into())).to_vec(),
                s.connections.to_string(),
                Apply::Settings(|s, v| {
                    s.connections = v.parse().map_err(|_| "Not a number")?;
                    Ok(())
                }),
            ),
        );

        toggle!(
            "Screen",
            "gamescope on the desktop",
            desktop_gamescope,
            "On a console, games always run in gamescope."
        );
        let mut outputs = vec![("Largest monitor".to_owned(), String::new())];
        outputs.extend(
            self.outputs
                .iter()
                .map(|o| (format!("{} ({}x{})", o.name, o.width, o.height), o.name.clone())),
        );
        row(
            "Screen",
            "Monitor on a console",
            if s.output.is_empty() { "Largest monitor".into() } else { s.output.clone() },
            "Where games and GOG pages appear when no desktop is running.",
            Action::Choose(
                "Monitor on a console".into(),
                outputs,
                s.output.clone(),
                Apply::Settings(|s, v| {
                    s.output = v.into();
                    Ok(())
                }),
            ),
        );
        row(
            "Screen",
            "Refresh rate",
            if s.refresh == 0 { "Monitor maximum".into() } else { format!("{} Hz", s.refresh) },
            "For games on a console. The frame rate is set for every game in its options.",
            Action::Ask {
                title: "Refresh rate".into(),
                hint: "In Hz, 0 means the highest rate of the monitor".into(),
                value: s.refresh.to_string(),
                apply: Apply::Settings(|s, v| {
                    let n = v.trim().parse().ok().filter(|n| *n == 0 || (20..=1000).contains(n));
                    s.refresh = n.ok_or("Enter 0 or a value from 20 to 1000")?;
                    Ok(())
                }),
            },
        );
        toggle!("Screen", "Adaptive sync", adaptive_sync, "For gamescope on a console.");
        row(
            "Screen",
            "gamescope arguments",
            s.gamescope_args.clone(),
            "Added to every gamescope command.",
            Action::Ask {
                title: "gamescope arguments".into(),
                hint: "For example: --hdr-enabled -F fsr".into(),
                value: s.gamescope_args.clone(),
                apply: Apply::Settings(|s, v| {
                    gog_run::launch::split_words(v, "").map_err(|_| "Unbalanced quotes")?;
                    s.gamescope_args = v.trim().into();
                    Ok(())
                }),
            },
        );
        toggle!("Screen", "Pictures", images, "Covers and screenshots.");
        row(
            "Mouse",
            "Speed in games",
            percent(s.mouse_games),
            "Games can have their own value. On a desktop, other values than 100% use gamescope.",
            Action::Choose(
                "Speed in games".into(),
                percents(),
                s.mouse_games.to_string(),
                Apply::Settings(|s, v| {
                    s.mouse_games = v.parse().map_err(|_| "Not a number")?;
                    Ok(())
                }),
            ),
        );
        row(
            "Mouse",
            "Speed in gogtty",
            percent(s.mouse_ui),
            "On a console, also for GOG pages. On a desktop, the desktop's own setting counts.",
            Action::Choose(
                "Speed in gogtty".into(),
                percents(),
                s.mouse_ui.to_string(),
                Apply::Settings(|s, v| {
                    s.mouse_ui = v.parse().map_err(|_| "Not a number")?;
                    Ok(())
                }),
            ),
        );

        for (tool, version) in &self.tools.versions {
            let value = match (&self.tools.busy, version) {
                (Some((t, done, total)), _) if t == tool => {
                    format!("{} of {}", human_size(*done), human_size(*total))
                }
                (_, Some(v)) => v.clone(),
                (_, None) => format!("Not installed, {}", tool.purpose()),
            };
            row(
                "Tools",
                tool.label(),
                value,
                "Installs or updates it in your data folder. No root needed.",
                Action::Tool(*tool),
            );
        }

        row(
            "Store",
            "Language of descriptions",
            language_name(&s.store_language).into(),
            "Falls back to English where GOG has no translation.",
            Action::Choose(
                "Language of descriptions".into(),
                languages(),
                s.store_language.clone(),
                Apply::Settings(|s, v| {
                    s.store_language = v.into();
                    Ok(())
                }),
            ),
        );
        row(
            "About",
            "Setup assistant",
            String::new(),
            "Go through the first steps again.",
            Action::Setup(0),
        );
        row(
            "About",
            "About gogtty",
            env!("CARGO_PKG_VERSION").into(),
            "Licence and credits.",
            Action::About,
        );
        rows
    }

    /// Where games are expected to appear.
    fn monitor(&self) -> Option<&Output> {
        let wanted = if self.session.is_tty() { self.settings.output.as_str() } else { "" };
        let chosen = display::choose(&self.outputs, wanted)?;
        self.outputs.iter().find(|o| o.name == chosen.name)
    }

    fn top_rate(&self, monitor: &Output) -> u32 {
        monitor.limit(self.session.is_tty(), self.settings.refresh)
    }

    pub fn option_rows(&self, id: &str) -> Vec<Row> {
        let o = self.options.get(id).cloned().unwrap_or_default();
        let row = |label: &str, value: String, help, action| Row {
            section: None,
            label: label.into(),
            value: if value.is_empty() { "None".into() } else { value },
            help,
            action,
        };
        let ask = |title: &str, hint: &str, value: &str, apply| Action::Ask {
            title: title.into(),
            hint: hint.into(),
            value: value.into(),
            apply: Apply::Options(id.into(), apply),
        };
        let choice = |title: &str, now: Option<bool>, apply| {
            let now = now.map_or("", |v| if v { "on" } else { "off" });
            let options = [("Use general setting", ""), ("On", "on"), ("Off", "off")];
            let options = options.map(|(l, v)| (l.into(), v.into())).to_vec();
            Action::Choose(title.into(), options, now.into(), Apply::Options(id.into(), apply))
        };
        let monitor = self.monitor();
        let best = |text: Option<String>| match text {
            Some(t) => format!("Monitor maximum ({t})"),
            None => "Monitor maximum".into(),
        };
        let best_fps =
            best(monitor.map(|m| self.top_rate(m)).filter(|r| *r > 0).map(|r| r.to_string()));
        let best_size = best(monitor.map(|m| format!("{}x{}", m.width, m.height)));
        let fps = |n: u32| if n == 0 { "No limit".into() } else { n.to_string() };
        let size = |(w, h): (u32, u32)| format!("{w}x{h}");
        let mut rates = vec![(best_fps.clone(), String::new()), (fps(0), "0".into())];
        rates.extend(
            [30, 40, 48, 60, 72, 75, 90, 100, 120, 144, 165, 180, 240, 360]
                .map(|n| (n.to_string(), n.to_string())),
        );
        let mut sizes = vec![(best_size.clone(), String::new())];
        sizes.extend(
            monitor
                .iter()
                .flat_map(|m| m.sizes.iter().filter(|s| **s != (m.width, m.height)))
                .map(|s| (size(*s), size(*s))),
        );
        let general = format!("Use general setting ({})", percent(self.settings.mouse_games));
        let mut speeds = vec![(general.clone(), String::new())];
        speeds.extend(percents());
        let mut rows = vec![
            row(
                "Frame rate limit",
                o.fps.map_or(best_fps, fps),
                "Windows games: Direct3D 8 to 12. Linux games need MangoHud for it.",
                Action::Choose(
                    "Frame rate limit".into(),
                    rates,
                    o.fps.map(|n| n.to_string()).unwrap_or_default(),
                    Apply::Options(id.into(), |o, v| {
                        o.fps = v.parse().ok();
                        Ok(())
                    }),
                ),
            ),
            row(
                "Resolution",
                o.resolution.map_or(best_size, size),
                "Lower ones are scaled up by gamescope, also on a desktop.",
                Action::Choose(
                    "Resolution".into(),
                    sizes,
                    o.resolution.map(size).unwrap_or_default(),
                    Apply::Options(id.into(), |o, v| {
                        o.resolution = v
                            .split_once('x')
                            .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
                        Ok(())
                    }),
                ),
            ),
            row(
                "Mouse speed",
                o.mouse.map_or(general, percent),
                "On a desktop, other values than 100% use gamescope.",
                Action::Choose(
                    "Mouse speed".into(),
                    speeds,
                    o.mouse.map(|n| n.to_string()).unwrap_or_default(),
                    Apply::Options(id.into(), |o, v| {
                        o.mouse = v.parse().ok();
                        Ok(())
                    }),
                ),
            ),
            row(
                "Arguments",
                o.arguments.clone(),
                "Added to the game's command line.",
                ask("Arguments", "For example: -windowed -skipintro", &o.arguments, |o, v| {
                    gog_run::launch::split_words(v, "").map_err(|_| "Unbalanced quotes")?;
                    o.arguments = v.trim().into();
                    Ok(())
                }),
            ),
            row(
                "Environment",
                o.environment.clone(),
                "Variables for the game.",
                ask(
                    "Environment",
                    if cfg!(windows) {
                        "NAME=value, separated by spaces"
                    } else {
                        "NAME=value, separated by spaces: PROTON_ENABLE_WAYLAND=1"
                    },
                    &o.environment,
                    |o, v| {
                        let words = gog_run::launch::split_words(v, "");
                        let words = words.map_err(|_| "Unbalanced quotes")?;
                        if words.iter().any(|w| w.find('=').is_none_or(|at| at == 0)) {
                            return Err("Every entry has to look like NAME=value");
                        }
                        o.environment = v.trim().into();
                        Ok(())
                    },
                ),
            ),
            row(
                "Wrapper",
                o.wrapper.clone(),
                "Command in front of the game.",
                ask("Wrapper", WRAPPER_HINT, &o.wrapper, |o, v| {
                    gog_run::launch::split_words(v, "").map_err(|_| "Unbalanced quotes")?;
                    o.wrapper = v.trim().into();
                    Ok(())
                }),
            ),
            row(
                "gamescope on the desktop",
                follow(o.gamescope),
                "On a console, games always run in gamescope.",
                choice("gamescope on the desktop", o.gamescope, |o, v| {
                    o.gamescope = three_way(v);
                    Ok(())
                }),
            ),
            row(
                "MangoHud",
                on_off(o.mangohud),
                "Shows frame rate and temperatures.",
                Action::Set(
                    Apply::Options(id.into(), |o, _| {
                        o.mangohud = !o.mangohud;
                        Ok(())
                    }),
                    String::new(),
                ),
            ),
            row(
                "Cloud saves",
                follow(o.cloud_saves),
                if cfg!(windows) {
                    "Not every game has them."
                } else {
                    "Only Windows versions have cloud saves."
                },
                choice("Cloud saves", o.cloud_saves, |o, v| {
                    o.cloud_saves = three_way(v);
                    Ok(())
                }),
            ),
        ];
        rows.retain(|r| !cfg!(windows) || !NOT_ON_WINDOWS.contains(&r.label.as_str()));
        rows
    }

    fn apply(&mut self, apply: &Apply, value: &str) -> Result<(), &'static str> {
        match apply {
            Apply::Settings(f) => {
                let store = self.settings.store_language.clone();
                f(&mut self.settings, value)?;
                self.send(Request::SetSettings(Box::new(self.settings.clone())));
                if store != self.settings.store_language {
                    self.details.clear();
                }
            }
            Apply::Options(id, f) => {
                let options = self.options.entry(id.clone()).or_default();
                f(options, value)?;
                let options = options.clone();
                self.send(Request::SetOptions(id.clone(), options));
            }
            Apply::InstallFolder => {
                let path = folder(value)?;
                if let Some(Overlay::Install(d)) = self.overlays.last_mut() {
                    d.library = path;
                }
                self.install_info();
            }
            Apply::LoginCode => {
                let code = gog_core::auth::code_from_redirect(value.trim())
                    .ok_or("This is not the address GOG shows after signing in")?;
                self.send(Request::LoginCode(code));
            }
            Apply::AddFriend => self.find_user(value)?,
        }
        Ok(())
    }

    // Events from the backend -----------------------------------------------------

    pub fn on_event(&mut self, event: Event) {
        match event {
            Event::Library(l) => {
                self.library = l;
                self.clamp();
            }
            Event::User(user) => {
                if user.is_none() {
                    self.wishlist = Load::Idle;
                    self.social = Social::default();
                    self.achievements.clear();
                }
                self.user = user;
            }
            Event::Phone(url) => {
                if let Some(r) = self.remote_login() {
                    r.phone = url;
                }
            }
            Event::PhoneDone => {
                self.overlays.retain(|o| !matches!(o, Overlay::Prompt { remote: Some(_), .. }));
            }
            Event::Store(query, page) => {
                if query != self.store.query {
                    return;
                }
                self.store.loading = false;
                match page {
                    Ok(p) => {
                        if query.page <= 1 {
                            self.store.items.clear();
                        }
                        let known: HashSet<String> =
                            self.store.items.iter().map(|i| i.id.clone()).collect();
                        self.store
                            .items
                            .extend(p.items.into_iter().filter(|i| !known.contains(&i.id)));
                        self.store.total = p.total;
                        self.store.pages = p.pages;
                        self.store.error = None;
                    }
                    Err(e) => self.store.error = Some(e),
                }
                self.clamp();
            }
            Event::Wishlist(list) => {
                self.wishlist = list.into();
                self.clamp();
            }
            Event::Details(id, d) => {
                self.details.insert(id, (*d).into());
            }
            Event::Times(id, t) => {
                // An old answer is better than an error.
                if t.is_ok() || !matches!(self.times.get(&id), Some(Load::Ready(_))) {
                    self.times.insert(id, t.into());
                }
            }
            Event::Open(item) => {
                if self.game(&item.id).is_some() || self.installed(&item.id).is_some() {
                    self.open(item.id);
                } else {
                    self.open_item(*item);
                }
            }
            Event::Achievements(id, list) => {
                self.achievements.insert(id, list.into());
            }
            Event::Circle(circle) => self.on_circle(circle),
            Event::Presence(online) => self.on_presence(online),
            Event::Rooms(rooms) => self.on_rooms(rooms),
            Event::Profile(name, p) => self.on_profile(&name, *p),
            Event::FriendGames(id, games) => self.on_friend_games(id, games),
            Event::Website(signed_in) => self.on_website(signed_in),
            Event::Messages { friend, older, answer } => self.on_messages(&friend, older, answer),
            Event::Said { friend, room, answer } => self.on_said(friend, room, answer),
            Event::Live(live) => self.on_live(live),
            Event::News(news) => self.on_news(news),
            Event::Image(key, w, h, picture) => self.images.insert(key, w, h, picture),
            Event::InstallInfo(id, platform, language, info) => {
                for o in &mut self.overlays {
                    if let Overlay::Install(d) = o
                        && (&d.id, d.platform, &d.language) == (&id, platform, &language)
                    {
                        d.info = info.clone().into();
                    }
                }
            }
            Event::Downloads(list) => {
                self.downloads = list;
                self.clamp();
            }
            Event::PlayTasks(id, names) => {
                let items = names
                    .into_iter()
                    .enumerate()
                    .map(|(n, name)| (name, Action::Play(id.clone(), n)))
                    .collect();
                self.overlays.push(menu("Start options", self.title(&id), items));
            }
            Event::Activity(a) => self.activity = a,
            Event::SaveConflict(id, files) => {
                let mut text = format!(
                    "{}: saves were changed here and in the cloud since the last sync. \
                     The version you do not keep is backed up if it is on this computer.\n",
                    self.title(&id)
                );
                for f in files.iter().take(6) {
                    text.push_str(&format!("\n• {f}"));
                }
                if files.len() > 6 {
                    text.push_str(&format!("\n• and {} more", files.len() - 6));
                }
                let keep = |label: &str, d| (label.to_owned(), Action::SyncSaves(id.clone(), d));
                let items = vec![
                    keep("Keep the saves on this computer", Direction::KeepLocal),
                    keep("Keep the saves from the cloud", Direction::KeepCloud),
                    ("Play without syncing".into(), Action::PlayUnsynced(id.clone())),
                    ("Decide later".into(), Action::Close),
                ];
                self.overlays.push(menu("Which saves do you want?", text, items));
            }
            Event::ToolsMissing(id) => {
                let text = format!(
                    "{} is a Windows game. gogtty needs GE-Proton and umu-launcher to run it. \
                     This is a one-time download of about 600 MB.",
                    self.title(&id)
                );
                let items = vec![
                    ("Download now".into(), Action::MissingTools),
                    ("Not now".into(), Action::Close),
                ];
                self.overlays.push(menu("Proton is missing", text, items));
            }
            Event::Options(id, o) => {
                self.options.insert(id, o);
            }
            Event::Tools(t) => self.tools = t,
            Event::Log(title, body) => {
                let body = if body.trim().is_empty() { "No log yet.".into() } else { body };
                // Start at the end, that is where problems are.
                self.overlays.push(Overlay::Text { title, body, scroll: usize::MAX });
            }
            Event::Toast(level, text) => self.toast(level, text),
            Event::Suspend(ack) => {
                self.social.away = true;
                self.terminal.suspend = Some(ack);
            }
            Event::Resume => {
                self.social.away = false;
                self.terminal.resume = true;
                self.see();
            }
        }
    }

    fn remote_login(&mut self) -> Option<&mut RemoteLogin> {
        self.overlays.iter_mut().find_map(|o| match o {
            Overlay::Prompt { remote, .. } => remote.as_mut(),
            _ => None,
        })
    }

    /// Take the page for phones away as soon as its dialog is gone, no matter
    /// how it was closed. The clock of the chat works the same way.
    pub fn tidy(&mut self) {
        self.start_poll();
        if self.phone && self.remote_login().is_none() {
            self.phone = false;
            self.send(Request::Phone(false));
        }
    }

    fn clamp(&mut self) {
        let len = self.body_len();
        let view = self.view_mut();
        view.item = view.item.min(len.saturating_sub(1));
    }

    /// Next moment at which something changes without an event.
    pub fn deadline(&self) -> Option<Instant> {
        let toasts = self.toasts.iter().map(|t| t.until);
        toasts.chain(self.store.due).chain(self.poll_due()).min()
    }

    pub fn on_tick(&mut self) {
        let now = Instant::now();
        self.toasts.retain(|t| t.until > now);
        if self.store.due.is_some_and(|d| d <= now) {
            self.search_store();
        }
        self.poll(now);
    }

    // Store -----------------------------------------------------------------------

    fn load_store(&mut self) {
        self.store.due = None;
        self.store.query.page = 1;
        self.store.loading = true;
        self.store.error = None;
        self.pages[Page::Store as usize].item = 0;
        self.pages[Page::Store as usize].scroll = 0;
        self.send(Request::Store(self.store.query.clone()));
    }

    fn search_store(&mut self) {
        self.store.due = None;
        let text = self.store.search.text().trim().to_owned();
        if text != self.store.query.search {
            self.store.query.search = text;
            self.load_store();
        }
    }

    fn load_more(&mut self) {
        if self.page == Page::Store
            && self.detail.is_none()
            && !self.store.loading
            && self.store.error.is_none()
            && self.store.query.page < self.store.pages
            && self.view().item + self.columns * 3 >= self.store.items.len()
        {
            self.store.query.page += 1;
            self.store.loading = true;
            self.send(Request::Store(self.store.query.clone()));
        }
    }

    // Navigation --------------------------------------------------------------------

    fn enter_page(&mut self, page: Page) {
        self.page = page;
        self.detail = None;
        self.trail.clear();
        self.all_friends();
        self.typing = false;
        if page == Page::Settings {
            self.outputs = display::outputs();
        }
        match page {
            Page::Store if self.store.items.is_empty() && !self.store.loading => self.load_store(),
            Page::Wishlist if self.user.is_some() && !matches!(self.wishlist, Load::Ready(_)) => {
                self.wishlist = Load::Loading;
                self.send(Request::Wishlist);
            }
            Page::Friends => self.load_friends(),
            _ => {}
        }
        self.clamp();
    }

    fn open(&mut self, id: String) {
        let owned = self.game(&id).cloned();
        let found = self
            .store
            .items
            .iter()
            .chain(self.wishlist.ready().into_iter().flatten())
            .find(|i| i.id == id)
            .cloned();
        let (title, cover) = match (owned, self.installed(&id), found) {
            (Some(g), _, _) => (g.title, ImageKey::Cover(id.clone(), g.cover)),
            (None, Some(i), _) => (i.title.clone(), ImageKey::Cover(id.clone(), None)),
            (None, None, Some(i)) => return self.open_item(i),
            _ => return,
        };
        self.open_page(id, title, cover, None);
    }

    fn open_item(&mut self, i: StoreItem) {
        let cover = i.cover.clone().map_or(ImageKey::Cover(i.id.clone(), None), ImageKey::Url);
        self.open_page(i.id.clone(), i.title.clone(), cover, Some(i));
    }

    fn open_page(&mut self, id: String, title: String, cover: ImageKey, item: Option<StoreItem>) {
        if self.detail.as_ref().is_some_and(|d| d.id == id) {
            return;
        }
        if !matches!(self.times.get(&id), Some(Load::Ready(_))) {
            self.times.insert(id.clone(), Load::Loading);
        }
        if !matches!(self.details.get(&id), Some(Load::Ready(_) | Load::Loading)) {
            self.details.insert(id.clone(), Load::Loading);
            self.send(Request::Details(id.clone()));
        }
        if item.is_none() {
            self.send(Request::Options(id.clone()));
        } else if self.user.is_some() && matches!(self.wishlist, Load::Idle) {
            self.wishlist = Load::Loading;
            self.send(Request::Wishlist);
        }
        self.typing = false;
        let view = View { zone: Zone::Bar, ..View::default() };
        let before = self.detail.replace(Detail { id, title, cover, item, tab: Tab::About, view });
        self.trail.extend(before);
    }

    fn set_tab(&mut self, n: usize) {
        let Some(tab) = self.tabs().get(n).copied() else { return };
        let signed_in = self.user.is_some();
        let Some(d) = &mut self.detail else { return self.set_visit_tab(n) };
        d.tab = tab;
        d.view.scroll = 0;
        d.view.item = 0;
        d.view.link = None;
        let id = d.id.clone();
        if tab == Tab::Achievements
            && signed_in
            && !matches!(self.achievements.get(&id), Some(Load::Ready(_) | Load::Loading))
        {
            self.achievements.insert(id.clone(), Load::Loading);
            self.send(Request::Achievements(id));
        }
    }

    /// Choose the order of the list on the screen, if there is a choice.
    pub fn sort_action(&self) -> Action {
        let open = self.social.open.as_ref();
        match self.page {
            _ if self.detail.is_some() => Action::None,
            Page::Library => Action::PickSort,
            Page::Store => Action::PickStoreSort,
            Page::Friends if open.is_some_and(|v| v.tab == Tab::Games) => Action::PickGameSort,
            _ => Action::None,
        }
    }

    pub fn tab_index(&self) -> usize {
        let tab = match (&self.detail, &self.social.open) {
            (Some(d), _) => Some(d.tab),
            (None, visit) => visit.as_ref().map(|v| v.tab),
        };
        self.tabs().iter().position(|t| Some(*t) == tab).unwrap_or(0)
    }

    /// Whether the body is a text to scroll through.
    fn is_text(&self) -> bool {
        match (&self.detail, &self.social.open) {
            (Some(_), _) => self.body_len() == 0,
            (None, visit) => visit.as_ref().is_some_and(|v| v.tab == Tab::Profile),
        }
    }

    fn step(&mut self, code: KeyCode) {
        let len = self.body_len();
        let bar = self.bar().len();
        let tabs = self.tabs().len();
        let tab = self.tab_index();
        let columns = if self.is_grid() { self.columns.max(1) } else { 1 };
        let jump = self.page_rows.max(1) * columns;
        let text = self.is_text();
        let chat = self.chatting().is_some();
        let scroll_max = self.scroll_max;
        // The next link in a direction, if it is on the screen.
        let (scroll, link) = (self.view().scroll, self.view().link);
        let seen = |n: &usize| {
            self.links.get(*n).is_some_and(|(line, _)| (scroll..=scroll + jump).contains(line))
        };
        let next_link = link.map(|n| n + 1).filter(seen);
        let last_link = link.and_then(|n| n.checked_sub(1)).filter(seen);
        let links = !self.links.is_empty();
        let page = Page::ALL.iter().position(|p| *p == self.page).unwrap_or(0);
        let v = self.view_mut();
        let last = len.saturating_sub(1);
        let above = if tabs > 0 {
            Zone::Tabs
        } else if bar > 0 {
            Zone::Bar
        } else {
            Zone::Body
        };
        match (v.zone, code) {
            (Zone::Side, KeyCode::Up) if page > 0 => self.side(page - 1),
            (Zone::Side, KeyCode::Down) if page + 1 < Page::ALL.len() => self.side(page + 1),
            (Zone::Side, KeyCode::Right) => {
                v.zone = if bar > 0 && len == 0 { Zone::Bar } else { Zone::Body }
            }

            (Zone::Bar, KeyCode::Left) if v.bar > 0 => v.bar -= 1,
            (Zone::Bar | Zone::Body, KeyCode::Left)
                if v.zone == Zone::Bar || v.item.is_multiple_of(columns) =>
            {
                v.zone = Zone::Side;
            }
            (Zone::Bar, KeyCode::Right) if v.bar + 1 < bar => v.bar += 1,
            (Zone::Bar, KeyCode::Down) if tabs > 0 => v.zone = Zone::Tabs,
            (Zone::Bar, KeyCode::Down) if len > 0 || text => v.zone = Zone::Body,

            (Zone::Tabs, KeyCode::Left) if tab > 0 => self.set_tab(tab - 1),
            (Zone::Tabs, KeyCode::Left) => v.zone = Zone::Side,
            (Zone::Tabs, KeyCode::Right) => self.set_tab(tab + 1),
            (Zone::Tabs, KeyCode::Up) => v.zone = Zone::Bar,
            (Zone::Tabs, KeyCode::Down) if len > 0 || scroll_max > 0 || links || chat => {
                v.zone = Zone::Body
            }

            (Zone::Body, KeyCode::Up) if text && last_link.is_some() => v.link = last_link,
            (Zone::Body, KeyCode::Down) if text && next_link.is_some() => v.link = next_link,
            (Zone::Body, KeyCode::Up) if text => {
                if v.scroll == 0 {
                    v.zone = above;
                }
                v.scroll = v.scroll.saturating_sub(1);
            }
            (Zone::Body, KeyCode::Down) if text => v.scroll = (v.scroll + 1).min(scroll_max),
            (Zone::Body, KeyCode::PageUp) if text => v.scroll = v.scroll.saturating_sub(jump),
            (Zone::Body, KeyCode::PageDown) if text => v.scroll = (v.scroll + jump).min(scroll_max),
            (Zone::Body, KeyCode::Home) if text => v.scroll = 0,
            (Zone::Body, KeyCode::End) if text => v.scroll = scroll_max,

            (Zone::Body, KeyCode::Up) if v.item < columns => v.zone = above,
            (Zone::Body, KeyCode::Up) => v.item -= columns,
            (Zone::Body, KeyCode::Down) if v.item + columns <= last => v.item += columns,
            // Reach a last row that is shorter than the current column.
            (Zone::Body, KeyCode::Down) if v.item / columns < last / columns => v.item = last,
            (Zone::Body, KeyCode::Left) => v.item -= 1,
            (Zone::Body, KeyCode::Right) if columns > 1 && v.item < last => v.item += 1,
            (Zone::Body, KeyCode::PageUp) => v.item = v.item.saturating_sub(jump),
            (Zone::Body, KeyCode::PageDown) => v.item = (v.item + jump).min(last),
            (Zone::Body, KeyCode::Home) => v.item = 0,
            (Zone::Body, KeyCode::End) => v.item = last,
            _ => {}
        }
        self.load_more();
    }

    /// Change the page and keep the focus in the sidebar.
    fn side(&mut self, page: usize) {
        self.enter_page(Page::ALL[page]);
        self.view_mut().zone = Zone::Side;
    }

    fn back(&mut self) {
        if self.detail.is_some() {
            self.detail = self.trail.pop();
            self.clamp();
        } else if self.social.open.is_some() {
            self.leave_visit();
        } else if self.has_search() && !self.search_input().text().is_empty() {
            self.search_input().clear();
            self.searched(true);
        } else if self.view().zone == Zone::Side {
            self.act(Action::AskQuit);
        } else {
            self.view_mut().zone = Zone::Side;
        }
    }

    fn search_input(&mut self) -> &mut Input {
        if self.page == Page::Store { &mut self.store.search } else { &mut self.search }
    }

    /// The search text changed.
    fn searched(&mut self, now: bool) {
        if self.page != Page::Store {
            let v = &mut self.pages[Page::Library as usize];
            v.item = 0;
            v.scroll = 0;
        } else if now {
            self.search_store();
        } else {
            self.store.due = Some(Instant::now() + Duration::from_millis(450));
        }
    }

    // Input ---------------------------------------------------------------------------

    pub fn on_paste(&mut self, text: &str) {
        if let Some(Overlay::Prompt { input, .. }) = self.overlays.last_mut() {
            input.insert(text);
        } else if self.typing {
            self.search_input().insert(text);
            self.searched(false);
        } else if self.writing()
            && let Some(input) = self.chat_input()
        {
            input.insert(&text.trim_end().replace(['\r', '\n', '\t'], " "));
        }
    }

    pub fn on_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if !self.overlays.is_empty() {
            return self.overlay_key(&key);
        }
        if self.typing {
            match key.code {
                KeyCode::Enter | KeyCode::Down | KeyCode::Tab => {
                    self.typing = false;
                    self.searched(true);
                    self.view_mut().zone = if self.body_len() > 0 { Zone::Body } else { Zone::Bar };
                }
                KeyCode::Esc => {
                    self.typing = false;
                    if !self.search_input().text().is_empty() {
                        self.search_input().clear();
                        self.searched(true);
                    }
                }
                _ => {
                    let before = self.search_input().text().to_owned();
                    self.search_input().key(&key);
                    if self.search_input().text() != before {
                        self.searched(false);
                    }
                }
            }
            return;
        }
        if self.writing() {
            return self.chat_key(&key);
        }
        match key.code {
            KeyCode::Enter => {
                let action = {
                    let v = self.view();
                    match v.zone {
                        Zone::Side | Zone::Tabs => {
                            self.view_mut().zone = Zone::Body;
                            Action::None
                        }
                        Zone::Bar => {
                            let bar = v.bar;
                            self.bar().into_iter().nth(bar).map_or(Action::None, |b| b.action)
                        }
                        Zone::Body => self.item_action(v.item),
                    }
                };
                self.act(action);
            }
            KeyCode::Esc | KeyCode::Backspace => self.back(),
            KeyCode::Char('/') | KeyCode::F(3) => self.act(Action::Search),
            KeyCode::Char('f') if ctrl => self.act(Action::Search),
            KeyCode::Char('q') => self.act(Action::AskQuit),
            KeyCode::Char('?') | KeyCode::F(1) => self.act(Action::Help),
            KeyCode::Char('r') | KeyCode::F(5) => self.act(Action::Refresh),
            KeyCode::Char('s') if !ctrl => self.act(self.sort_action()),
            KeyCode::Char('m') => {
                if let Some(id) = self.selected_game() {
                    self.act(Action::Manage(id));
                }
            }
            KeyCode::Char(c @ '1'..='6') => {
                self.act(Action::Go(Page::ALL[c as usize - '1' as usize]));
            }
            KeyCode::Tab => {
                let n = Page::ALL.iter().position(|p| *p == self.page).unwrap_or(0);
                self.act(Action::Go(Page::ALL[(n + 1) % Page::ALL.len()]));
            }
            KeyCode::BackTab => {
                let n = Page::ALL.iter().position(|p| *p == self.page).unwrap_or(0);
                self.act(Action::Go(Page::ALL[(n + Page::ALL.len() - 1) % Page::ALL.len()]));
            }
            code => self.step(code),
        }
    }

    fn selected_game(&self) -> Option<String> {
        match (&self.detail, self.page) {
            (Some(d), _) => Some(d.id.clone()),
            (None, Page::Library) => self.shown_games().get(self.view().item).map(|g| g.id.clone()),
            _ => None,
        }
    }

    /// Number of entries in the overlay that the arrow keys walk through.
    fn overlay_len(&self) -> usize {
        match self.overlays.last() {
            Some(Overlay::Menu(m)) => m.items.len(),
            Some(Overlay::Install(_)) => 5,
            Some(Overlay::Setup { step, .. }) => self.setup_items(*step).len(),
            _ => 0,
        }
    }

    fn overlay_action(&self, n: usize) -> Action {
        match self.overlays.last() {
            Some(Overlay::Menu(m)) => m.items.get(n).map_or(Action::None, |i| i.1.clone()),
            Some(Overlay::Install(d)) => match n {
                0 => Action::InstallPlatform,
                // An empty code opens the list.
                1 => Action::InstallLanguage(String::new()),
                2 => Action::Ask {
                    title: "Install folder".into(),
                    hint: "The game gets its own directory in there".into(),
                    value: d.library.display().to_string(),
                    apply: Apply::InstallFolder,
                },
                3 => Action::InstallStart,
                _ => Action::Close,
            },
            Some(Overlay::Setup { step, .. }) => {
                self.setup_items(*step).into_iter().nth(n).map_or(Action::None, |i| i.1)
            }
            _ => Action::None,
        }
    }

    fn overlay_key(&mut self, key: &KeyEvent) {
        let len = self.overlay_len();
        let mut chosen = None;
        let mut submit = None;
        match self.overlays.last_mut() {
            Some(Overlay::Prompt { input, apply, remote, .. }) => match key.code {
                KeyCode::F(2) => {
                    if let Some(r) = remote {
                        r.by_hand = !r.by_hand;
                    }
                }
                KeyCode::Esc => {
                    self.overlays.pop();
                }
                KeyCode::Enter => submit = Some((apply.clone(), input.text().to_owned())),
                _ => {
                    input.key(key);
                }
            },
            Some(Overlay::Text { scroll, .. }) => match key.code {
                KeyCode::Up => *scroll = scroll.saturating_sub(1),
                KeyCode::Down => *scroll = scroll.saturating_add(1),
                KeyCode::PageUp => *scroll = scroll.saturating_sub(15),
                KeyCode::PageDown => *scroll = scroll.saturating_add(15),
                KeyCode::Home => *scroll = 0,
                KeyCode::End => *scroll = usize::MAX,
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => {
                    self.overlays.pop();
                }
                _ => {}
            },
            Some(o @ (Overlay::Menu(_) | Overlay::Install(_) | Overlay::Setup { .. })) => {
                let is_setup = matches!(o, Overlay::Setup { .. });
                let sel = match o {
                    Overlay::Menu(m) => &mut m.sel,
                    Overlay::Install(d) => &mut d.sel,
                    Overlay::Setup { sel, .. } => sel,
                    _ => return,
                };
                // The entries may have changed since the last key.
                *sel = (*sel).min(len.saturating_sub(1));
                match key.code {
                    KeyCode::Up | KeyCode::BackTab => *sel = (*sel + len.max(1) - 1) % len.max(1),
                    KeyCode::Down | KeyCode::Tab => *sel = (*sel + 1) % len.max(1),
                    KeyCode::Home => *sel = 0,
                    KeyCode::End => *sel = len.saturating_sub(1),
                    KeyCode::Enter => chosen = Some(*sel),
                    KeyCode::Esc if is_setup => self.setup_back(),
                    KeyCode::Esc => {
                        self.overlays.pop();
                    }
                    KeyCode::Char('q') if !is_setup => {
                        self.overlays.pop();
                    }
                    _ => {}
                }
            }
            None => {}
        }
        if let Some((apply, value)) = submit {
            self.submit(&apply, &value);
        }
        if let Some(n) = chosen {
            self.choose(n);
        }
    }

    fn submit(&mut self, apply: &Apply, value: &str) {
        let prompt = self.overlays.pop();
        if let Err(e) = self.apply(apply, value) {
            self.overlays.extend(prompt);
            self.toast(Level::Error, e);
        }
    }

    fn choose(&mut self, n: usize) {
        let action = self.overlay_action(n);
        // Menus are done once something is picked, dialogs stay open.
        if matches!(self.overlays.last(), Some(Overlay::Menu(_))) {
            self.overlays.pop();
            if matches!(action, Action::Close) {
                return;
            }
        }
        self.act(action);
    }

    fn setup_back(&mut self) {
        match self.overlays.last_mut() {
            Some(Overlay::Setup { step: 0, .. }) | None => self.act(Action::AskQuit),
            Some(Overlay::Setup { step, sel }) => {
                *step -= 1;
                *sel = 0;
            }
            _ => {}
        }
    }

    pub fn on_mouse(&mut self, mouse: &MouseEvent) {
        let at = |r: &Rect| r.contains((mouse.column, mouse.row).into());
        match mouse.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let code = if mouse.kind == MouseEventKind::ScrollUp {
                    KeyCode::Up
                } else {
                    KeyCode::Down
                };
                if !self.overlays.is_empty() {
                    let wheel = KeyEvent::new(code, KeyModifiers::NONE);
                    if !matches!(self.overlays.last(), Some(Overlay::Prompt { .. })) {
                        self.overlay_key(&wheel);
                    }
                    return;
                }
                if self.chatting().is_some() {
                    return self.chat_scroll(if code == KeyCode::Up { 3 } else { -3 });
                }
                // The wheel moves the content, never the focus out of it.
                let text = self.is_text();
                let columns = if self.is_grid() { self.columns } else { 1 };
                let top = if text { self.view().scroll == 0 } else { self.view().item < columns };
                if code == KeyCode::Up && top {
                    return;
                }
                self.view_mut().zone = Zone::Body;
                self.step(code);
            }
            MouseEventKind::Down(button @ (MouseButton::Left | MouseButton::Right)) => {
                let hit = self.hits.iter().rev().find(|(r, _)| at(r)).map(|(_, h)| h.clone());
                let Some(hit) = hit else {
                    // A click next to a menu closes it.
                    if matches!(self.overlays.last(), Some(Overlay::Menu(_) | Overlay::Text { .. }))
                    {
                        self.overlays.pop();
                    }
                    return;
                };
                self.click(hit, button == MouseButton::Right);
            }
            _ => {}
        }
    }

    fn click(&mut self, hit: Hit, right: bool) {
        match hit {
            Hit::Act(a) => self.act(*a),
            Hit::Overlay(n) => {
                match self.overlays.last_mut() {
                    Some(Overlay::Menu(m)) => m.sel = n,
                    Some(Overlay::Install(d)) => d.sel = n,
                    Some(Overlay::Setup { sel, .. }) => *sel = n,
                    _ => return,
                }
                self.choose(n);
            }
            // The page behind an overlay does not react.
            _ if !self.overlays.is_empty() => {}
            Hit::Side(n) => {
                self.enter_page(Page::ALL[n]);
                self.view_mut().zone = Zone::Side;
            }
            Hit::Bar(n) => {
                self.typing = false;
                let v = self.view_mut();
                v.zone = Zone::Bar;
                v.bar = n;
                let action = self.bar().into_iter().nth(n).map_or(Action::None, |b| b.action);
                self.act(action);
            }
            Hit::Tab(n) => {
                self.view_mut().zone = Zone::Tabs;
                self.set_tab(n);
                if self.chatting().is_some() {
                    self.view_mut().zone = Zone::Body;
                }
            }
            Hit::Item(n) => {
                self.typing = false;
                let v = self.view_mut();
                v.zone = Zone::Body;
                v.item = n;
                let action = match (right, self.item_action(n)) {
                    (true, Action::Open(id)) if self.page == Page::Library => Action::Manage(id),
                    (_, a) => a,
                };
                self.act(action);
            }
        }
    }

    // Actions ---------------------------------------------------------------------------

    pub fn act(&mut self, action: Action) {
        match action {
            Action::None => {}
            Action::Close => {
                self.overlays.pop();
            }
            Action::Go(page) => {
                self.enter_page(page);
                self.view_mut().zone = Zone::Body;
            }
            Action::Open(id) => self.open(id),
            Action::Friend(user) => self.visit(user, Tab::Profile),
            Action::Chat(user) => self.visit(user, Tab::Chat),
            Action::AllFriends => self.all_friends(),
            Action::AddFriend => self.ask_name(),
            Action::Bond(user, bond) => self.send(Request::Bond(user, bond)),
            Action::AskRemove(user) => self.ask_remove(user),
            Action::Website => self.send(Request::Website),
            Action::PickGameSort => {
                let items = GameSort::ALL.map(|s| (s.label().into(), Action::SortGames(s)));
                self.pick("Sort by", items.to_vec(), self.social.sort as usize);
            }
            Action::SortGames(sort) => self.sort_games(sort),
            Action::Search => {
                if self.detail.is_some() || !self.has_search() {
                    let page = if self.page == Page::Store { Page::Store } else { Page::Library };
                    self.enter_page(page);
                }
                let v = self.view_mut();
                v.zone = Zone::Bar;
                v.bar = 0;
                self.typing = true;
            }
            Action::PickFilter => {
                let items = Filter::ALL.iter().map(|f| (f.label().into(), Action::SetFilter(*f)));
                let sel = Filter::ALL.iter().position(|f| *f == self.filter).unwrap_or(0);
                self.pick("Show", items.collect(), sel);
            }
            Action::PickSort => {
                let items = Sort::ALL.map(|s| (s.label().into(), Action::SetSort(s)));
                self.pick("Sort by", items.to_vec(), self.sort as usize);
            }
            Action::SetFilter(f) => {
                self.filter = f;
                self.clamp();
            }
            Action::SetSort(s) => self.sort = s,
            Action::ToggleView => {
                self.settings.list_view = !self.settings.list_view;
                self.send(Request::SetSettings(Box::new(self.settings.clone())));
            }
            Action::PickStoreSort => {
                let items = StoreSort::ALL.map(|s| (s.label().into(), Action::StoreSort(s)));
                self.pick("Show", items.to_vec(), self.store.query.sort as usize);
            }
            Action::StoreSort(s) => {
                self.store.query.sort = s;
                self.load_store();
            }
            Action::StoreLinux => {
                self.store.query.linux_only = !self.store.query.linux_only;
                self.load_store();
            }
            Action::Refresh => self.refresh(),
            Action::Play(game, task) => {
                self.send(Request::Launch { game, task, skip_saves: false });
            }
            Action::PlayUnsynced(game) => {
                self.send(Request::Launch { game, task: 0, skip_saves: true });
            }
            Action::PlayTasks(id) => self.send(Request::PlayTasks(id)),
            Action::InstallDialog(id) => self.install_dialog(id),
            Action::InstallPlatform => {
                if let Some(Overlay::Install(d)) = self.overlays.last_mut()
                    && d.platforms.len() > 1
                {
                    d.platform = match d.platform {
                        Platform::Linux => Platform::Windows,
                        Platform::Windows => Platform::Linux,
                    };
                    self.install_info();
                }
            }
            Action::InstallLanguage(code) if code.is_empty() => {
                let Some(Overlay::Install(d)) = self.overlays.last() else { return };
                let sel = LANGUAGES.iter().position(|(c, _)| *c == d.language).unwrap_or(0);
                let items = LANGUAGES
                    .iter()
                    .map(|(c, l)| ((*l).to_owned(), Action::InstallLanguage((*c).into())));
                self.pick("Language", items.collect(), sel);
            }
            Action::InstallLanguage(code) => {
                if let Some(Overlay::Install(d)) = self.overlays.last_mut() {
                    d.language = code;
                    self.install_info();
                }
            }
            Action::InstallStart => {
                let Some(Overlay::Install(d)) = self.overlays.last() else { return };
                let short = d.info.ready().is_some_and(|i| i.free.is_some_and(|f| f < i.disk));
                if short {
                    return self
                        .toast(Level::Error, "There is not enough free space in this folder");
                }
                let Some(Overlay::Install(d)) = self.overlays.pop() else { return };
                self.toast(Level::Info, format!("{} was added to the downloads", d.title));
                self.send(Request::Enqueue(Task {
                    game_id: d.id,
                    title: d.title,
                    action: Job::Install,
                    platform: d.platform,
                    language: d.language,
                    library: d.library,
                }));
            }
            Action::Enqueue(id, job) => {
                let Some(i) = self.installed(&id).cloned() else { return };
                self.toast(Level::Info, format!("{}: {}", job.label(), i.title));
                self.send(Request::Enqueue(Task {
                    game_id: id,
                    title: i.title,
                    action: job,
                    platform: i.platform,
                    language: i.language,
                    library: i.path.parent().unwrap_or(&i.path).to_owned(),
                }));
            }
            Action::Queue(id, op) => self.send(Request::Queue(id, op)),
            Action::QueueMenu(id) => self.queue_menu(id),
            Action::Manage(id) => self.manage(id),
            Action::AskUninstall(id) => {
                let text = "Your saves in the cloud are not affected. Files the game created \
                            itself, like local saves, only go away with the second option.";
                let items = vec![
                    (
                        "Remove the game, keep saves and settings".into(),
                        Action::Uninstall(id.clone(), false),
                    ),
                    (
                        "Remove everything, including local saves".into(),
                        Action::Uninstall(id.clone(), true),
                    ),
                    ("Cancel".into(), Action::Close),
                ];
                let title = format!("Uninstall {}?", self.title(&id));
                self.overlays.push(menu(title, text, items));
                if let Some(Overlay::Menu(m)) = self.overlays.last_mut() {
                    m.sel = 2;
                }
            }
            Action::Uninstall(id, everything) => self.send(Request::Uninstall(id, everything)),
            Action::SyncSaves(id, direction) => self.send(Request::SyncSaves(id, direction)),
            Action::Log(id) => self.send(Request::Log(id)),
            Action::Buy(item) => {
                if self.user.is_none() {
                    return self
                        .toast(Level::Info, "Sign in first, so the game lands in your library");
                }
                self.toast(Level::Info, "Opening GOG's checkout. You confirm the order there");
                self.send(Request::Checkout(item.slug));
            }
            Action::Link(url) => self.send(Request::OpenLink(url)),
            Action::Wish(id, wanted) => {
                if self.user.is_none() {
                    return self.toast(Level::Info, "Sign in to use your wishlist");
                }
                self.send(Request::SetWishlisted(id, wanted));
            }
            Action::CheckUpdates => {
                self.toast(Level::Info, "Looking for updates");
                self.send(Request::CheckUpdates);
            }
            Action::Set(apply, value) => {
                if let Err(e) = self.apply(&apply, &value) {
                    self.toast(Level::Error, e);
                }
            }
            Action::Choose(title, options, current, apply) => {
                let sel = options.iter().position(|(_, v)| *v == current).unwrap_or(0);
                let items = options
                    .into_iter()
                    .map(|(label, value)| (label, Action::Set(apply.clone(), value)))
                    .collect();
                self.pick(&title, items, sel);
            }
            Action::Ask { title, hint, value, apply } => {
                self.overlays.push(Overlay::Prompt {
                    title,
                    hint,
                    input: Input::new(&value),
                    apply,
                    remote: None,
                });
            }
            Action::Tool(tool) => {
                if self.tools.busy.is_some() {
                    return self.toast(Level::Info, "Another download is still running");
                }
                self.send(Request::InstallTool(tool));
            }
            Action::MissingTools => {
                let missing: Vec<Tool> =
                    self.tools.versions.iter().filter(|t| t.1.is_none()).map(|t| t.0).collect();
                if self.tools.busy.is_none() {
                    for tool in missing {
                        self.send(Request::InstallTool(tool));
                    }
                    self.toast(Level::Info, "Downloading in the background, see Settings");
                }
            }
            Action::Login => self.send(Request::Login),
            Action::LoginPaste => {
                self.overlays.push(Overlay::Prompt {
                    title: "Sign in on another device".into(),
                    hint: String::new(),
                    input: Input::default(),
                    apply: Apply::LoginCode,
                    remote: Some(RemoteLogin::default()),
                });
                self.phone = true;
                self.send(Request::Phone(true));
            }
            Action::AskLogout => {
                let text = "Your library disappears from gogtty until you sign in again. \
                            Installed games stay and can still be played.";
                let items =
                    vec![("Sign out".into(), Action::Logout), ("Cancel".into(), Action::Close)];
                self.overlays.push(menu("Sign out of GOG?", text, items));
            }
            Action::Logout => self.send(Request::Logout),
            Action::Setup(step) => match self.overlays.last_mut() {
                Some(Overlay::Setup { step: s, sel }) => {
                    *s = step;
                    *sel = 0;
                }
                _ => self.overlays.push(Overlay::Setup { step, sel: 0 }),
            },
            Action::SetupDone => {
                self.overlays.clear();
                self.settings.setup_done = true;
                self.send(Request::SetSettings(Box::new(self.settings.clone())));
                self.act(Action::Go(if self.user.is_some() { Page::Library } else { Page::Store }));
            }
            Action::Help => self.overlays.push(Overlay::Text {
                title: "Keys".into(),
                body: format!("{HELP}{HELP_CLOSE}"),
                scroll: 0,
            }),
            Action::About => self.overlays.push(Overlay::Text {
                title: "About gogtty".into(),
                body: ABOUT.into(),
                scroll: 0,
            }),
            Action::AskQuit => {
                let text = if self.active_downloads() > 0 {
                    "Downloads stop and continue when you start gogtty again."
                } else {
                    ""
                };
                let items = vec![("Quit".into(), Action::Quit), ("Stay".into(), Action::Close)];
                self.overlays.push(menu("Quit gogtty?", text, items));
            }
            Action::Quit => self.quit = true,
        }
    }

    fn pick(&mut self, title: &str, items: Vec<(String, Action)>, sel: usize) {
        self.overlays.push(menu(title, "", items));
        if let Some(Overlay::Menu(m)) = self.overlays.last_mut() {
            m.sel = sel;
        }
    }

    fn refresh(&mut self) {
        self.images.retry();
        if let Some(d) = &self.detail {
            let id = d.id.clone();
            self.details.insert(id.clone(), Load::Loading);
            return self.send(Request::Details(id));
        }
        match self.page {
            Page::Store => self.load_store(),
            Page::Wishlist => self.send(Request::Wishlist),
            Page::Friends if self.social.open.is_some() => self.refresh_visit(),
            Page::Friends => self.send(Request::Friends),
            Page::Downloads => self.act(Action::CheckUpdates),
            Page::Library | Page::Settings => self.send(Request::Refresh),
        }
    }

    fn manage(&mut self, id: String) {
        let Some(i) = self.installed(&id) else {
            if self.game(&id).is_some() && !self.in_queue(&id) {
                self.install_dialog(id);
            }
            return;
        };
        let mut items = vec![
            ("▶ Play".into(), Action::Play(id.clone(), 0)),
            ("Start options…".into(), Action::PlayTasks(id.clone())),
        ];
        if let Some(v) = &i.update_available {
            items.push((format!("Update to {v}"), Action::Enqueue(id.clone(), Job::Update)));
        }
        if i.platform == Platform::Windows {
            items.push(("Sync cloud saves".into(), Action::SyncSaves(id.clone(), Direction::Both)));
        }
        items.extend([
            ("Verify and repair files".into(), Action::Enqueue(id.clone(), Job::Verify)),
            ("Show log".into(), Action::Log(id.clone())),
            ("Uninstall…".into(), Action::AskUninstall(id)),
        ]);
        let text = format!("{}\n{}", i.path.display(), human_size(i.size));
        self.overlays.push(menu(i.title.clone(), text, items));
    }

    fn queue_menu(&mut self, id: String) {
        let Some(d) = self.download(&id) else { return };
        let op = |label: &str, op| (label.to_owned(), Action::Queue(id.clone(), op));
        let mut items = match d.state {
            DownloadState::Queued => {
                vec![op("Start now", QueueOp::First), op("Pause", QueueOp::Pause)]
            }
            DownloadState::Running => vec![op("Pause", QueueOp::Pause)],
            DownloadState::Paused => vec![op("Resume", QueueOp::Resume)],
            DownloadState::Failed(_) => vec![op("Try again", QueueOp::Resume)],
            DownloadState::Done(_) => Vec::new(),
        };
        items.push(("Open game page".into(), Action::Open(id.clone())));
        items.push(match (&d.state, &d.task.action) {
            (DownloadState::Done(_), _) => op("Remove from list", QueueOp::Clear),
            (_, Job::Install) => op("Cancel and delete partial files", QueueOp::Cancel),
            _ => op("Cancel", QueueOp::Cancel),
        });
        self.overlays.push(menu(d.task.title.clone(), "", items));
    }

    fn install_dialog(&mut self, id: String) {
        let Some(game) = self.game(&id) else { return };
        let mut platforms = Vec::new();
        if game.linux && !cfg!(windows) {
            platforms.push(Platform::Linux);
        }
        if game.windows {
            platforms.push(Platform::Windows);
        }
        if !self.settings.prefer_linux {
            platforms.reverse();
        }
        let Some(platform) = platforms.first().copied() else {
            let message = if cfg!(windows) {
                "GOG offers no Windows version"
            } else {
                "GOG offers neither a Linux nor a Windows version"
            };
            return self.toast(Level::Error, message);
        };
        let title = game.title.clone();
        self.overlays.push(Overlay::Install(Box::new(InstallDialog {
            id,
            title,
            platforms,
            platform,
            language: self.settings.game_language.clone(),
            library: self.settings.library.clone(),
            info: Load::Loading,
            sel: 3,
        })));
        self.install_info();
    }

    fn install_info(&mut self) {
        if let Some(Overlay::Install(d)) = self.overlays.last_mut() {
            d.info = Load::Loading;
            let request = Request::InstallInfo {
                game: d.id.clone(),
                platform: d.platform,
                language: d.language.clone(),
                library: d.library.clone(),
            };
            self.send(request);
        }
    }

    // First run -----------------------------------------------------------------------------

    pub fn setup_items(&self, step: usize) -> Vec<(String, Action)> {
        let item = |l: &str, a| (l.to_owned(), a);
        match step {
            0 => vec![item("Start", Action::Setup(1)), item("Skip the setup", Action::SetupDone)],
            1 if self.user.is_some() => vec![item("Continue", Action::Setup(2))],
            1 => vec![
                item("Open GOG's sign-in page", Action::Login),
                item("Use a browser on another device", Action::LoginPaste),
                item("Continue without an account", Action::Setup(2)),
            ],
            2 => vec![
                item("Use this folder", Action::Setup(3)),
                item(
                    "Choose another folder",
                    Action::Ask {
                        title: "Install folder".into(),
                        hint: FOLDER_HINT.into(),
                        value: self.settings.library.display().to_string(),
                        apply: Apply::Settings(|s, v| {
                            s.library = folder(v)?;
                            Ok(())
                        }),
                    },
                ),
            ],
            3 => {
                let missing = self.tools.versions.iter().any(|t| t.1.is_none());
                if missing && self.tools.busy.is_none() {
                    let later = if cfg!(windows) {
                        "Continue without achievements"
                    } else {
                        "Later, I only play Linux games for now"
                    };
                    vec![
                        item("Download the tools", Action::MissingTools),
                        item(later, Action::Setup(4)),
                    ]
                } else {
                    vec![item("Continue", Action::Setup(4))]
                }
            }
            _ => vec![item("Open gogtty", Action::SetupDone)],
        }
    }
}

/// Rows that are about gamescope, other systems or the Linux console.
const NOT_ON_WINDOWS: &[&str] = &[
    "Prefer Linux versions",
    "gamescope on the desktop",
    "Monitor on a console",
    "Refresh rate",
    "Adaptive sync",
    "gamescope arguments",
    "Speed in games",
    "Speed in gogtty",
    "Frame rate limit",
    "Resolution",
    "Mouse speed",
    "MangoHud",
];

const FOLDER_HINT: &str = if cfg!(windows) {
    r"For example D:\Games, ~ is your user folder"
} else {
    "Absolute path, ~ is your home directory"
};

const WRAPPER_HINT: &str = if cfg!(windows) {
    r#"For example: "C:\Tools\launcher.exe" --option"#
} else {
    "For example: gamemoderun"
};

/// Check a folder typed by the user.
fn folder(value: &str) -> Result<std::path::PathBuf, &'static str> {
    let value = value.trim();
    let path = match value.strip_prefix('~') {
        Some(rest) => {
            let rest = rest.trim_start_matches(std::path::is_separator);
            std::env::home_dir().ok_or("The home directory is unknown")?.join(rest)
        }
        None => value.into(),
    };
    if !path.is_absolute() {
        return Err(if cfg!(windows) {
            "The path has to start with a drive or ~"
        } else {
            "The path has to start with / or ~"
        });
    }
    let existing = path.ancestors().find(|p| p.exists());
    if !existing.is_some_and(std::path::Path::is_dir) {
        return Err("A file is in the way of this path");
    }
    Ok(path)
}

const HELP: &str = "\
Arrow keys      move around, also into the sidebar and the buttons
Enter           open or activate, also links in descriptions
Esc             back
Page Up/Down    move faster
Home / End      first or last entry
/               search
1 to 6, Tab     switch the page
m               menu of the selected game
s               sort the library, the store or the games of a friend
r               reload
?               this help
q               quit

In a chat, all keys go to the message. Enter sends it, the arrow keys and
Page Up/Down scroll, Esc leaves the input field.

Mouse           click to open, right click for the game menu, wheel to scroll

In a game or a GOG page
";

const HELP_CLOSE: &str = if cfg!(windows) {
    "Alt+F4          close it and return to gogtty."
} else {
    "Super+Q         close it and return to gogtty. A second press forces it."
};

const ABOUT: &str = "\
gogtty is an unofficial client for GOG games. It is not affiliated with or
endorsed by GOG sp. z o.o. All game names and pictures belong to their owners.

Free software under the GNU General Public License, version 3 or later.
There is no warranty.

Parts of the download and launch code are ported from heroic-gogdl and the
Heroic Games Launcher. Achievements work thanks to comet, Windows games thanks
to Wine, Proton, GE-Proton and umu-launcher, and the console mode thanks to
gamescope. See docs/CREDITS.md for details.";
