//! A small stand-in for GOG's services with two invented games.
//!
//! * `1001` "Mock Quest": Windows build in the v2 content system, two builds
//! * `1002` "Mock Racer": Linux installer with an attached ZIP archive

#![allow(dead_code)]

use std::collections::HashMap;
use std::io::Write;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use gog_core::util::md5_hex;
use serde_json::{Value, json};

#[derive(Default)]
pub struct Inner {
    pub base: String,
    /// Index of the build the server offers for game 1001.
    pub build: usize,
    /// Access tokens issued so far. Only the newest one is valid.
    pub tokens: u32,
    pub blobs: HashMap<String, Vec<u8>>,
    pub cloud: HashMap<String, (Vec<u8>, String)>,
    pub wishlist: Vec<String>,
    /// Requests for CDN blobs, by path.
    pub hits: HashMap<String, usize>,
    /// Number of CDN answers that will be cut short or refused.
    pub sabotage: usize,
    pub linux_installer: Vec<u8>,
}

#[derive(Clone, Default)]
pub struct Mock(pub Arc<Mutex<Inner>>);

fn zlib(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

/// Pseudo-random but reproducible content.
pub fn noise(seed: u32, len: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(2_654_435_761) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x >> 24) as u8
        })
        .collect()
}

pub const CHUNK: usize = 100_000;

impl Inner {
    fn put(&mut self, dir: &str, data: Vec<u8>) -> String {
        let hash = md5_hex(&data);
        self.blobs.insert(format!("{dir}/{}/{}/{hash}", &hash[..2], &hash[2..4]), data);
        hash
    }

    fn file(&mut self, path: &str, content: &[u8]) -> Value {
        let chunks: Vec<Value> = content
            .chunks(CHUNK)
            .map(|c| {
                let packed = zlib(c);
                let (size, len) = (c.len(), packed.len());
                let hash = self.put("store/1001", packed);
                json!({"md5": md5_hex(c), "size": size, "compressedMd5": hash, "compressedSize": len})
            })
            .collect();
        json!({"type": "DepotFile", "path": path, "chunks": chunks})
    }

    fn depot(&mut self, items: Vec<Value>) -> String {
        let raw = json!({"depot": {"items": items}, "version": 2}).to_string();
        self.put("content-system/v2/meta", zlib(raw.as_bytes()))
    }
}

/// Content of the files of game 1001 in both builds.
pub fn quest_files(build: usize) -> Vec<(&'static str, Vec<u8>)> {
    let mut data = noise(1, 5 * CHUNK + 123);
    if build == 1 {
        // One changed chunk in the middle.
        data[2 * CHUNK..2 * CHUNK + 10].copy_from_slice(b"0123456789");
    }
    let info = json!({
        "gameId": "1001", "name": "Mock Quest", "clientId": "77", "playTasks": [
            {"isPrimary": true, "type": "FileTask", "path": "bin\\quest.exe",
             "arguments": "-windowed \"two words\"", "workingDir": "bin", "name": "Mock Quest"},
            {"type": "FileTask", "path": "bin\\config.exe", "name": "Settings"}
        ]
    });
    let mut files = vec![
        ("data\\world.pak", data),
        ("Data\\empty.txt", Vec::new()),
        ("bin\\quest.exe", noise(2, 5000)),
        ("goggame-1001.info", info.to_string().into_bytes()),
    ];
    files.push(if build == 0 {
        ("old\\gone.txt", b"only in build one".to_vec())
    } else {
        ("new\\added.txt", b"only in build two".to_vec())
    });
    files
}

struct ZipFile<'a> {
    name: &'a str,
    data: &'a [u8],
    deflate: bool,
    mode: u32,
}

/// Shell script followed by a ZIP, like GOG's Linux installers.
fn installer(files: &[ZipFile]) -> Vec<u8> {
    // The magic number in the script must not confuse the parser.
    let mut out = b"#!/bin/sh\n# PK\x03\x04 not an archive yet\nexit 1\n".to_vec();
    let base = out.len();
    let mut dir = Vec::new();
    for f in files {
        let offset = (out.len() - base) as u32;
        let body = if f.deflate {
            let mut e =
                flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
            e.write_all(f.data).unwrap();
            e.finish().unwrap()
        } else {
            f.data.to_vec()
        };
        let mut common = Vec::new();
        common.extend(20u16.to_le_bytes());
        common.extend(8u16.to_le_bytes()); // data descriptor follows
        common.extend(if f.deflate { 8u16 } else { 0 }.to_le_bytes());
        common.extend([0; 4]);
        common.extend(crc32fast::hash(f.data).to_le_bytes());
        common.extend((body.len() as u32).to_le_bytes());
        common.extend((f.data.len() as u32).to_le_bytes());
        common.extend((f.name.len() as u16).to_le_bytes());
        // Local and central extra fields differ in length on purpose.
        out.extend(b"PK\x03\x04");
        out.extend(&common);
        out.extend(8u16.to_le_bytes());
        out.extend(f.name.as_bytes());
        out.extend([0x55, 0x54, 4, 0, 0, 0, 0, 0]);
        out.extend(&body);
        out.extend(b"PK\x07\x08");
        out.extend([0; 12]);

        dir.extend(b"PK\x01\x02");
        dir.extend([20, 3]);
        dir.extend(&common);
        dir.extend([0; 8]); // extra, comment, disk, internal attributes
        dir.extend((f.mode << 16).to_le_bytes());
        dir.extend(offset.to_le_bytes());
        dir.extend(f.name.as_bytes());
    }
    let start = (out.len() - base) as u32;
    let n = (files.len() as u16).to_le_bytes();
    out.extend(&dir);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend(n);
    out.extend(n);
    out.extend((dir.len() as u32).to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend([0, 0]);
    out
}

pub fn racer_data() -> Vec<u8> {
    [noise(3, 300_000), vec![b'z'; 300_000]].concat()
}

/// Launch script of game 1002. Tests can point it at a real program.
const START_SH: &str = "#!/bin/sh\ncd \"$(dirname \"$0\")/game\" || exit 1\n\
echo \"mock racer started: $*\"\nexec sh -c \"${MOCK_GAME:-sleep 1}\"\n";

impl Mock {
    pub fn new() -> Self {
        let mut i = Inner { wishlist: vec!["2001".into()], ..Inner::default() };
        for build in 0..2 {
            let mut items = vec![json!({"type": "DepotDirectory", "path": "saves\\"})];
            for (path, content) in quest_files(build) {
                items.push(i.file(path, &content));
            }
            let main = i.depot(items);
            let german = [i.file("lang\\de.txt", b"Hallo")].to_vec();
            let german = i.depot(german);
            let english = [i.file("lang\\en.txt", b"Hello")].to_vec();
            let english = i.depot(english);
            let dlc = [i.file("dlc\\hat.pak", b"a hat")].to_vec();
            let dlc = i.depot(dlc);
            let meta = json!({
                "baseProductId": "1001", "buildId": format!("b{build}"),
                "clientId": "77", "clientSecret": "s77", "installDirectory": "Mock Quest",
                "depots": [
                    {"productId": "1001", "languages": ["*"], "manifest": main},
                    {"productId": "1001", "languages": ["de-DE"], "manifest": german},
                    {"productId": "1001", "languages": ["en-US"], "manifest": english},
                    {"productId": "1003", "languages": ["*"], "manifest": dlc},
                    {"productId": "1004", "languages": ["*"], "manifest": "ffffffffffff"},
                ],
                "products": [{"productId": "1001", "name": "Mock Quest"},
                             {"productId": "1003", "name": "Hat"},
                             {"productId": "1004", "name": "Not owned"}],
                "version": 2
            });
            i.blobs.insert(format!("build{build}"), zlib(meta.to_string().as_bytes()));
        }
        let data = racer_data();
        i.linux_installer = installer(&[
            ZipFile { name: "meta/x", data: b"ignored", deflate: false, mode: 0o100_644 },
            ZipFile { name: "data/noarch/", data: b"", deflate: false, mode: 0o40_755 },
            ZipFile {
                name: "data/noarch/start.sh",
                data: START_SH.as_bytes(),
                deflate: true,
                mode: 0o100_755,
            },
            ZipFile {
                name: "data/noarch/game/track.bin",
                data: &data,
                deflate: true,
                mode: 0o100_644,
            },
            ZipFile {
                name: "data/noarch/game/raw.bin",
                data: &data,
                deflate: false,
                mode: 0o100_644,
            },
            ZipFile {
                name: "data/noarch/game/latest",
                data: b"track.bin",
                deflate: false,
                mode: 0o120_777,
            },
            ZipFile {
                name: "data/noarch/gameinfo",
                data: b"Mock Racer\n1.0\n",
                deflate: false,
                mode: 0o100_644,
            },
        ]);
        Self(Arc::new(Mutex::new(i)))
    }

    pub fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap()
    }

    /// Start serving on `port`, 0 for any. Returns the base URL.
    pub async fn serve(&self, port: u16) -> String {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        self.lock().base.clone_from(&base);
        let app = Router::new()
            .route("/auth/token", get(token))
            .route("/embed/userData.json", get(user))
            .route("/www/en/game/{slug}", get(store_page))
            .route("/embed/u/{name}/games/stats", get(profile))
            .route("/embed/user/data/games", get(owned))
            .route("/embed/account/getFilteredProducts", get(library))
            .route("/embed/user/wishlist.json", get(wishlist))
            .route("/embed/user/wishlist/{action}/{id}", get(wishlist_change))
            .route("/api/products/{id}", get(product))
            .route("/api/products/{id}/prices", get(price))
            .route("/api/products", get(products))
            .route("/api/v2/games/{id}", get(details))
            .route("/api/downlink/{id}", get(downlink))
            .route("/catalog/v1/catalog", get(catalog))
            .route("/chat/users/{id}/friends", get(friends))
            .route("/gameplay/clients/{c}/users/{u}/achievements", get(achievements))
            .route("/remote-config/components/galaxy_client/clients/{c}", get(remote_config))
            .route("/content/products/{id}/os/windows/builds", get(builds))
            .route("/content/products/{id}/secure_link", get(secure_link))
            .route("/cloud/v1/{user}/{client}", get(cloud_list))
            .route("/cloud/v1/{user}/{client}/{*path}", any(cloud_file))
            .route("/cdn/{*path}", get(blob))
            .fallback(|| async { StatusCode::NOT_FOUND })
            .with_state(self.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        base
    }
}

type Answer = Result<Response, StatusCode>;

fn ok(v: Value) -> Answer {
    Ok(axum::Json(v).into_response())
}

impl Mock {
    fn check(&self, headers: &HeaderMap) -> Result<(), StatusCode> {
        let want = format!("Bearer access-{}", self.lock().tokens);
        let have = headers.get(header::AUTHORIZATION).and_then(|h| h.to_str().ok());
        if have == Some(&want) { Ok(()) } else { Err(StatusCode::UNAUTHORIZED) }
    }
    fn check_game(headers: &HeaderMap) -> Result<(), StatusCode> {
        let have = headers.get(header::AUTHORIZATION).and_then(|h| h.to_str().ok());
        if have == Some("Bearer game-77") { Ok(()) } else { Err(StatusCode::UNAUTHORIZED) }
    }
}

async fn token(State(m): State<Mock>, Query(q): Query<HashMap<String, String>>) -> Answer {
    let get = |k: &str| q.get(k).map_or("", String::as_str);
    let valid = match get("grant_type") {
        "authorization_code" => get("code") == "good-code",
        "refresh_token" => get("refresh_token").starts_with("refresh-"),
        _ => false,
    };
    if !valid {
        return Err(StatusCode::BAD_REQUEST);
    }
    let access = if get("client_id") == "77" {
        assert_eq!(get("client_secret"), "s77");
        "game-77".to_owned()
    } else {
        let mut i = m.lock();
        i.tokens += 1;
        format!("access-{}", i.tokens)
    };
    let refresh = format!("refresh-{}", m.lock().tokens);
    ok(
        json!({"access_token": access, "refresh_token": refresh, "user_id": "42", "expires_in": 3600}),
    )
}

async fn user(State(m): State<Mock>, h: HeaderMap) -> Answer {
    m.check(&h)?;
    ok(json!({"country": "DE", "selectedCurrency": {"code": "EUR", "symbol": "€"},
              "isLoggedIn": true, "userId": "42", "username": "tester"}))
}

async fn owned(State(m): State<Mock>, h: HeaderMap) -> Answer {
    m.check(&h)?;
    ok(json!({"owned": [1001, 1002, 1003]}))
}

async fn library(
    State(m): State<Mock>,
    h: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Answer {
    m.check(&h)?;
    if q["hiddenFlag"] == "1" {
        return ok(json!({"totalPages": 0, "products": []}));
    }
    // One game per page to exercise paging.
    let game = |id: u32, title: &str, linux: bool| {
        json!({"id": id, "title": title, "slug": title.to_lowercase().replace(' ', "_"),
               "image": null, "category": "Role-playing", "updates": 0,
               "worksOn": {"Windows": !linux, "Mac": false, "Linux": linux}})
    };
    let product = if q["page"] == "1" {
        game(1002, "Mock Racer", true)
    } else {
        game(1001, "Mock Quest", false)
    };
    ok(json!({"totalPages": 2, "products": [product]}))
}

fn wishlist_json(ids: &[String]) -> Value {
    if ids.is_empty() {
        return json!({"wishlist": []});
    }
    let map: serde_json::Map<String, Value> =
        ids.iter().map(|i| (i.clone(), json!(true))).collect();
    json!({"wishlist": map})
}

async fn wishlist(State(m): State<Mock>, h: HeaderMap) -> Answer {
    m.check(&h)?;
    ok(wishlist_json(&m.lock().wishlist))
}

async fn wishlist_change(
    State(m): State<Mock>,
    h: HeaderMap,
    Path((action, id)): Path<(String, String)>,
) -> Answer {
    m.check(&h)?;
    let mut i = m.lock();
    i.wishlist.retain(|w| *w != id);
    if action == "add" {
        i.wishlist.push(id);
    }
    ok(wishlist_json(&i.wishlist))
}

async fn product(State(m): State<Mock>, Path(id): Path<String>) -> Answer {
    let base = m.lock().base.clone();
    let installers = if id == "1002" {
        json!([{"os": "linux", "language": "en", "version": "1.0",
                "files": [{"downlink": format!("{base}/api/downlink/1002")}]}])
    } else {
        json!([])
    };
    ok(json!({"id": id.parse::<u32>().unwrap_or(0), "title": "Mock", "slug": "mock_racer",
              "downloads": {"installers": installers}, "expanded_dlcs": []}))
}

async fn products(Query(q): Query<HashMap<String, String>>) -> Answer {
    ok(q["ids"]
        .split(',')
        .map(|id| {
            json!({"id": id.parse::<u32>().unwrap(), "title": format!("Mock Wish {id}"),
                   "slug": format!("mock_wish_{id}"), "release_date": "2026-01-02T00:00:00+0100",
                   "content_system_compatibility": {"windows": true, "linux": false}})
        })
        .collect())
}

async fn price() -> Answer {
    ok(json!({"_embedded": {"prices": [
        {"currency": {"code": "USD"}, "basePrice": "2000 USD", "finalPrice": "1000 USD"},
        {"currency": {"code": "EUR"}, "basePrice": "1999 EUR", "finalPrice": "499 EUR"}]}}))
}

async fn details(Path(id): Path<String>) -> Answer {
    ok(
        json!({"description": "<p>A <b>mock</b> game. Its demo is <a href=\"https://www.gog.com/game/mock_2003\">here</a>.</p>", "size": 12,
              "_links": {"store": {"href": format!("https://www.gog.com/en/game/mock_{id}")}},
              "_embedded": {"product": {"title": format!("Mock {id}"),
                                        "globalReleaseDate": "2026-01-02T00:00:00+01:00"},
                            "developers": [{"name": "Mock Studio"}],
                            "publisher": {"name": "Mock House"},
                            "features": [{"name": "Cloud saves"}], "tags": [{"name": "RPG"}]}}),
    )
}

async fn store_page(Path(slug): Path<String>) -> Result<String, StatusCode> {
    let id = slug.strip_prefix("mock_").ok_or(StatusCode::NOT_FOUND)?;
    let entry = |time: &str, name: &str| {
        format!(
            "<span class=\"howlongtobeat-box__time\"> {time} </span>\
             <span class=\"howlongtobeat-box__name\">{name}</span>"
        )
    };
    Ok(format!(
        "<html><div card-product=\"{id}\"></div>{}{}{}",
        entry("8.5 h", "Main"),
        entry("12 h", "Main + Sides"),
        entry("31 h", "Completionist")
    ))
}

async fn downlink(State(m): State<Mock>, h: HeaderMap, Path(id): Path<String>) -> Answer {
    m.check(&h)?;
    ok(json!({"downlink": format!("{}/cdn/installer/{id}", m.lock().base)}))
}

async fn catalog(Query(q): Query<HashMap<String, String>>) -> Answer {
    let page: u32 = q["page"].parse().unwrap();
    let products: Vec<Value> = (0..8)
        .map(|n| {
            let id = 2000 + page * 100 + n;
            json!({"id": id.to_string(), "slug": format!("mock_store_{id}"),
                   "title": format!("Store Game {id}"), "reviewsRating": 45,
                   "releaseDate": "2026.01.02", "developers": ["Mock Studio"],
                   "genres": [{"name": "Action"}], "operatingSystems": ["windows"],
                   "price": {"final": "4,99 €", "base": "9,99 €", "discount": "-50%",
                             "finalMoney": {"amount": "4.99"}}})
        })
        .collect();
    ok(json!({"pages": 3, "productCount": 24, "products": products}))
}

async fn friends(State(m): State<Mock>, h: HeaderMap) -> Answer {
    m.check(&h)?;
    ok(json!({"items": [{"user_id": "8", "username": "zoe"}, {"user_id": "7", "username": "Ada"}]}))
}

async fn profile(State(m): State<Mock>, h: HeaderMap, Path(name): Path<String>) -> Answer {
    m.check(&h)?;
    if name != "Ada" {
        return Err(StatusCode::NOT_FOUND);
    }
    ok(json!({"page": 1, "total": 2, "_embedded": {"items": [
        {"game": {"id": "1001", "title": "Mock Quest", "url": "/en/game/mock_1001"},
         "stats": {"7": {"playtime": 90, "lastSession": "2026-05-01T10:00:00+00:00",
                         "achievementsPercentage": 50}}},
        {"game": {"id": "9", "title": "Never Played", "url": "/en/game/never"}, "stats": []}]}}))
}

async fn achievements(h: HeaderMap) -> Answer {
    Mock::check_game(&h)?;
    ok(json!({"items": [
        {"name": "First steps", "description": "Start the game", "visible": true,
         "date_unlocked": "2026-05-01T10:00:00+0000", "rarity": 80.5},
        {"name": "Finish", "description": "The end", "visible": false,
         "date_unlocked": null, "rarity": 1.5}]}))
}

async fn remote_config() -> Answer {
    ok(json!({"content": {"Windows": {"cloudStorage": {"enabled": true, "locations": [
        {"name": "saves", "location": "<?INSTALL?>/saves"}]}}}}))
}

async fn builds(State(m): State<Mock>, Path(id): Path<String>) -> Answer {
    if id != "1001" {
        return ok(json!({"items": []}));
    }
    let i = m.lock();
    let build = |n: usize, branch: Value| {
        json!({"build_id": format!("b{n}"), "branch": branch, "generation": 2,
               "version_name": format!("1.{n}"), "link": format!("{}/cdn/build{n}", i.base)})
    };
    ok(json!({"items": [build(9, json!("beta")), build(i.build, Value::Null)]}))
}

async fn secure_link(State(m): State<Mock>, h: HeaderMap, Path(id): Path<String>) -> Answer {
    m.check(&h)?;
    let base = m.lock().base.clone();
    // All blobs are stored under the base game.
    assert!(["1001", "1003"].contains(&id.as_str()));
    ok(json!({"urls": [{"url_format": "{base_url}/cdn{path}", "url": "",
                        "parameters": {"base_url": base, "path": "/store/1001"}}]}))
}

fn ranged(headers: &HeaderMap, data: &[u8]) -> Response {
    let range = headers
        .get(header::RANGE)
        .and_then(|r| r.to_str().ok()?.strip_prefix("bytes=")?.split_once('-'))
        .and_then(|(a, b)| Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?)));
    match range {
        Some((a, b)) => {
            let b = b.min(data.len() - 1);
            let content = format!("bytes {a}-{b}/{}", data.len());
            (StatusCode::PARTIAL_CONTENT, [(header::CONTENT_RANGE, content)], data[a..=b].to_vec())
                .into_response()
        }
        None => data.to_vec().into_response(),
    }
}

async fn blob(State(m): State<Mock>, headers: HeaderMap, Path(path): Path<String>) -> Answer {
    let mut i = m.lock();
    *i.hits.entry(path.clone()).or_default() += 1;
    let data = if path == "installer/1002" {
        i.linux_installer.clone()
    } else {
        i.blobs.get(&path).cloned().ok_or(StatusCode::NOT_FOUND)?
    };
    let resp = ranged(&headers, &data);
    if i.sabotage > 0 && (path.starts_with("store") || path.starts_with("installer")) {
        i.sabotage -= 1;
        if i.sabotage % 2 == 0 {
            return Err(StatusCode::FORBIDDEN);
        }
        // Announce everything, deliver half.
        let half = data[..data.len() / 2].to_vec();
        let stream =
            futures::stream::iter([Ok(Bytes::from(half)), Err(std::io::Error::other("cut"))]);
        return Ok((resp.status(), Body::from_stream(stream)).into_response());
    }
    Ok(resp)
}

async fn cloud_list(State(m): State<Mock>, h: HeaderMap) -> Answer {
    Mock::check_game(&h)?;
    let i = m.lock();
    if i.cloud.is_empty() {
        return Err(StatusCode::NOT_FOUND);
    }
    ok(i.cloud
        .iter()
        .map(|(name, (_, hash))| {
            json!({"name": name, "hash": hash, "last_modified": "2026-01-01T00:00:00+00:00"})
        })
        .collect())
}

async fn cloud_file(
    State(m): State<Mock>,
    Path((_, _, path)): Path<(String, String, String)>,
    req: Request,
) -> Answer {
    Mock::check_game(req.headers())?;
    match *req.method() {
        Method::GET => {
            let i = m.lock();
            let (data, _) = i.cloud.get(&path).ok_or(StatusCode::NOT_FOUND)?;
            Ok(([(header::CONTENT_ENCODING, "gzip")], data.clone()).into_response())
        }
        Method::PUT => {
            let etag = req.headers()[header::ETAG].to_str().unwrap().to_owned();
            let data = axum::body::to_bytes(req.into_body(), 1 << 24).await.unwrap();
            assert_eq!(md5_hex(&data), etag);
            m.lock().cloud.insert(path, (data.to_vec(), etag));
            Ok(StatusCode::CREATED.into_response())
        }
        Method::DELETE => {
            m.lock().cloud.remove(&path);
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        _ => Err(StatusCode::METHOD_NOT_ALLOWED),
    }
}
