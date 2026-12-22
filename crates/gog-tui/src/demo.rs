//! Backend with invented games. Nothing leaves the computer and nothing is
//! written to disk. Used by `gogtty --demo` and by the UI tests.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gog_core::api::StoreSort;
use gog_core::db::Playtime;
use gog_core::install::{Action, Task};
use gog_core::models::{
    Achievement, Friend, Game, GameDetails, Installed, Platform, PlayedGame, Price, Profile,
    StoreItem, StorePage, TimeToBeat, User,
};
use gog_core::util;
use gog_run::launch::GameOptions;
use gog_run::runtimes::Tool;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::art;
use crate::msg::{
    Download, DownloadState, Event, ImageKey, InstallInfo, Level, Library, QueueOp, Request,
    ToolState,
};
use crate::settings::Settings;

const TITLES: &[(&str, &str, bool)] = &[
    ("Ashes of Meridian", "Role-playing", true),
    ("Bramblewick Manor", "Adventure", true),
    ("Cinder & Salt", "Strategy", false),
    ("Deepwell Station", "Simulation", true),
    ("Echoes Under Glass", "Puzzle", true),
    ("Fernrunner", "Platformer", true),
    ("Gallowmere Tactics", "Strategy", false),
    ("Hollow Tide", "Action", false),
    ("Ironlark", "Shooter", false),
    ("Juniper's Long Way Home", "Adventure", true),
    ("Kestrel Protocol", "Stealth", false),
    ("Lanternfall", "Role-playing", true),
    ("Moss & Machine", "Simulation", true),
    ("Nine Winters", "Survival", false),
    ("Orbital Drift Racing", "Racing", false),
    ("Paper Dynasty", "Strategy", true),
    ("Quillborn", "Role-playing", false),
    ("Rustwater Blues", "Adventure", true),
    ("Starless Harbor", "Horror", false),
    ("The Clockmaker's Debt", "Puzzle", true),
    ("Umbra Circuit", "Racing", false),
    ("Verdant Siege", "Strategy", true),
    ("Whisper of the Ninth Bell, Complete Edition", "Role-playing", false),
    ("Yonder, Again", "Platformer", true),
];

const STORE: &[(&str, &str)] = &[
    ("Amberline", "Racing"),
    ("Below the Orchard", "Horror"),
    ("Captain Tansy", "Platformer"),
    ("Dustlight Saga", "Role-playing"),
    ("Everglow Tower", "Strategy"),
    ("Frostbite Diner", "Simulation"),
    ("Grand Tour 1911", "Racing"),
    ("Harvest of Echoes", "Role-playing"),
    ("Inkblot Detective", "Adventure"),
    ("Jade Observatory", "Puzzle"),
    ("Kingmaker's Folly", "Strategy"),
    ("Low Orbit Farm", "Simulation"),
    ("Midnight Ferry", "Adventure"),
    ("Nettle and Bone Road", "Action"),
    ("Old Gods, New Rent", "Simulation"),
    ("Pinewood Requiem", "Horror"),
];

#[derive(Default)]
struct State {
    signed_in: bool,
    settings: Settings,
    installed: Vec<Installed>,
    playtimes: HashMap<String, Playtime>,
    wishlist: HashSet<String>,
    downloads: Vec<Download>,
    options: HashMap<String, GameOptions>,
    tools: HashSet<&'static str>,
}

#[derive(Clone)]
pub struct Demo {
    state: Arc<Mutex<State>>,
    tx: UnboundedSender<Event>,
}

fn library_games() -> Vec<Game> {
    TITLES
        .iter()
        .enumerate()
        .map(|(n, (title, genre, linux))| Game {
            id: (n + 1).to_string(),
            title: (*title).into(),
            slug: slug(title),
            genre: (*genre).into(),
            linux: *linux,
            windows: true,
            hidden: n == 20,
            ..Game::default()
        })
        .collect()
}

fn slug(title: &str) -> String {
    title
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
        .collect()
}

fn store_items() -> Vec<StoreItem> {
    let owned = TITLES.iter().take(4).map(|(t, g, _)| (*t, *g));
    STORE
        .iter()
        .copied()
        .chain(owned)
        .enumerate()
        .map(|(n, (title, genre))| {
            let seed = art::seed(title);
            let base = 999 + (seed % 5) * 1000;
            let discount = if seed.is_multiple_of(3) { (seed % 8 * 10 + 10) as u8 } else { 0 };
            let price = |cents: u32| format!("€{}.{:02}", cents / 100, cents % 100);
            let id = if n < STORE.len() { 100 + n } else { n - STORE.len() + 1 };
            StoreItem {
                id: id.to_string(),
                slug: slug(title),
                title: title.into(),
                price: Some(Price {
                    final_price: price(base * (100 - u32::from(discount)) / 100),
                    base_price: price(base),
                    discount,
                    free: false,
                }),
                rating: Some(3.0 + (seed % 20) as f32 / 10.0),
                release_date: format!("20{:02}-0{}-1{}", 10 + seed % 16, 1 + seed % 9, seed % 9),
                developers: "Example Studio".into(),
                genres: vec![genre.into()],
                systems: if seed.is_multiple_of(2) {
                    vec!["windows".into(), "linux".into()]
                } else {
                    vec!["windows".into()]
                },
                ..StoreItem::default()
            }
        })
        .collect()
}

fn title_of(id: &str) -> String {
    let game = library_games().into_iter().find(|g| g.id == id).map(|g| g.title);
    game.or_else(|| store_items().into_iter().find(|i| i.id == id).map(|i| i.title))
        .unwrap_or_default()
}

fn install(state: &mut State, id: &str, platform: Platform, language: &str) {
    let title = title_of(id);
    state.installed.retain(|i| i.game_id != id);
    state.installed.push(Installed {
        game_id: id.into(),
        path: state.settings.library.join(&title),
        platform,
        version: "1.4".into(),
        build_id: "1".into(),
        language: language.into(),
        dlcs: vec![],
        size: 2_000_000_000 + u64::from(art::seed(&title)) * 5,
        update_available: None,
        title,
    });
}

impl Demo {
    /// `fresh` shows the first-run setup.
    pub fn new(tx: UnboundedSender<Event>, fresh: bool) -> Self {
        let mut s = State {
            settings: Settings {
                library: "/home/player/Games/gogtty".into(),
                setup_done: !fresh,
                ..Settings::default()
            },
            signed_in: !fresh,
            ..State::default()
        };
        if !fresh {
            s.tools.extend([Tool::Proton, Tool::Umu].map(Tool::label));
            for (id, platform, hours, days) in [
                ("1", Platform::Linux, 41.5, 1),
                ("5", Platform::Linux, 3.2, 12),
                ("8", Platform::Windows, 17.0, 3),
                ("12", Platform::Linux, 0.0, 0),
                ("15", Platform::Windows, 6.4, 40),
            ] {
                install(&mut s, id, platform, "en-US");
                if days > 0 {
                    s.playtimes.insert(
                        id.into(),
                        Playtime {
                            seconds: (hours * 3600.0) as u64,
                            last_played: util::now() - days * 86400,
                        },
                    );
                }
            }
            s.installed[2].update_available = Some("1.5".into());
            s.wishlist.extend(["102", "105", "111"].map(String::from));
        }
        Self { state: Arc::new(Mutex::new(s)), tx }
    }

    pub fn settings(&self) -> Settings {
        self.lock().settings.clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn send(&self, event: Event) {
        let _ = self.tx.send(event);
    }

    fn toast(&self, level: Level, message: impl Into<String>) {
        self.send(Event::Toast(level, message.into()));
    }

    pub async fn run(self, mut rx: UnboundedReceiver<Request>) {
        while let Some(request) = rx.recv().await {
            let me = self.clone();
            tokio::spawn(async move { me.handle(request).await });
        }
    }

    fn library(&self) {
        let library = {
            let s = self.lock();
            Library {
                games: if s.signed_in { library_games() } else { Vec::new() },
                installed: s.installed.clone(),
                playtimes: s.playtimes.clone(),
            }
        };
        self.send(Event::Library(library));
    }

    fn user(&self) {
        let user = self.lock().signed_in.then(|| User {
            id: "1".into(),
            name: "demo_player".into(),
            country: "DE".into(),
            currency: "EUR".into(),
        });
        self.send(Event::User(user));
    }

    fn tools(&self, busy: Option<(Tool, u64, u64)>) {
        let versions = {
            let s = self.lock();
            Tool::ALL.map(|t| (t, s.tools.contains(t.label()).then(|| "demo".into()))).to_vec()
        };
        self.send(Event::Tools(ToolState { versions, busy }));
    }

    fn downloads(&self) {
        let list = self.lock().downloads.clone();
        self.send(Event::Downloads(list));
    }

    fn wishlist(&self) {
        let list = {
            let s = self.lock();
            if s.signed_in {
                Ok(store_items().into_iter().filter(|i| s.wishlist.contains(&i.id)).collect())
            } else {
                Err("You are not signed in to GOG".into())
            }
        };
        self.send(Event::Wishlist(list));
    }

    async fn handle(&self, request: Request) {
        let nap = |ms| tokio::time::sleep(Duration::from_millis(ms));
        match request {
            Request::Start => {
                self.user();
                self.library();
                self.tools(None);
                self.downloads();
            }
            Request::Refresh => {
                self.library();
                self.toast(Level::Good, "Library is up to date");
            }
            Request::Phone(_) => {}
            Request::Login | Request::LoginCode(_) => {
                self.lock().signed_in = true;
                self.user();
                self.library();
                self.wishlist();
                self.toast(Level::Good, "Signed in as demo_player");
            }
            Request::Logout => {
                self.lock().signed_in = false;
                self.user();
                self.library();
            }
            Request::Store(query) => {
                nap(80).await;
                let search = query.search.to_lowercase();
                let mut items = store_items();
                items.retain(|i| i.title.to_lowercase().contains(&search));
                if query.linux_only {
                    items.retain(|i| i.systems.iter().any(|s| s == "linux"));
                }
                match query.sort {
                    StoreSort::Discount => {
                        items.retain(|i| i.price.as_ref().is_some_and(|p| p.discount > 0));
                    }
                    StoreSort::TopRated => items.sort_by(|a, b| b.rating.total_cmp_opt(&a.rating)),
                    StoreSort::Newest => items.sort_by(|a, b| b.release_date.cmp(&a.release_date)),
                    _ => {}
                }
                let total = items.len() as u32;
                self.send(Event::Store(query, Ok(StorePage { items, page: 1, pages: 1, total })));
            }
            Request::Wishlist => self.wishlist(),
            Request::SetWishlisted(id, wanted) => {
                {
                    let mut s = self.lock();
                    if wanted {
                        s.wishlist.insert(id)
                    } else {
                        s.wishlist.remove(&id)
                    };
                }
                self.wishlist();
            }
            Request::Checkout(_) => {
                self.toast(Level::Info, "The demo does not open the GOG checkout");
            }
            Request::Details(id) => {
                nap(60).await;
                self.send(Event::Details(id.clone(), Box::new(Ok(details(&id)))));
                let main = (art::seed(&title_of(&id)) % 60 + 8) as f32 / 2.0;
                let times = TimeToBeat {
                    main: Some(main),
                    with_sides: Some(main + 6.5),
                    complete: Some(main * 2.0 + 9.0),
                };
                self.send(Event::Times(id, Ok(times)));
            }
            Request::OpenLink(url) => {
                let slug = gog_core::util::game_slug(&url);
                match store_items().into_iter().find(|i| Some(&i.slug) == slug.as_ref()) {
                    Some(item) => self.send(Event::Open(Box::new(item))),
                    None => self.toast(Level::Info, "The demo does not open other pages"),
                }
            }
            Request::Achievements(id) => {
                let names = [
                    ("First Steps", "Finish the prologue.", true),
                    ("Night Owl", "Play past midnight.", true),
                    ("Collector", "Find every lantern.", false),
                    ("No Way Back", "Finish the game without saving.", false),
                ];
                let list = names.iter().enumerate().map(|(n, (name, text, done))| Achievement {
                    name: (*name).into(),
                    description: (*text).into(),
                    unlocked: done.then(|| format!("2026-11-0{}", n + 3)),
                    rarity: 81.4 / (n as f32 * 2.2 + 1.0),
                    visible: true,
                });
                self.send(Event::Achievements(id, Ok(list.collect())));
            }
            Request::Friends => {
                let names = ["Marlow_77", "pixelwitch", "SaltyCaptain", "tea.and.dice"];
                let list = names.iter().map(|n| Friend { id: (*n).into(), name: (*n).into() });
                self.send(Event::Friends(Ok(list.collect())));
            }
            Request::Profile(friend) => {
                nap(150).await;
                let owned = library_games().into_iter().map(|g| (g.id, g.title, String::new()));
                let others = store_items()
                    .into_iter()
                    .map(|i| (i.id, i.title, format!("https://www.gog.com/en/game/{}", i.slug)));
                let mut games: Vec<PlayedGame> = owned
                    .chain(others)
                    .map(|(id, title, url)| {
                        (art::seed(&(friend.name.clone() + &title)), id, title, url)
                    })
                    .filter(|(seed, ..)| seed % 3 == 0)
                    .map(|(seed, id, title, url)| PlayedGame {
                        id,
                        title,
                        url,
                        seconds: u64::from(seed % 200_000),
                        last_played: util::now() - i64::from(seed % 400) * 86400,
                        achievements: (seed % 2 == 0).then_some((seed / 7 % 101) as f32),
                    })
                    .collect();
                games.sort_by_key(|g| -g.last_played);
                let total = games.len() as u64;
                let profile = (friend.name != "tea.and.dice").then_some(Profile { games, total });
                self.send(Event::Profile(friend.id, Ok(profile)));
            }
            Request::Image { key, width, height, canvas } => {
                let name = match &key {
                    ImageKey::Cover(id, _) => title_of(id),
                    ImageKey::Url(url) => url.clone(),
                };
                let work = move || {
                    let image =
                        art::landscape(&name, u32::from(width) * 10, u32::from(height) * 20);
                    art::fit(&canvas, &image, width, height)
                };
                let picture = tokio::task::spawn_blocking(work).await.ok().flatten();
                self.send(Event::Image(key, width, height, picture));
            }
            Request::InstallInfo { game, platform, language, .. } => {
                nap(60).await;
                let size = 1_500_000_000 + u64::from(art::seed(&game)) * 6;
                let info = InstallInfo {
                    download: size,
                    disk: size * 8 / 5,
                    free: Some(410_000_000_000),
                    language: language.clone(),
                };
                self.send(Event::InstallInfo(game, platform, language, Ok(info)));
            }
            Request::Enqueue(task) => self.enqueue(task).await,
            Request::Queue(id, op) => {
                {
                    let mut s = self.lock();
                    if let Some(at) = s.downloads.iter().position(|d| d.task.game_id == id) {
                        match op {
                            QueueOp::Pause => s.downloads[at].state = DownloadState::Paused,
                            QueueOp::Resume => s.downloads[at].state = DownloadState::Running,
                            QueueOp::First => {
                                let d = s.downloads.remove(at);
                                s.downloads.insert(0, d);
                            }
                            QueueOp::Cancel | QueueOp::Clear => {
                                s.downloads.remove(at);
                            }
                        }
                    }
                }
                self.downloads();
            }
            Request::Uninstall(id, _) => {
                self.lock().installed.retain(|i| i.game_id != id);
                self.library();
                self.toast(Level::Good, "Uninstalled");
            }
            Request::CheckUpdates => self.toast(Level::Info, "1 game has an update"),
            Request::PlayTasks(id) => {
                self.send(Event::PlayTasks(id, vec!["Play".into(), "Level editor".into()]));
            }
            Request::Launch { game, .. } => {
                let title = title_of(&game);
                self.send(Event::Activity(Some(format!("{title}: running"))));
                nap(2500).await;
                self.send(Event::Activity(None));
                self.toast(Level::Info, "The demo only pretends to start games");
            }
            Request::SyncSaves(..) => self.toast(Level::Good, "Saves are in sync"),
            Request::Options(id) => {
                let options = self.lock().options.get(&id).cloned().unwrap_or_default();
                self.send(Event::Options(id, options));
            }
            Request::SetOptions(id, options) => {
                self.lock().options.insert(id, options);
            }
            Request::SetSettings(settings) => self.lock().settings = *settings,
            Request::InstallTool(tool) => {
                for n in 0..=10 {
                    self.tools(Some((tool, n * 60_000_000, 600_000_000)));
                    nap(60).await;
                }
                self.lock().tools.insert(tool.label());
                self.tools(None);
            }
            Request::Log(_) => {
                self.send(Event::Log("demo.log".into(), "[gogtty] start: demo\nAll good.".into()));
            }
        }
    }

    async fn enqueue(&self, task: Task) {
        let id = task.game_id.clone();
        {
            let mut s = self.lock();
            s.downloads.retain(|d| d.task.game_id != id);
            s.downloads.push(Download {
                state: DownloadState::Running,
                done: 0,
                total: 3_200_000_000,
                speed: 48_000_000,
                task: task.clone(),
            });
        }
        loop {
            self.downloads();
            tokio::time::sleep(Duration::from_millis(250)).await;
            let mut s = self.lock();
            let Some(d) = s.downloads.iter_mut().find(|d| d.task.game_id == id) else { return };
            if d.state == DownloadState::Running {
                d.done = (d.done + 90_000_000).min(d.total);
            }
            if d.done == d.total {
                d.speed = 0;
                d.state = DownloadState::Done(
                    match task.action {
                        Action::Install => "Installed",
                        Action::Update => "Updated",
                        Action::Verify => "All files are fine",
                    }
                    .into(),
                );
                install(&mut s, &id, task.platform, &task.language);
                break;
            }
        }
        self.downloads();
        self.library();
        self.toast(Level::Good, format!("{} is ready", task.title));
    }
}

fn details(id: &str) -> GameDetails {
    let title = title_of(id);
    let item = store_items().into_iter().find(|i| i.id == id);
    GameDetails {
        id: id.into(),
        slug: slug(&title),
        description: gog_core::util::rich_text(
            &format!(
                "{title} is an invented game that only exists in this demo.\n\n\
             The old road ends at the harbour, and nobody has walked it since the lanterns went \
             out. You inherit a map, a debt and a door that should not be there. Explore a world \
             that remembers what you did, talk your way out of trouble or into it, and decide who \
             gets to tell the story at the end.\n\n\
             • 30 hours of story with branching chapters\n\
             • Hand-drawn locations and an original soundtrack\n\
             • Play alone or with one friend on the same couch\n\n\
             A demo version of the next game is \
             <a href=\"/en/game/below_the_orchard\">available here</a>, and there is a \
             <a href=\"https://example.com/\">page about the soundtrack</a>.",
            )
            .replace('\n', "<br>"),
        ),
        developers: "Example Studio".into(),
        publisher: "Example Games".into(),
        release_date: item.as_ref().map_or("2021-04-13".into(), |i| i.release_date.clone()),
        genres: vec!["Adventure".into(), "Role-playing".into()],
        features: vec!["Single-player".into(), "Cloud saves".into(), "Achievements".into()],
        languages: vec!["English".into(), "Deutsch".into(), "Français".into()],
        systems: vec!["windows".into(), "linux".into()],
        size: 7_300_000_000,
        screenshots: (1..=3).map(|n| format!("{title} screenshot {n}")).collect(),
        price: item.as_ref().and_then(|i| i.price.clone()),
        rating: Some(4.3),
        cover: None,
        title,
    }
}

trait TotalCmp {
    fn total_cmp_opt(&self, other: &Self) -> std::cmp::Ordering;
}

impl TotalCmp for Option<f32> {
    fn total_cmp_opt(&self, other: &Self) -> std::cmp::Ordering {
        self.unwrap_or(0.0).total_cmp(&other.unwrap_or(0.0))
    }
}
