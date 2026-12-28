//! Backend that talks to GOG.

use std::path::PathBuf;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use gog_core::api::Api;
use gog_core::db::Db;
use gog_core::endpoints::Endpoints;
use gog_core::error::IoContext;
use gog_core::images::ImageCache;
use gog_core::install::Installer;
use gog_core::manifest::{self, Manifest};
use gog_core::models::{Circle, Friend, Installed, Platform, TimeToBeat, User};
use gog_core::paths::Paths;
use gog_core::pusher::Pusher;
use gog_core::saves::{self, Direction, Report};
use gog_core::{Error, Result, util};
use gog_run::browser::{self, Purpose};
use gog_run::comet;
use gog_run::display;
use gog_run::launch::{Finished, GameOptions, Runner, foreign, game_step, limit_frames};
use gog_run::plan::Plan;
use gog_run::playtime::Record;
use gog_run::runtimes::{Runtimes, Tool, ToolProgress};
use gog_run::session::{Session, which};
use gog_run::setup::{Context, Proton};
use gog_run::{gamescope, task};
use tokio::sync::Semaphore;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::oneshot;

use crate::art;
use crate::msg::{Bond, Event, ImageKey, InstallInfo, Level, Library, QueueOp, Request, ToolState};
use crate::phone;
use crate::queue::Queue;
use crate::settings::{Settings, locale};

const SETTINGS: &str = "settings";
const USER: &str = "account.user";

#[derive(Clone)]
pub struct Live(Arc<Inner>);

struct Inner {
    api: Api,
    db: Db,
    paths: Paths,
    session: Session,
    tools: Runtimes,
    images: ImageCache,
    image_slots: Semaphore,
    queue: Queue,
    settings: Mutex<Settings>,
    user: Mutex<Option<User>>,
    /// Held while a game or a browser window is open.
    screen: tokio::sync::Mutex<()>,
    /// Dropping it takes the page for phones away.
    phone: Mutex<Option<oneshot::Sender<()>>>,
    /// Receives messages and other news while somebody is signed in.
    news: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Held while a runtime is being downloaded.
    installing: tokio::sync::Mutex<()>,
    /// Held while GOG hears about playtime, so that nothing is told twice.
    reporting: tokio::sync::Mutex<()>,
    tx: UnboundedSender<Event>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn text<T>(r: Result<T>) -> std::result::Result<T, String> {
    r.map_err(|e| e.to_string())
}

/// Tests point the debug build at a local server.
fn endpoints() -> Endpoints {
    #[cfg(debug_assertions)]
    if let Ok(base) = std::env::var("GOGTTY_TEST_SERVER") {
        return Endpoints::single(&base);
    }
    Endpoints::default()
}

impl Live {
    pub fn new(paths: Paths, session: Session, tx: UnboundedSender<Event>) -> Result<Self> {
        let db = Db::open(&paths.database())?;
        let mut settings: Settings = db.get(SETTINGS)?.unwrap_or_default();
        if settings.library.as_os_str().is_empty() {
            settings.library = paths.default_games.clone();
        }
        let api = Api::new(&paths, endpoints())?;
        let images = ImageCache::new(api.http.clone(), paths.images())?;
        images.prune(Duration::from_secs(90 * 24 * 3600));
        Ok(Self(Arc::new(Inner {
            tools: Runtimes::new(paths.runtimes(), api.http.clone()),
            images,
            image_slots: Semaphore::new(8),
            queue: Queue::load(db.clone()),
            settings: Mutex::new(settings),
            user: Mutex::new(None),
            screen: tokio::sync::Mutex::new(()),
            phone: Mutex::new(None),
            news: Mutex::new(None),
            installing: tokio::sync::Mutex::new(()),
            reporting: tokio::sync::Mutex::new(()),
            api,
            db,
            paths,
            session,
            tx,
        })))
    }

    pub fn settings(&self) -> Settings {
        lock(&self.0.settings).clone()
    }

    pub async fn run(self, mut rx: UnboundedReceiver<Request>) {
        let worker = self.clone();
        tokio::spawn(async move {
            let me = &worker;
            let installer = me.installer();
            me.0.queue
                .work(
                    installer,
                    || me.settings().connections,
                    || me.send(Event::Downloads(me.0.queue.view())),
                    |task| {
                        me.library();
                        me.toast(Level::Good, format!("{} is ready", task.title));
                    },
                )
                .await;
        });
        while let Some(request) = rx.recv().await {
            let me = self.clone();
            if let Request::Phone(wanted) = request {
                // In order, so that closing never overtakes opening.
                let (tx, closed) = oneshot::channel();
                *lock(&self.0.phone) = wanted.then_some(tx);
                if wanted {
                    tokio::spawn(async move { me.phone_login(closed).await });
                }
                continue;
            }
            tokio::spawn(async move { me.handle(request).await });
        }
    }

    fn installer(&self) -> Installer {
        Installer { api: self.0.api.clone(), db: self.0.db.clone(), paths: self.0.paths.clone() }
    }

    fn send(&self, event: Event) {
        let _ = self.0.tx.send(event);
    }

    fn toast(&self, level: Level, message: impl Into<String>) {
        self.send(Event::Toast(level, message.into()));
    }

    fn fail(&self, what: &str, e: &Error) {
        tracing::warn!("{what}: {e}");
        self.toast(Level::Error, format!("{what}: {e}"));
    }

    fn check(&self, what: &str, result: Result<()>) {
        if let Err(e) = result {
            self.fail(what, &e);
        }
    }

    fn locale(&self) -> gog_core::api::Locale {
        locale(&self.settings(), lock(&self.0.user).as_ref())
    }

    /// Send the library as it is on disk.
    fn library(&self) {
        let db = &self.0.db;
        let load = || -> Result<Library> {
            Ok(Library {
                games: db.games()?,
                installed: db.all_installed()?,
                playtimes: db.playtimes()?,
            })
        };
        match load() {
            Ok(l) => self.send(Event::Library(l)),
            Err(e) => self.fail("Library", &e),
        }
    }

    fn tool_state(&self) {
        let versions = Tool::ALL.iter().map(|t| (*t, self.0.tools.version(*t))).collect();
        self.send(Event::Tools(ToolState { versions, busy: None }));
    }

    async fn handle(&self, request: Request) {
        let i = &self.0;
        match request {
            Request::Start => self.start().await,
            Request::Refresh => self.refresh(true).await,
            Request::Login => self.login().await,
            // Done in `run`.
            Request::Phone(_) => {}
            Request::LoginCode(code) => {
                self.check("Sign in", self.finish_login(&code).await);
            }
            Request::Logout => self.logout().await,
            Request::Store(query) => {
                let page = text(i.api.catalog(&query, &self.locale()).await);
                self.send(Event::Store(query, page));
            }
            Request::Wishlist => self.wishlist().await,
            Request::SetWishlisted(id, wanted) => {
                match i.api.set_wishlisted(&id, wanted).await {
                    Ok(_) => {
                        let message = if wanted {
                            "Added to your wishlist"
                        } else {
                            "Removed from your wishlist"
                        };
                        self.toast(Level::Good, message);
                    }
                    Err(e) => self.fail("Wishlist", &e),
                }
                self.wishlist().await;
            }
            Request::Checkout(slug) => {
                self.check("Checkout", self.checkout(&slug).await);
            }
            Request::OpenLink(url) => self.check("Link", self.open_link(&url).await),
            Request::Details(id) => {
                let known = self.known_times(&id);
                if let Some((times, _)) = &known {
                    self.send(Event::Times(id.clone(), Ok(times.clone())));
                }
                let d = text(i.api.details(&id, &self.locale()).await);
                let slug = d.as_ref().map(|d| d.slug.clone()).map_err(Clone::clone);
                self.send(Event::Details(id.clone(), Box::new(d)));
                if known.is_none_or(|(_, old)| old) {
                    let times = match slug {
                        Ok(slug) => text(self.times(&id, &slug).await),
                        Err(e) => Err(e),
                    };
                    self.send(Event::Times(id, times));
                }
            }
            Request::Achievements(id) => {
                let list = text(self.achievements(&id).await);
                self.send(Event::Achievements(id, list));
            }
            Request::Friends => self.friends().await,
            Request::Bond(user, bond) => self.bond(&user, bond).await,
            Request::Profile(name) => {
                let profile = text(i.api.profile(&name).await);
                // The session may have ended.
                self.send(Event::Website(i.api.on_website()));
                self.send(Event::Profile(name, Box::new(profile)));
            }
            Request::FriendGames(friend) => {
                let games = text(i.api.friend_games(&friend).await);
                self.send(Event::Website(i.api.on_website()));
                self.send(Event::FriendGames(friend.id, games));
            }
            Request::Website => self.website().await,
            Request::Messages { friend, room, before } => {
                let older = before.is_some();
                let load = async {
                    let room = self.room(&friend, room).await?;
                    let messages = i.api.messages(&room, before.as_deref()).await?;
                    Ok((room, messages))
                };
                let answer = text(load.await);
                self.send(Event::Messages { friend, older, answer });
            }
            Request::Say { friend, room, text } => self.say(friend, room, &text).await,
            Request::Read { room, message } => {
                if let Err(e) = i.api.mark_read(&room, &message).await {
                    tracing::warn!("mark as read: {e}");
                }
            }
            Request::Image { key, width, height, canvas } => {
                let _slot = i.image_slots.acquire().await;
                let data = self.image(&key).await;
                if let Err(e) = &data {
                    tracing::debug!("image {key:?}: {e}");
                }
                let picture = match data {
                    Ok(Some(data)) => art::encode(*canvas, data, width, height).await,
                    _ => None,
                };
                self.send(Event::Image(key, width, height, picture));
            }
            Request::InstallInfo { game, platform, language, library } => {
                let info = text(self.install_info(&game, platform, &language, library).await);
                self.send(Event::InstallInfo(game, platform, language, info));
            }
            Request::Enqueue(task) => {
                let title = task.title.clone();
                if !i.queue.add(task) {
                    self.toast(Level::Info, format!("{title} is already in the queue"));
                }
                self.send(Event::Downloads(i.queue.view()));
            }
            Request::Queue(id, op) => {
                if let Some(task) = i.queue.apply(&id, op) {
                    self.check("Clean up", self.installer().discard(&task));
                }
                self.send(Event::Downloads(i.queue.view()));
            }
            Request::Uninstall(id, everything) => self.uninstall(id, everything).await,
            Request::CheckUpdates => self.check_updates(true).await,
            Request::PlayTasks(id) => {
                let tasks = i.db.installed(&id).and_then(|g| {
                    let game = g.ok_or_else(|| Error::other("The game is not installed"))?;
                    task::play_tasks(&game)
                });
                match tasks {
                    Ok(t) => {
                        let names = t.into_iter().map(|t| util::clean(&t.name)).collect();
                        self.send(Event::PlayTasks(id, names));
                    }
                    Err(e) => self.fail("Start options", &e),
                }
            }
            Request::Launch { game, task, skip_saves } => {
                if let Err(e) = self.launch(&game, task, skip_saves).await {
                    self.fail("Launch", &e);
                }
            }
            Request::SyncSaves(id, direction) => self.sync_now(&id, direction).await,
            Request::Options(id) => {
                let options = self.options(&id);
                self.send(Event::Options(id, options));
            }
            Request::SetOptions(id, options) => {
                self.check("Settings", i.db.set(&format!("options/{id}"), &options));
            }
            Request::SetSettings(settings) => {
                self.check("Settings", i.db.set(SETTINGS, &settings));
                *lock(&i.settings) = *settings;
            }
            Request::InstallTool(tool) => {
                self.check(tool.label(), self.install_tool(tool).await);
            }
            Request::Log(id) => {
                let path = i.paths.game_log(&id);
                let data = std::fs::read(&path).unwrap_or_default();
                let start = data.len().saturating_sub(200_000);
                let body = String::from_utf8_lossy(&data[start..]).into_owned();
                self.send(Event::Log(path.display().to_string(), body));
            }
        }
    }

    // Account ---------------------------------------------------------------

    async fn start(&self) {
        self.library();
        self.tool_state();
        self.send(Event::Downloads(self.0.queue.view()));
        if self.0.api.auth.is_logged_in().await {
            if let Ok(Some((name, country, currency))) =
                self.0.db.get::<(String, String, String)>(USER)
            {
                let id = self.0.api.auth.user_id().await.unwrap_or_default();
                self.set_user(Some(User { id, name, country, currency }));
            }
            self.refresh(false).await;
            if self.settings().check_updates {
                self.check_updates(false).await;
            }
        } else {
            self.set_user(None);
        }
    }

    fn set_user(&self, user: Option<User>) {
        lock(&self.0.user).clone_from(&user);
        let mut news = lock(&self.0.news);
        if user.is_none() {
            if let Some(task) = news.take() {
                task.abort();
            }
        } else if news.as_ref().is_none_or(tokio::task::JoinHandle::is_finished) {
            let me = self.clone();
            *news = Some(tokio::spawn(async move { me.news().await }));
        }
        drop(news);
        self.send(Event::User(user));
        self.send(Event::Website(self.0.api.on_website()));
    }

    async fn refresh(&self, announce: bool) {
        if !self.0.api.auth.is_logged_in().await {
            if announce {
                self.toast(Level::Info, "Sign in to load your library");
            }
            return;
        }
        let load = async {
            let user = self.0.api.user().await?;
            self.0.db.set(USER, &(&user.name, &user.country, &user.currency))?;
            self.set_user(Some(user));
            let games = self.0.api.library().await?;
            self.0.db.replace_games(&games)
        };
        match load.await {
            Ok(()) => {
                self.library();
                if announce {
                    self.toast(Level::Good, "Library is up to date");
                }
                self.report_playtime().await;
            }
            Err(e) => {
                if matches!(e, Error::LoginExpired) {
                    self.set_user(None);
                }
                self.fail("Library", &e);
            }
        }
        if announce {
            self.wishlist().await;
        }
    }

    async fn wishlist(&self) {
        let load = async {
            let ids = self.0.api.wishlist_ids().await?;
            self.0.api.products(&ids, &self.locale()).await
        };
        self.send(Event::Wishlist(text(load.await)));
    }

    async fn login(&self) {
        match self.window(Api::login_url(), Purpose::Login, "Signing in").await {
            Ok(Some(code)) => self.check("Sign in", self.finish_login(&code).await),
            Ok(None) => self.toast(Level::Info, "The sign-in window was closed"),
            Err(e) => self.fail("Sign in", &e),
        }
    }

    async fn finish_login(&self, code: &str) -> Result<()> {
        self.0.api.auth.login_with_code(code).await?;
        self.signed_in().await;
        Ok(())
    }

    /// Sign in on the website, for profiles.
    async fn website(&self) {
        let label = "Signing in on gog.com";
        match self.window(browser::WEBSITE_LOGIN, Purpose::Website, label).await {
            Ok(Some(session)) => match self.0.api.enter_website(&session).await {
                Ok(()) => self.toast(Level::Good, "You see profiles like on gog.com now"),
                Err(e) => self.fail("gog.com", &e),
            },
            Ok(None) => self.toast(Level::Info, "The sign-in window was closed"),
            Err(e) => self.fail("gog.com", &e),
        }
        self.send(Event::Website(self.0.api.on_website()));
    }

    /// Serve the page for phones until a login arrives or the dialog closes.
    async fn phone_login(&self, mut closed: oneshot::Receiver<()>) {
        let mut phone = match phone::open().await {
            Ok(Some(p)) => p,
            Ok(None) => return,
            Err(e) => return tracing::warn!("phone page: {e}"),
        };
        self.send(Event::Phone(Some(phone.url.clone())));
        let end = tokio::time::sleep(phone::OPEN_FOR);
        tokio::pin!(end);
        loop {
            let (code, answer) = tokio::select! {
                Some(c) = phone.codes.recv() => c,
                _ = &mut closed => return,
                () = &mut end => return self.send(Event::Phone(None)),
            };
            let result = self.0.api.auth.login_with_code(&code).await;
            let _ = answer.send(result.is_ok());
            match result {
                Ok(()) => {
                    drop(phone);
                    self.send(Event::PhoneDone);
                    return self.signed_in().await;
                }
                Err(e) => self.fail("Sign in", &e),
            }
        }
    }

    async fn signed_in(&self) {
        // It may belong to another account.
        self.0.api.leave_website();
        self.refresh(false).await;
        let name = lock(&self.0.user).as_ref().map(|u| u.name.clone()).unwrap_or_default();
        self.toast(Level::Good, format!("Signed in as {name}"));
        self.wishlist().await;
    }

    async fn logout(&self) {
        self.check("Sign out", self.0.api.auth.logout().await);
        self.check("Sign out", self.0.db.clear_account());
        self.0.api.leave_website();
        browser::clear(&self.0.paths);
        self.set_user(None);
        self.library();
        self.toast(Level::Info, "Signed out. Installed games stay on this computer");
    }

    async fn checkout(&self, slug: &str) -> Result<()> {
        let url = Api::checkout_url(slug)?;
        let before = self.0.db.games()?.len();
        self.window(&url, Purpose::Checkout, "GOG checkout").await?;
        self.refresh(false).await;
        self.wishlist().await;
        let new = self.0.db.games()?.len().saturating_sub(before);
        if new > 0 {
            self.toast(Level::Good, format!("{new} new in your library"));
        }
        Ok(())
    }

    /// Playing times from the last month, and whether they are getting old.
    fn known_times(&self, id: &str) -> Option<(TimeToBeat, bool)> {
        let (at, times): (i64, TimeToBeat) = self.0.db.get(&format!("times/{id}")).ok()??;
        Some((times, util::now() - at > 30 * 86400))
    }

    async fn times(&self, id: &str, slug: &str) -> Result<TimeToBeat> {
        let page = if slug.is_empty() { None } else { self.0.api.store_page(slug).await? };
        // Games that left the store lead to other pages.
        let times = page.filter(|(found, _)| found == id).map(|p| p.1).unwrap_or_default();
        self.0.db.set(&format!("times/{id}"), &(util::now(), &times))?;
        Ok(times)
    }

    /// Games open inside gogtty, everything else in the browser window.
    async fn open_link(&self, url: &str) -> Result<()> {
        if let Some(slug) = util::game_slug(url) {
            self.toast(Level::Info, "Opening the game page");
            if let Some((id, _)) = self.0.api.store_page(&slug).await?
                && let Some(item) = self.0.api.products(&[id], &self.locale()).await?.pop()
            {
                self.send(Event::Open(Box::new(item)));
                return Ok(());
            }
        }
        self.window(url, Purpose::Page, "Web page").await?;
        Ok(())
    }

    // Friends ----------------------------------------------------------------

    /// Load everything about friends. Only the list itself is essential.
    async fn friends(&self) {
        let api = &self.0.api;
        let (friends, received, sent) =
            tokio::join!(api.friends(), api.invites(false), api.invites(true));
        let optional = |list: Result<Vec<Friend>>| {
            list.unwrap_or_else(|e| {
                tracing::warn!("friend requests: {e}");
                Vec::new()
            })
        };
        let (received, sent) = (optional(received), optional(sent));
        let ids: Vec<String> =
            friends.as_ref().map(|l| l.iter().map(|f| f.id.clone()).collect()).unwrap_or_default();
        self.send(Event::Circle(text(friends.map(|friends| Circle { friends, received, sent }))));
        if ids.is_empty() {
            return;
        }
        let (rooms, online) = tokio::join!(api.rooms(), api.presence(&ids));
        match rooms {
            Ok(rooms) => self.send(Event::Rooms(rooms)),
            Err(e) => tracing::warn!("chats: {e}"),
        }
        match online {
            Ok(online) => self.send(Event::Presence(online)),
            Err(e) => tracing::warn!("who is online: {e}"),
        }
    }

    async fn bond(&self, user: &Friend, bond: Bond) {
        let (api, id, name) = (&self.0.api, &user.id, &user.name);
        let (result, message) = match bond {
            Bond::Invite => (api.invite(id).await, format!("Friend request sent to {name}")),
            Bond::Accept => {
                (api.accept_invite(id).await, format!("You and {name} are friends now"))
            }
            Bond::Decline => {
                (api.decline_invite(id).await, format!("Request from {name} declined"))
            }
            Bond::Cancel => (api.cancel_invite(id).await, format!("Request to {name} cancelled")),
            Bond::Remove => {
                (api.remove_friend(id).await, format!("{name} is no longer your friend"))
            }
        };
        match result {
            Ok(()) => self.toast(Level::Good, message),
            Err(e) => self.fail(name, &e),
        }
        // Also after a failure, the list may have been out of date.
        self.friends().await;
    }

    async fn room(&self, friend: &str, known: Option<String>) -> Result<String> {
        match known {
            Some(room) => Ok(room),
            None => self.0.api.room_with(friend).await,
        }
    }

    async fn say(&self, friend: String, room: Option<String>, message: &str) {
        let api = &self.0.api;
        let room = match self.room(&friend, room).await {
            Ok(room) => room,
            Err(e) => {
                let answer = Err(e.to_string());
                return self.send(Event::Said { friend, room: None, answer });
            }
        };
        let sent = api.send_message(&room, message).await;
        // Without the message in the answer it has to be looked up.
        let missing = matches!(sent, Ok(None));
        if missing && let Ok(messages) = api.messages(&room, None).await {
            let answer = Ok((room.clone(), messages));
            self.send(Event::Messages { friend: friend.clone(), older: false, answer });
        }
        self.send(Event::Said { friend, room: Some(room), answer: text(sent) });
    }

    /// Stay connected for news until the user signs out.
    async fn news(&self) {
        const SHORT: Duration = Duration::from_secs(5);
        const LONG: Duration = Duration::from_secs(300);
        let mut pause = SHORT;
        let mut loaded = false;
        loop {
            match self.connect().await {
                Ok(mut pusher) => {
                    self.send(Event::Live(true));
                    // Includes what happened while there was no connection.
                    self.friends().await;
                    self.report_playtime().await;
                    loaded = true;
                    let since = std::time::Instant::now();
                    let end = loop {
                        match pusher.next().await {
                            Ok(Some(news)) => self.send(Event::News(news)),
                            Ok(None) => break "closed by GOG".to_owned(),
                            Err(e) => break e.to_string(),
                        }
                    };
                    tracing::info!("live updates: {end}");
                    self.send(Event::Live(false));
                    if since.elapsed() > Duration::from_secs(60) {
                        pause = SHORT;
                    }
                }
                Err(Error::NotLoggedIn | Error::LoginExpired) => return,
                Err(e) => tracing::info!("live updates: {e}"),
            }
            if !loaded {
                loaded = true;
                self.friends().await;
            }
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(LONG);
        }
    }

    async fn connect(&self) -> Result<Pusher> {
        let api = &self.0.api;
        let token = api.auth.token().await?;
        match Pusher::connect(&api.endpoints, &token).await {
            Err(Error::Http { status: 401, .. }) => {
                Pusher::connect(&api.endpoints, &api.auth.refresh().await?).await
            }
            other => other,
        }
    }

    // Windows and games ------------------------------------------------------

    fn runner(&self, use_gamescope: bool) -> Result<Runner<'_>> {
        let s = self.settings();
        let extra = shell_split(&s.gamescope_args)?;
        Ok(Runner {
            gogtty: std::env::current_exe().at("gogtty")?,
            session: &self.0.session,
            paths: &self.0.paths,
            gamescope: gamescope::Options {
                output: s.output,
                refresh: s.refresh,
                adaptive_sync: s.adaptive_sync,
                mouse: s.mouse_ui,
                extra,
                ..gamescope::Options::default()
            },
            use_gamescope,
        })
    }

    /// Run something that needs the screen. On a console the UI has to let go
    /// of the terminal first.
    async fn on_screen<T>(&self, work: impl Future<Output = T>) -> T {
        if !self.0.session.is_tty() {
            return work.await;
        }
        let (tx, rx) = oneshot::channel();
        self.send(Event::Suspend(tx));
        let _ = rx.await;
        let result = work.await;
        self.send(Event::Resume);
        result
    }

    async fn window(&self, url: &str, purpose: Purpose, label: &str) -> Result<Option<String>> {
        let _screen = self.0.screen.try_lock().map_err(|_| busy())?;
        let runner = self.runner(false)?;
        self.send(Event::Activity(Some(label.into())));
        let result = self.on_screen(browser::show(&runner, url, purpose)).await;
        self.send(Event::Activity(None));
        result
    }

    fn options(&self, id: &str) -> GameOptions {
        self.0.db.get(&format!("options/{id}")).ok().flatten().unwrap_or_default()
    }

    async fn launch(&self, id: &str, index: usize, skip_saves: bool) -> Result<()> {
        let i = &self.0;
        let _screen = i.screen.try_lock().map_err(|_| busy())?;
        let game = i.db.installed(id)?.ok_or_else(|| Error::other("The game is not installed"))?;
        if i.queue.is_running(id) {
            return Err(Error::other("Wait until the download has finished"));
        }
        if i.session == Session::Remote {
            return Err(Error::other("Games need a console or a desktop, not a remote shell"));
        }
        let missing = |tool| i.tools.program(tool).is_none();
        if !cfg!(windows)
            && game.platform == Platform::Windows
            && (missing(Tool::Umu) || missing(Tool::Proton))
        {
            self.send(Event::ToolsMissing(id.into()));
            return Ok(());
        }
        let result = self.play(&game, index, skip_saves).await;
        self.send(Event::Activity(None));
        self.library();
        result
    }

    async fn play(&self, game: &Installed, index: usize, skip_saves: bool) -> Result<()> {
        let i = &self.0;
        let id = &game.game_id;
        let settings = self.settings();
        let options = self.options(id);
        let online = i.api.auth.is_logged_in().await;
        let saves = online && !skip_saves && options.cloud_saves.unwrap_or(settings.cloud_saves);

        let mut tasks = task::play_tasks(game)?;
        if index >= tasks.len() {
            return Err(Error::other("This start option no longer exists"));
        }
        let task = tasks.swap_remove(index);

        if saves {
            self.send(Event::Activity(Some(format!("{}: syncing saves", game.title))));
            match self.sync(game, Direction::Both).await {
                Ok(Some(r)) if !r.conflicts.is_empty() => {
                    self.send(Event::SaveConflict(id.clone(), r.conflicts));
                    return Ok(());
                }
                Ok(_) => {}
                // Playing offline must stay possible.
                Err(e) => self.fail("Cloud saves", &e),
            }
        }

        self.send(Event::Activity(Some(format!("{}: starting", game.title))));
        let mut plan = Plan { log: Some(i.paths.game_log(id)), ..Plan::default() };
        let mut proton = None;
        let windows = game.platform == Platform::Windows;
        if windows && !cfg!(windows) {
            let prefix = i.paths.prefix(id);
            std::fs::create_dir_all(&prefix).at(&prefix)?;
            let umu = i.tools.program(Tool::Umu).unwrap_or_default();
            proton = Some(Proton::new(umu, &i.tools.dir(Tool::Proton), &prefix, id));
        }
        plan.main = game_step(&task, game.platform, &options, proton.as_ref())?;
        let galaxy = settings.galaxy && online;
        plan.record = Some(Record {
            database: i.paths.database(),
            game: id.clone(),
            user: if galaxy { i.api.auth.user_id().await } else { None },
        });
        if windows {
            let manifest = Manifest::load(&i.paths.manifest(id))?;
            let redist = if manifest.dependencies.is_empty() {
                Vec::new()
            } else {
                manifest::v2::redist_list(&i.api).await.unwrap_or_default()
            };
            let service = i.tools.dummy_service().filter(|_| galaxy);
            plan.setup = Context {
                game,
                manifest: &manifest,
                redist: &redist,
                paths: &i.paths,
                proton: proton.as_ref(),
                dummy_service: service.as_deref(),
            }
            .steps();
        }

        let console = i.session.is_tty();
        let mouse = options.mouse.unwrap_or(settings.mouse_games);
        // Only gamescope can scale a game and change the mouse for it.
        let use_gamescope = options.resolution.is_some()
            || mouse != 100
            || options.gamescope.unwrap_or(settings.desktop_gamescope);
        let in_gamescope = use_gamescope || console;
        let wanted = if console { settings.output.as_str() } else { "" };
        let monitor = display::choose(&display::outputs(), wanted);
        let fps = options
            .fps
            .unwrap_or_else(|| monitor.map_or(0, |m| m.limit(console, settings.refresh)));
        let hud = which("mangohud").is_some();
        let limited = fps == 0 || limit_frames(&mut plan.main, game.platform, fps, hud);
        if options.mangohud && !in_gamescope {
            if which("mangohud").is_none() {
                return Err(Error::other("MangoHud is not installed"));
            }
            if game.platform == Platform::Linux && fps > 0 {
                // Already there for the limit, it only has to become visible.
                if let Some(config) = plan.main.env.get_mut("MANGOHUD_CONFIG") {
                    *config = config.replace("no_display,", "");
                }
            } else {
                plan.main.argv.insert(0, "mangohud".into());
            }
        }
        if game.platform == Platform::Linux {
            plan.main.argv = foreign(plan.main.argv);
        }
        let mut runner = self.runner(use_gamescope)?;
        runner.gamescope.mangoapp = options.mangohud;
        runner.gamescope.resolution = options.resolution;
        runner.gamescope.mouse = mouse;
        runner.gamescope.framerate = if limited { 0 } else { fps };

        let mut helper = None;
        if galaxy
            && windows
            && let Some(program) = i.tools.program(Tool::Comet)
        {
            let start = async {
                let token = i.api.auth.token().await?;
                let name = lock(&i.user).as_ref().map(|u| u.name.clone()).unwrap_or_default();
                comet::start(&program, &token, &name, &i.paths).await
            };
            match start.await {
                Ok(c) => helper = Some(c),
                Err(e) => self.fail("Achievements", &e),
            }
        }
        let label =
            if plan.setup.is_empty() { "running" } else { "first-time setup, then running" };
        self.send(Event::Activity(Some(format!("{}: {label}", game.title))));
        let finished = {
            let game = self.on_screen(runner.run(plan));
            let status = self.show_playing(id);
            tokio::pin!(game, status);
            // Trouble with this must not end the wait for the game.
            let time = || i.db.playtimes().ok().and_then(|p| p.get(id).copied());
            let mut shown = time();
            // The first count comes after the setup, with the game itself.
            let mut playing = false;
            let mut clock = tokio::time::interval(Duration::from_secs(5));
            let end = loop {
                tokio::select! {
                    end = &mut game => break end,
                    () = &mut status, if playing && online => {}
                    _ = clock.tick() => {
                        let now = time();
                        if now != shown {
                            shown = now;
                            playing = true;
                            self.library();
                        }
                    }
                }
            };
            if playing && online && self.settings().status {
                let me = self.clone();
                tokio::spawn(async move {
                    if let Err(e) = me.0.api.clear_status().await {
                        tracing::info!("online status: {e}");
                    }
                });
            }
            end
        };
        if let Some(c) = helper {
            c.stop().await;
        }
        let Finished { played, code } = finished?;
        self.library();
        let me = self.clone();
        tokio::spawn(async move { me.report_playtime().await });
        match code {
            Some(0) => {}
            None => self.toast(Level::Error, format!("{} did not start. See its log", game.title)),
            // Many Windows games end with odd codes. Only quick exits matter.
            Some(c) if played < Duration::from_secs(20) => self.toast(
                Level::Error,
                format!(
                    "{} ended after {}s with code {c}. See its log",
                    game.title,
                    played.as_secs()
                ),
            ),
            Some(_) => {}
        }
        if saves {
            self.send(Event::Activity(Some(format!("{}: uploading saves", game.title))));
            match self.sync(game, Direction::Both).await {
                Ok(Some(r)) if !r.conflicts.is_empty() => {
                    self.toast(Level::Error, "Saves changed on another computer meanwhile");
                    self.send(Event::SaveConflict(id.clone(), r.conflicts));
                }
                Ok(Some(r)) if r.uploaded > 0 => {
                    self.toast(Level::Good, format!("{} save files uploaded", r.uploaded));
                }
                Ok(_) => {}
                Err(e) => self.fail("Cloud saves", &e),
            }
        }
        Ok(())
    }

    // Playtime, cloud saves and achievements ----------------------------------

    /// Show friends the running game. Never ends by itself.
    async fn show_playing(&self, game: &str) {
        loop {
            let mut pause = Duration::from_secs(60);
            if self.settings().status {
                match self.0.api.set_playing(game).await {
                    // GOG wants to hear from its clients every five minutes.
                    Ok(()) => pause *= 4,
                    Err(e) => tracing::info!("online status: {e}"),
                }
            }
            tokio::time::sleep(pause).await;
        }
    }

    /// Tell GOG about all sessions it has not heard of. What fails stays in the
    /// database for the next time: after a game, at the start, or as soon as
    /// there is a connection again.
    async fn report_playtime(&self) {
        let i = &self.0;
        if !self.settings().galaxy {
            return;
        }
        let _reporting = i.reporting.lock().await;
        let Some(user) = i.api.auth.user_id().await else { return };
        let sessions = match i.db.ended_sessions(&user, util::now()) {
            Ok(s) => s,
            Err(e) => return tracing::warn!("playtime: {e}"),
        };
        for s in sessions {
            let minutes = s.seconds / 60;
            // GOG has no smaller unit.
            if minutes > 0 {
                match i.api.report_session(&s.game, s.start, minutes).await {
                    Ok(()) => tracing::info!("told GOG about {minutes} minutes in {}", s.game),
                    Err(e @ Error::Http { .. }) => {
                        tracing::warn!("playtime of {}: {e}", s.game);
                        continue;
                    }
                    Err(e) => return tracing::info!("playtime has to wait: {e}"),
                }
            }
            if let Err(e) = i.db.remove_session(s.id) {
                return tracing::warn!("playtime: {e}");
            }
        }
    }

    /// `None` if the game has no cloud saves.
    async fn sync(&self, game: &Installed, direction: Direction) -> Result<Option<Report>> {
        let i = &self.0;
        let id = &game.game_id;
        // GOG only describes save locations of Windows builds.
        if game.platform != Platform::Windows {
            return Ok(None);
        }
        let Some((client, secret)) = self.credentials(id).await? else { return Ok(None) };
        let Some(locations) = saves::locations(&i.api, &client).await? else { return Ok(None) };
        let mut total = Report::default();
        for location in &locations {
            let root = saves::resolve(&location.location, &game.path, &i.paths.prefix(id))?;
            let sync = saves::Sync {
                api: &i.api,
                db: &i.db,
                game: id,
                client_id: &client,
                client_secret: &secret,
                backup: i.paths.save_backups(id),
            };
            let r = sync.run(location, &root, direction).await?;
            total.uploaded += r.uploaded;
            total.downloaded += r.downloaded;
            total.deleted += r.deleted;
            total.conflicts.extend(r.conflicts);
        }
        Ok(Some(total))
    }

    async fn sync_now(&self, id: &str, direction: Direction) {
        let Ok(_screen) = self.0.screen.try_lock() else {
            return self.toast(Level::Error, busy().to_string());
        };
        let work = async {
            let game = self
                .0
                .db
                .installed(id)?
                .ok_or_else(|| Error::other("The game is not installed"))?;
            self.send(Event::Activity(Some(format!("{}: syncing saves", game.title))));
            self.sync(&game, direction).await
        };
        let result = work.await;
        self.send(Event::Activity(None));
        match result {
            Ok(None) => self.toast(Level::Info, "This game has no cloud saves"),
            Ok(Some(r)) if !r.conflicts.is_empty() => {
                self.send(Event::SaveConflict(id.into(), r.conflicts));
            }
            Ok(Some(r)) if r.uploaded + r.downloaded + r.deleted == 0 => {
                self.toast(Level::Good, "Saves are in sync");
            }
            Ok(Some(r)) => self.toast(
                Level::Good,
                format!("Saves synced: {} up, {} down", r.uploaded, r.downloaded),
            ),
            Err(e) => self.fail("Cloud saves", &e),
        }
    }

    async fn credentials(&self, id: &str) -> Result<Option<(String, String)>> {
        if let Ok(m) = Manifest::load(&self.0.paths.manifest(id))
            && let (Some(c), Some(s)) = (m.client_id, m.client_secret)
        {
            return Ok(Some((c, s)));
        }
        manifest::game_credentials(&self.0.api, id).await
    }

    async fn achievements(&self, id: &str) -> Result<Vec<gog_core::models::Achievement>> {
        match self.credentials(id).await? {
            Some((client, secret)) => self.0.api.achievements(&client, &secret).await,
            None => Ok(Vec::new()),
        }
    }

    // Files ------------------------------------------------------------------

    async fn image(&self, key: &ImageKey) -> Result<Option<Vec<u8>>> {
        let i = &self.0;
        let url = match key {
            ImageKey::Url(url) => url.clone(),
            ImageKey::Cover(id, fallback) => {
                let known = format!("cover/{id}");
                let url = match i.db.get::<String>(&known)? {
                    Some(url) => Some(url),
                    None => {
                        let found = i.api.vertical_cover(id).await?;
                        if let Some(url) = &found {
                            i.db.set(&known, url)?;
                        }
                        found
                    }
                };
                match url.or_else(|| fallback.clone()) {
                    Some(url) => url,
                    None => match i.api.box_art(id).await? {
                        Some(url) => url,
                        None => return Ok(None),
                    },
                }
            }
        };
        i.images.fetch(&url).await.map(Some)
    }

    async fn install_info(
        &self,
        id: &str,
        platform: Platform,
        language: &str,
        library: PathBuf,
    ) -> Result<InstallInfo> {
        let owned = self.0.api.owned_ids().await?.into_iter().collect();
        let m = manifest::fetch(&self.0.api, id, platform, language, &owned).await?;
        Ok(InstallInfo {
            download: m.download_size(),
            disk: m.total_size(),
            free: util::free_space(&library),
            language: m.language,
        })
    }

    async fn uninstall(&self, id: String, everything: bool) {
        // A running game must not lose its files.
        let Ok(_screen) = self.0.screen.try_lock() else {
            return self.toast(Level::Error, busy().to_string());
        };
        if self.0.queue.is_running(&id) {
            return self.toast(Level::Error, "Cancel the download first");
        }
        let installer = self.installer();
        let job = {
            let id = id.clone();
            tokio::task::spawn_blocking(move || installer.uninstall(&id, everything))
        };
        match job.await {
            Ok(Ok(())) => self.toast(Level::Good, "Uninstalled"),
            Ok(Err(e)) => self.fail("Uninstall", &e),
            Err(e) => self.fail("Uninstall", &Error::other(e.to_string())),
        }
        self.0.queue.apply(&id, QueueOp::Clear);
        self.send(Event::Downloads(self.0.queue.view()));
        self.library();
    }

    async fn check_updates(&self, announce: bool) {
        let installer = self.installer();
        let games = self.0.db.all_installed().unwrap_or_default();
        let mut found = 0;
        for game in &games {
            match installer.check_update(game).await {
                Ok(update) => found += usize::from(update.is_some()),
                Err(e) if announce => self.fail(&game.title, &e),
                Err(e) => tracing::warn!("update check for {}: {e}", game.game_id),
            }
        }
        self.library();
        match found {
            0 if announce => self.toast(Level::Good, "All games are up to date"),
            0 => {}
            1 => self.toast(Level::Info, "1 game has an update"),
            n => self.toast(Level::Info, format!("{n} games have updates")),
        }
    }

    async fn install_tool(&self, tool: Tool) -> Result<()> {
        let i = &self.0;
        let _one = i.installing.lock().await;
        let progress = Arc::new(ToolProgress::default());
        let versions = Tool::ALL.iter().map(|t| (*t, i.tools.version(*t))).collect::<Vec<_>>();
        let job = i.tools.install(tool, progress.clone());
        tokio::pin!(job);
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        let result = loop {
            tokio::select! {
                r = &mut job => break r,
                _ = tick.tick() => self.send(Event::Tools(ToolState {
                    versions: versions.clone(),
                    busy: Some((
                        tool,
                        progress.done.load(Relaxed),
                        progress.total.load(Relaxed),
                    )),
                })),
            }
        };
        self.tool_state();
        let version = result?;
        self.toast(Level::Good, format!("{} {version} is ready", tool.label()));
        Ok(())
    }
}

fn busy() -> Error {
    Error::other("A game or window is still open")
}

fn shell_split(s: &str) -> Result<Vec<String>> {
    gog_run::launch::split_words(s, "the gamescope arguments")
}
