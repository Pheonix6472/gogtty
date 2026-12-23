//! Talks to the real GOG services that need no account.
//! Run with: cargo test -p gog-core --test live -- --ignored

use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

use gog_core::api::{Api, Locale, StoreQuery, StoreSort};
use gog_core::download::{Job, Mode, Outcome, Progress};
use gog_core::endpoints::Endpoints;
use gog_core::images::ImageCache;
use gog_core::links::LinkProvider;
use gog_core::manifest::{self, Manifest, v2};
use gog_core::models::Platform;
use gog_core::paths::Paths;
use gog_core::saves;

fn api() -> (tempfile::TempDir, Paths, Api) {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::under(dir.path()).unwrap();
    let api = Api::new(&paths, Endpoints::default()).unwrap();
    (dir, paths, api)
}

fn germany() -> Locale {
    Locale { country: "DE".into(), currency: "EUR".into(), language: "en-US".into() }
}

#[tokio::test]
#[ignore = "network"]
async fn store() {
    let (_dir, paths, api) = api();
    for sort in StoreSort::ALL {
        let q = StoreQuery { sort, ..StoreQuery::default() };
        let page = api.catalog(&q, &germany()).await.unwrap();
        assert!(page.items.len() > 20, "{sort:?} returned {}", page.items.len());
        if sort == StoreSort::Discount {
            assert!(page.items.iter().all(|i| i.price.as_ref().is_some_and(|p| p.discount > 0)));
        }
    }
    let q = StoreQuery { search: "witcher".into(), ..StoreQuery::default() };
    let page = api.catalog(&q, &germany()).await.unwrap();
    let hit = page.items.iter().find(|i| i.title.contains("Witcher")).expect("search hit");
    Api::checkout_url(&hit.slug).unwrap();
    println!("{hit:#?}");

    let sale = StoreQuery { sort: StoreSort::Discount, ..q };
    let page = api.catalog(&sale, &germany()).await.unwrap();
    assert!(!page.items.is_empty());
    assert!(page.items.iter().all(|i| i.price.as_ref().is_some_and(|p| p.discount > 0)));

    let linux = StoreQuery { linux_only: true, ..StoreQuery::default() };
    let page = api.catalog(&linux, &germany()).await.unwrap();
    assert!(page.items.iter().all(|i| i.systems.iter().any(|s| s == "linux")));

    let d = api.details(&hit.id, &germany()).await.unwrap();
    println!("{d:#?}");
    assert!(!d.description.text.is_empty() && !d.description.text.contains('<'));

    let (id, times) = api.store_page("fallout_2").await.unwrap().expect("store page");
    println!("{id} {times:?}");
    assert_eq!(id, "1440166436");
    assert!(times.main.is_some() && times.complete > times.main);
    assert_eq!(api.products(&[id], &germany()).await.unwrap()[0].slug, "fallout_2");
    assert!(api.store_page("no_such_game_here").await.unwrap().is_none());
    assert!(!d.screenshots.is_empty() && !d.features.is_empty() && !d.systems.is_empty());

    let cover = api.vertical_cover("1207658924").await.unwrap().expect("cover");
    let cache = ImageCache::new(api.http.clone(), paths.images()).unwrap();
    for url in [cover.as_str(), hit.cover.as_deref().unwrap(), &d.screenshots[0]] {
        let data = cache.fetch(url).await.unwrap();
        println!("{url}: {} bytes, starts {:02x?}", data.len(), &data[..4]);
        assert!(data.len() > 1000);
    }
    let items = api.products(&["1456460669".into()], &germany()).await.unwrap();
    println!("{items:#?}");
    assert!(items[0].price.is_some());
}

/// Reads a profile without an account. Set GOGTTY_TEST_PROFILE to the name of
/// a public one to check more than the head of the page.
#[tokio::test]
#[ignore = "network"]
async fn profile_page() {
    let (_dir, _paths, api) = api();
    let name = std::env::var("GOGTTY_TEST_PROFILE").unwrap_or_else(|_| "GOG.com".into());
    let url = format!("{}/u/{name}", api.endpoints.embed);
    let html = api.http.get(url).send().await.unwrap().text().await.unwrap();
    let p = gog_core::social::parse_profile(&html, "").unwrap();
    println!("{p:#?}");
    assert_eq!(p.user.name, name);
    assert!(p.user.avatar.is_some() && p.since.len() == 10 && p.stats.games.is_some());
    if !p.hidden {
        assert!(!p.recent.is_empty() && !p.friends.is_empty() && !p.activities.is_empty());
    }
}

/// The website tells real sessions from others.
#[tokio::test]
#[ignore = "network"]
async fn website_refuses_strangers() {
    let (_dir, _paths, api) = api();
    let error = api.enter_website("lang=en").await.unwrap_err().to_string();
    assert_eq!(error, "You are not signed in on gog.com");
    assert!(!api.on_website());
}

/// The server for live news understands us well enough to refuse a wrong token.
#[tokio::test]
#[ignore = "network"]
async fn live_news_refuse_strangers() {
    let token: gog_core::auth::Token = serde_json::from_value(serde_json::json!({
        "access_token": "wrong", "refresh_token": "wrong", "user_id": "1", "expires_in": 3600,
        "expires_at": 0}))
    .unwrap();
    let refused = gog_core::pusher::Pusher::connect(&Endpoints::default(), &token).await.err();
    println!("{refused:?}");
    assert!(matches!(refused, Some(gog_core::Error::Http { status: 401 | 403, .. })));
}

#[tokio::test]
#[ignore = "network"]
async fn manifests() {
    let (_dir, _paths, api) = api();
    let none = std::collections::HashSet::new();
    // Unreal Tournament 2004 and The Witcher 3: generation 2.
    for id in ["1207658691", "1207664643"] {
        let m = manifest::fetch(&api, id, Platform::Windows, "de-DE", &none).await.unwrap();
        println!(
            "{id}: {} gen {} {} files {} bytes, {} download, lang {}, deps {:?}",
            m.install_dir,
            m.generation,
            m.entries.len(),
            m.total_size(),
            m.download_size(),
            m.language,
            m.dependencies
        );
        assert!(m.entries.len() > 50 && m.client_id.is_some());
    }
    let (client, _) = manifest::game_credentials(&api, "1207664643").await.unwrap().unwrap();
    println!("{:?}", saves::locations(&api, &client).await.unwrap());
}

/// Downloads DOSBox from GOG's CDN, damages it and repairs it.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "network"]
async fn real_download() {
    let (dir, _paths, api) = api();
    let list = v2::redist_list(&api).await.unwrap();
    let dep = list.iter().find(|d| d.id == "DOSBox074_2").unwrap();
    let target = Manifest {
        game_id: dep.id.clone(),
        platform: Platform::Windows,
        generation: 2,
        build_id: dep.manifest.clone(),
        version: String::new(),
        language: "en-US".into(),
        install_dir: "dosbox".into(),
        products: vec![],
        dependencies: vec![],
        script_interpreter: false,
        support_commands: vec![],
        client_id: None,
        client_secret: None,
        v1_timestamp: None,
        entries: v2::redist_entries(&api, dep).await.unwrap(),
        dirs: vec![],
    };
    let progress = Arc::new(Progress::default());
    let job = |mode| Job {
        http: api.http.clone(),
        links: LinkProvider::new(api.clone(), &target),
        target: &target,
        installed: None,
        root: dir.path().join("game"),
        support: dir.path().join("support"),
        mode,
        connections: 8,
        progress: progress.clone(),
        cancel: Default::default(),
    };
    let out = job(Mode::Sync).run().await.unwrap();
    assert_eq!(out.written, target.entries.len());
    println!("{} files, {} bytes received", out.written, progress.network.load(Relaxed));

    let victim = target.entries.iter().find(|e| e.size > 1000).unwrap();
    let path = dir.path().join("game").join(&victim.path);
    std::fs::write(&path, "damaged").unwrap();
    assert_eq!(job(Mode::Verify).run().await.unwrap().written, 1);
    assert_eq!(job(Mode::Verify).run().await.unwrap(), Outcome::default());
}
