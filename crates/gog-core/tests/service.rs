//! Runs the whole core against the local stand-in for GOG.

mod mock;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

use gog_core::api::{Api, Locale, StoreQuery};
use gog_core::db::Db;
use gog_core::download::{Outcome, Progress};
use gog_core::endpoints::Endpoints;
use gog_core::install::{Action, Installer, Task};
use gog_core::models::{ActivityKind, Friend, Platform};
use gog_core::paths::Paths;
use gog_core::pusher::{News, Pusher};
use gog_core::saves::{self, Direction, Report, Sync};
use gog_core::{Error, manifest};
use mock::Mock;
use tokio_util::sync::CancellationToken;

struct World {
    mock: Mock,
    installer: Installer,
    dir: tempfile::TempDir,
}

impl World {
    async fn new() -> Self {
        let mock = Mock::new();
        let base = mock.serve(0).await;
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path()).unwrap();
        let api = Api::new(&paths, Endpoints::single(&base)).unwrap();
        api.auth.login_with_code("good-code").await.unwrap();
        let db = Db::open(&paths.database()).unwrap();
        Self { mock, installer: Installer { api, db, paths }, dir }
    }

    fn task(&self, id: &str, action: Action) -> Task {
        Task {
            game_id: id.into(),
            title: "Mock".into(),
            action,
            platform: if id == "1002" { Platform::Linux } else { Platform::Windows },
            language: "de-DE".into(),
            library: self.dir.path().join("games"),
        }
    }

    async fn run(&self, id: &str, action: Action) -> gog_core::Result<(Outcome, Arc<Progress>)> {
        let progress = Arc::new(Progress::default());
        let outcome = self
            .installer
            .run(&self.task(id, action), 4, progress.clone(), CancellationToken::new())
            .await?;
        assert_eq!(progress.done.load(Relaxed), progress.total.load(Relaxed));
        Ok((outcome, progress))
    }
}

fn check_quest(root: &Path, build: usize) {
    for (path, want) in mock::quest_files(build) {
        let rel = gog_core::util::safe_relative(path).unwrap();
        let file = gog_core::util::resolve_case(root, &rel);
        assert!(std::fs::read(&file).unwrap() == want, "{path} differs");
    }
}

/// Nobody else can read the file. On Windows its directory takes care of that.
fn assert_private(file: &Path) {
    let info = file.metadata().unwrap();
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&info.permissions()) & 0o777, 0o600);
    assert!(info.is_file());
}

#[tokio::test]
async fn login_and_account() {
    let w = World::new().await;
    let api = &w.installer.api;
    assert!(api.auth.login_with_code("bad").await.is_err());
    assert_eq!(api.user().await.unwrap().name, "tester");

    let titles: Vec<String> = api.library().await.unwrap().into_iter().map(|g| g.title).collect();
    assert_eq!(titles, ["Mock Quest", "Mock Racer"]);

    // The server forgets the access token: one refresh fixes it.
    w.mock.lock().tokens += 1;
    assert_eq!(api.owned_ids().await.unwrap().len(), 3);

    assert_private(&w.installer.paths.auth());

    // A second client starts logged in.
    let again = Api::new(&w.installer.paths, api.endpoints.clone()).unwrap();
    assert!(again.auth.is_logged_in().await);
    again.auth.logout().await.unwrap();
    assert!(!w.installer.paths.auth().exists());
    assert!(matches!(again.owned_ids().await, Err(Error::NotLoggedIn)));
}

#[tokio::test]
async fn store_wishlist_and_achievements() {
    let w = World::new().await;
    let api = &w.installer.api;
    let locale = Locale { country: "DE".into(), currency: "EUR".into(), ..Locale::default() };

    let page = api.catalog(&StoreQuery::default(), &locale).await.unwrap();
    assert_eq!((page.items.len(), page.pages, page.total), (8, 3, 24));
    let price = page.items[0].price.clone().unwrap();
    assert_eq!((price.discount, price.free), (50, false));

    assert_eq!(api.wishlist_ids().await.unwrap(), ["2001"]);
    assert_eq!(api.set_wishlisted("2002", true).await.unwrap().len(), 2);
    api.set_wishlisted("2001", false).await.unwrap();
    assert!(api.set_wishlisted("2002", false).await.unwrap().is_empty());

    let items = api.products(&["2002".into(), "2001".into()], &locale).await.unwrap();
    assert_eq!(items[0].id, "2002");
    assert_eq!(items[0].price.as_ref().unwrap().final_price, "4.99 EUR");
    assert_eq!(items[0].price.as_ref().unwrap().discount, 75);

    let (id, secret) = manifest::game_credentials(api, "1001").await.unwrap().unwrap();
    let list = api.achievements(&id, &secret).await.unwrap();
    assert!(list[0].unlocked.is_some() && list[1].unlocked.is_none());

    api.set_playing("1001").await.unwrap();
    api.clear_status().await.unwrap();
    assert_eq!(w.mock.lock().social.status, [Some("1001".to_owned()), None]);

    // Also with an access token that has run out meanwhile.
    w.mock.lock().tokens += 1;
    api.report_session("1001", 1_790_000_000, 61).await.unwrap();
    let body = serde_json::json!({"session_date": 1_790_000_000, "time": 61});
    assert_eq!(w.mock.lock().sessions, [("1001".to_owned(), body)]);

    let d = api.details("1001", &locale).await.unwrap();
    assert_eq!(d.slug, "mock_1001");
    assert!(d.description.text.starts_with("A mock game. Its demo is "));
    let slug = gog_core::util::game_slug(&d.description.links[0]).unwrap();
    let (id, times) = api.store_page(&slug).await.unwrap().unwrap();
    assert_eq!((id.as_str(), times.main, times.complete), ("2003", Some(8.5), Some(31.0)));
    assert!(api.store_page("gone").await.unwrap().is_none());
}

fn names(list: &[Friend]) -> Vec<&str> {
    list.iter().map(|f| f.name.as_str()).collect()
}

#[tokio::test]
async fn friends_and_requests() {
    let w = World::new().await;
    let api = &w.installer.api;
    let friends = api.friends().await.unwrap();
    assert_eq!(names(&friends), ["Ada", "zoe"]);
    assert_eq!(friends[0].avatar.as_deref(), Some("https://images.gog.com/ada_2x.jpg"));

    // The list of requests has ids only, names are looked up.
    let received = api.invites(false).await.unwrap();
    assert_eq!(names(&received), ["Eve"]);
    assert!(api.invites(true).await.unwrap().is_empty());

    api.invite("9").await.unwrap();
    assert_eq!(names(&api.invites(true).await.unwrap()), ["Bob"]);
    let again = api.invite("9").await.unwrap_err().to_string();
    assert_eq!(again, "You already sent this user a request");
    assert!(api.invite("7").await.unwrap_err().to_string().contains("already friends"));

    // The server decides how to cancel, and whether it does.
    for route in ["friends", "invites"] {
        w.mock.lock().social.cancel = route;
        api.cancel_invite("9").await.unwrap();
        assert!(api.invites(true).await.unwrap().is_empty(), "{route}");
        assert!(api.cancel_invite("9").await.unwrap_err().to_string().contains("not open"));
        api.invite("9").await.unwrap();
    }
    w.mock.lock().social.cancel = "";
    assert!(api.cancel_invite("9").await.is_err());
    assert!(api.cancel_invite("7").await.is_err(), "never ends a friendship");
    assert_eq!(names(&api.friends().await.unwrap()), ["Ada", "zoe"]);

    api.accept_invite("10").await.unwrap();
    assert_eq!(names(&api.friends().await.unwrap()), ["Ada", "Eve", "zoe"]);
    assert!(api.invites(false).await.unwrap().is_empty());
    assert!(api.decline_invite("10").await.unwrap_err().to_string().contains("not exist"));
    api.remove_friend("10").await.unwrap();
    assert_eq!(names(&api.friends().await.unwrap()), ["Ada", "zoe"]);
    assert!(api.remove_friend("../7").await.is_err());

    let ids = ["7".to_owned(), "8".to_owned()];
    let online = api.presence(&ids).await.unwrap();
    assert_eq!(online.len(), 1);
    assert_eq!(online["7"].game.as_deref(), Some("1001"));
    assert_eq!(online["7"].text, "Level 2");
}

#[tokio::test]
async fn profiles() {
    let w = World::new().await;
    let api = &w.installer.api;
    let p = api.profile("ada").await.unwrap();
    assert_eq!((p.user.id.as_str(), p.user.name.as_str()), ("7", "Ada"));
    assert_eq!((p.since.as_str(), p.friends_since.as_str()), ("2015-12-04", "2020-11-26"));
    assert_eq!(p.bio, "I count\nthings.");
    assert_eq!((p.stats.games, p.stats.achievements, p.stats.hours), (Some(341), None, Some(5)));
    assert_eq!(p.color, Some([49, 46, 28]));
    assert_eq!((p.recent.len(), p.recent[0].seconds), (1, 5400));
    assert_eq!(p.achievements[0].name, "Night Owl");
    assert_eq!(names(&p.friends.iter().map(|f| f.0.clone()).collect::<Vec<_>>()), ["tester"]);
    // One entry of an unknown kind is left out.
    assert_eq!(p.activities.len(), 7);
    let ActivityKind::Topic { text, url, .. } = &p.activities[5].kind else {
        panic!("{:?}", p.activities[5])
    };
    assert_eq!(text, "Hello\nworld");
    assert_eq!(url, "https://www.gog.com/forum/general/hello");
    let ActivityKind::Earned(list) = &p.activities[0].kind else { panic!() };
    assert_eq!((list.len(), p.activities[0].time), (2, 1_606_445_030));
    assert_eq!(p.activities[0].game.as_ref().unwrap().0, "Mock Quest");

    let games = api.friend_games(&p.user).await.unwrap().unwrap();
    let titles: Vec<&str> = games.games.iter().map(|g| g.title.as_str()).collect();
    assert_eq!(titles, ["Mock Quest", "Never Played", "Another Quest"], "all pages");
    assert_eq!((games.total, games.games[0].seconds), (3, 5400));
    assert_eq!(games.games[0].achievements, Some(50.0));
    assert!(games.games[0].last_played > 0 && games.games[1].last_played == 0);

    let hidden = api.profile("zoe").await.unwrap();
    assert!(hidden.hidden && hidden.recent.is_empty());
    assert!(api.friend_games(&hidden.user).await.unwrap().is_none());
    let error = api.profile("nobody").await.unwrap_err().to_string();
    assert_eq!(error, "There is no GOG user called nobody");
}

/// With the session of the website, friends see more than strangers.
#[tokio::test]
async fn profiles_for_friends() {
    let w = World::new().await;
    let api = &w.installer.api;
    let user = api.user().await.unwrap();
    assert_eq!(user.id, "42", "the id chats and lists use, not the website's");
    let file = w.installer.paths.website();
    assert!(!api.on_website() && api.profile("tester").await.unwrap().hidden);
    for bad in ["", "session=\n"] {
        assert!(api.enter_website(bad).await.is_err());
    }
    w.mock.lock().social.logged_out = true;
    let error = api.enter_website(mock::social::SESSION).await.unwrap_err().to_string();
    assert_eq!(error, "You are not signed in on gog.com");
    assert!(!api.on_website() && !file.exists());

    w.mock.lock().social.logged_out = false;
    api.enter_website(mock::social::SESSION).await.unwrap();
    assert_private(&file);
    for name in ["zoe", "tester"] {
        let p = api.profile(name).await.unwrap();
        assert!(!p.hidden && p.recent[0].seconds == 5400, "{name}");
        assert_eq!(api.friend_games(&p.user).await.unwrap().unwrap().games.len(), 3);
    }
    // Some hide their profile from everybody. That does not end the session.
    assert!(api.profile("Eve").await.unwrap().hidden && api.on_website());

    // The website ends sessions at some point.
    w.mock.lock().social.logged_out = true;
    assert!(api.profile("zoe").await.unwrap().hidden);
    assert!(!api.on_website() && !file.exists());
}

#[tokio::test]
async fn chat() {
    let w = World::new().await;
    let api = &w.installer.api;
    let rooms = api.rooms().await.unwrap();
    assert_eq!(rooms.len(), 1, "groups are left out");
    assert_eq!((rooms[0].friend.as_str(), rooms[0].unread), ("7", 1));
    let room = api.room_with("7").await.unwrap();
    assert_eq!(room, rooms[0].id);

    let last = api.messages(&room, None).await.unwrap();
    assert_eq!(last.len(), 50);
    assert_eq!(last[49].text, "Old message 60");
    let older = api.messages(&room, Some(&last[0].id)).await.unwrap();
    assert_eq!((older.len(), older[0].text.as_str()), (10, "Old message 1"));
    api.mark_read(&room, &last[49].id).await.unwrap();
    assert_eq!(api.rooms().await.unwrap()[0].unread, 0);

    let sent = api.send_message(&room, "Hi \"Ada\"\nü").await.unwrap().unwrap();
    assert_eq!((sent.sender.as_str(), sent.text.as_str()), ("42", "Hi \"Ada\"\nü"));

    // An expired token is refreshed, but an error never sends twice.
    w.mock.lock().tokens += 1;
    api.send_message(&room, "second").await.unwrap();
    let before = w.mock.lock().social.posts;
    w.mock.lock().social.broken = true;
    assert!(api.send_message(&room, "third").await.is_err());
    assert_eq!(w.mock.lock().social.posts, before + 1);
}

#[tokio::test]
async fn live_news() {
    let w = World::new().await;
    let api = &w.installer.api;
    let token = api.auth.token().await.unwrap();
    let mut pusher = Pusher::connect(&api.endpoints, &token).await.unwrap();
    w.mock.ada_says("Are you there?");
    let Some(News::Message { room, name, message }) = pusher.next().await.unwrap() else {
        panic!("no message")
    };
    assert_eq!((room.as_str(), name.as_str()), ("500", "Ada"));
    assert_eq!((message.sender.as_str(), message.text.as_str()), ("7", "Are you there?"));
    // The user's own messages from another device.
    api.send_message(&room, "Yes").await.unwrap();
    let next = pusher.next().await.unwrap();
    assert!(matches!(next, Some(News::Message { message, .. }) if message.sender == "42"));
    // Unknown news are skipped.
    w.mock.push("friends", &serde_json::json!({"key": "party", "data": {}}));
    w.mock.push(
        "presence",
        &serde_json::json!({"key": "delete_presence_status", "data": {"user_id": "7"}}),
    );
    assert_eq!(pusher.next().await.unwrap(), Some(News::Presence("7".into(), None)));

    // The server forgets the token.
    w.mock.lock().tokens += 1;
    let refused = Pusher::connect(&api.endpoints, &token).await;
    assert!(matches!(refused, Err(Error::Http { status: 401, .. })));
}

#[tokio::test(flavor = "multi_thread")]
async fn windows_game_life_cycle() {
    let w = World::new().await;
    // Half of the first requests fail in one way or another.
    w.mock.lock().sabotage = 6;
    w.run("1001", Action::Install).await.unwrap();
    let game = w.installer.db.installed("1001").unwrap().unwrap();
    let root = game.path.clone();
    assert_eq!(root.file_name().unwrap(), "Mock Quest");
    check_quest(&root, 0);
    assert_eq!(std::fs::read(root.join("lang/de.txt")).unwrap(), b"Hallo");
    assert!(!root.join("lang/en.txt").exists());
    assert!(root.join("dlc/hat.pak").exists() && root.join("saves").is_dir());
    assert_eq!(game.dlcs, ["1003"]);
    assert_eq!(w.installer.check_update(&game).await.unwrap(), None);

    // Repair fetches only the damaged chunk.
    let pak = gog_core::util::resolve_case(&root, Path::new("data/world.pak"));
    let mut data = std::fs::read(&pak).unwrap();
    data[mock::CHUNK + 5] ^= 1;
    std::fs::write(&pak, data).unwrap();
    std::fs::remove_file(root.join("bin/quest.exe")).unwrap();
    w.mock.lock().hits.clear();
    let (outcome, _) = w.run("1001", Action::Verify).await.unwrap();
    assert_eq!(outcome.written, 2);
    assert_eq!(w.mock.lock().hits.keys().filter(|k| k.starts_with("store")).count(), 2);
    check_quest(&root, 0);
    assert_eq!(w.run("1001", Action::Verify).await.unwrap().0, Outcome::default());

    // The update reuses unchanged chunks and keeps the player's files.
    std::fs::write(root.join("saves/slot1"), "mine").unwrap();
    w.mock.lock().build = 1;
    let update = w.installer.check_update(&game).await.unwrap();
    assert_eq!(update.as_deref(), Some("1.1"));
    w.mock.lock().hits.clear();
    let (outcome, _) = w.run("1001", Action::Update).await.unwrap();
    assert_eq!(outcome, Outcome { written: 2, deleted: 1 });
    assert_eq!(w.mock.lock().hits.keys().filter(|k| k.starts_with("store")).count(), 2);
    check_quest(&root, 1);
    assert!(!root.join("old").exists());

    w.installer.uninstall("1001", false).unwrap();
    assert_eq!(std::fs::read(root.join("saves/slot1")).unwrap(), b"mine");
    assert!(!root.join("bin").exists() && !pak.exists());
    assert_eq!(w.installer.db.installed("1001").unwrap(), None);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn linux_game() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::new().await;
    w.mock.lock().sabotage = 0;
    w.run("1002", Action::Install).await.unwrap();
    let game = w.installer.db.installed("1002").unwrap().unwrap();
    let root = &game.path;
    assert!(std::fs::read(root.join("game/track.bin")).unwrap() == mock::racer_data());
    assert!(std::fs::read(root.join("game/latest")).unwrap() == mock::racer_data());
    assert_eq!(std::fs::read_link(root.join("game/latest")).unwrap(), Path::new("track.bin"));
    let mode = |p: &str| root.join(p).metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!((mode("start.sh"), mode("gameinfo")), (0o755, 0o644));

    // Repair with a connection that breaks and links that expire.
    for f in ["game/raw.bin", "game/track.bin"] {
        std::fs::write(root.join(f), "broken").unwrap();
    }
    w.mock.lock().sabotage = 4;
    assert_eq!(w.run("1002", Action::Verify).await.unwrap().0.written, 2);
    assert!(std::fs::read(root.join("game/raw.bin")).unwrap() == mock::racer_data());
    assert!(std::fs::read(root.join("game/track.bin")).unwrap() == mock::racer_data());

    w.installer.uninstall("1002", true).unwrap();
    assert!(!root.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelled_install_resumes() {
    let w = World::new().await;
    let cancel = CancellationToken::new();
    cancel.cancel();
    let result = w.installer.run(&w.task("1001", Action::Install), 1, Arc::default(), cancel).await;
    assert!(matches!(result, Err(Error::Cancelled)));
    assert_eq!(w.installer.db.installed("1001").unwrap(), None);

    // Simulate a crash with half a file on disk.
    let root = w.dir.path().join("games/Mock Quest");
    let mut half = mock::quest_files(0)[0].1.clone();
    let len = half.len();
    half[3 * mock::CHUNK..].fill(0);
    std::fs::create_dir_all(root.join("data")).unwrap();
    std::fs::write(root.join("data/world.pak.gogpart"), half).unwrap();
    w.mock.lock().hits.clear();
    let (_, progress) = w.run("1001", Action::Install).await.unwrap();
    assert!((progress.network.load(Relaxed) as usize) < len - 2 * mock::CHUNK);
    check_quest(&root, 0);
    assert!(!root.join("data/world.pak.gogpart").exists());
}

#[tokio::test]
async fn foreign_directories_are_never_removed() {
    let w = World::new().await;
    let root = w.dir.path().join("games/Mock Quest");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("precious"), "x").unwrap();
    w.run("1001", Action::Install).await.unwrap();
    let game = w.installer.db.installed("1001").unwrap().unwrap();
    assert_eq!(game.path.file_name().unwrap(), "Mock Quest (2)");

    // Even a manipulated database entry does not make gogtty delete it.
    w.installer
        .db
        .set_installed(&gog_core::models::Installed { path: root.clone(), ..game })
        .unwrap();
    assert!(w.installer.uninstall("1001", true).is_err());
    assert!(root.join("precious").exists());
}

#[tokio::test]
async fn cloud_saves_between_two_machines() {
    let w = World::new().await;
    let api = &w.installer.api;
    let location = &saves::locations(api, "77").await.unwrap().unwrap()[0];
    let (a, b) = (w.dir.path().join("a"), w.dir.path().join("b"));
    let (db_a, db_b) = (Db::in_memory().unwrap(), Db::in_memory().unwrap());
    std::fs::create_dir_all(a.join("deep dir")).unwrap();
    std::fs::write(a.join("deep dir/slöt #1.sav"), "one").unwrap();

    let sync = |db: &'static Db| Sync {
        api: Box::leak(Box::new(api.clone())),
        db,
        game: "1001",
        client_id: "77",
        client_secret: "s77",
        backup: w.dir.path().join("backup"),
    };
    let (sync_a, sync_b) = (sync(Box::leak(Box::new(db_a))), sync(Box::leak(Box::new(db_b))));
    let both = Direction::Both;

    let r = sync_a.run(location, &a, both).await.unwrap();
    assert_eq!(r, Report { uploaded: 1, ..Report::default() });
    let r = sync_b.run(location, &b, both).await.unwrap();
    assert_eq!(r, Report { downloaded: 1, ..Report::default() });
    let file_b = b.join("deep dir/slöt #1.sav");
    assert_eq!(std::fs::read_to_string(&file_b).unwrap(), "one");
    assert_eq!(sync_a.run(location, &a, both).await.unwrap(), Report::default());

    // Both machines play on.
    std::fs::write(&file_b, "two").unwrap();
    std::fs::write(a.join("deep dir/slöt #1.sav"), "three").unwrap();
    assert_eq!(sync_b.run(location, &b, both).await.unwrap().uploaded, 1);
    let r = sync_a.run(location, &a, both).await.unwrap();
    assert_eq!(r.conflicts.len(), 1);
    assert_eq!(std::fs::read_to_string(a.join("deep dir/slöt #1.sav")).unwrap(), "three");
    let r = sync_a.run(location, &a, Direction::KeepCloud).await.unwrap();
    assert_eq!(r.downloaded, 1);
    assert_eq!(std::fs::read_to_string(a.join("deep dir/slöt #1.sav")).unwrap(), "two");
    // The loser is kept as a backup.
    let kept = w.dir.path().join("backup/deep dir/slöt #1.sav");
    assert_eq!(std::fs::read_to_string(kept).unwrap(), "three");

    std::fs::remove_file(&file_b).unwrap();
    assert_eq!(sync_b.run(location, &b, both).await.unwrap().deleted, 1);
    assert_eq!(sync_a.run(location, &a, both).await.unwrap().deleted, 1);
    assert!(w.mock.lock().cloud.is_empty());
}
