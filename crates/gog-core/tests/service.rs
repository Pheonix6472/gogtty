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
use gog_core::models::Platform;
use gog_core::paths::Paths;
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

    // The token file is private.
    use std::os::unix::fs::PermissionsExt;
    let mode = w.installer.paths.auth().metadata().unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    // A second client starts logged in.
    let again = Api::new(&w.installer.paths, api.endpoints.clone()).unwrap();
    assert!(again.auth.is_logged_in().await);
    again.auth.logout().await.unwrap();
    assert!(!w.installer.paths.auth().exists());
    assert!(matches!(again.owned_ids().await, Err(Error::NotLoggedIn)));
}

#[tokio::test]
async fn store_wishlist_and_social() {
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

    let friends = api.friends().await.unwrap();
    assert_eq!(friends.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["Ada", "zoe"]);
    let profile = api.profile(&friends[0]).await.unwrap().unwrap();
    assert_eq!((profile.total, profile.games[0].seconds), (2, 5400));
    assert_eq!(profile.games[0].achievements, Some(50.0));
    assert!(profile.games[0].last_played > 0 && profile.games[1].last_played == 0);
    assert!(api.profile(&friends[1]).await.unwrap().is_none(), "hidden");

    let (id, secret) = manifest::game_credentials(api, "1001").await.unwrap().unwrap();
    let list = api.achievements(&id, &secret).await.unwrap();
    assert!(list[0].unlocked.is_some() && list[1].unlocked.is_none());

    let d = api.details("1001", &locale).await.unwrap();
    assert_eq!(d.slug, "mock_1001");
    assert!(d.description.text.starts_with("A mock game. Its demo is "));
    let slug = gog_core::util::game_slug(&d.description.links[0]).unwrap();
    let (id, times) = api.store_page(&slug).await.unwrap().unwrap();
    assert_eq!((id.as_str(), times.main, times.complete), ("2003", Some(8.5), Some(31.0)));
    assert!(api.store_page("gone").await.unwrap().is_none());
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
