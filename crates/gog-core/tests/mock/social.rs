//! Friends, profiles, chat and live news. The user is `tester` (42), friends
//! with Ada (7) and zoe (8). Eve (10) sent a request, Bob (9) is a stranger.
//! Everybody sees the profile of Ada, only friends that of zoe, nobody Eve's.

use std::collections::HashMap;

use axum::Router;
use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use serde_json::{Value, json};
use tokio::sync::broadcast;

use super::{Answer, Mock, ok};

/// What the browser hands over after signing in on the website.
pub const SESSION: &str = "lang=en; session=good";

const PEOPLE: [(&str, &str); 5] =
    [("7", "Ada"), ("8", "zoe"), ("9", "Bob"), ("10", "Eve"), ("42", "tester")];

pub struct Social {
    pub friends: Vec<String>,
    pub received: Vec<String>,
    pub sent: Vec<String>,
    pub messages: Vec<Value>,
    pub unread: u32,
    /// What the client told about its user: a game, or `None` for offline.
    pub status: Vec<Option<String>>,
    /// Messages the client tried to send.
    pub posts: usize,
    /// Answer messages with a server error.
    pub broken: bool,
    /// Refuse connections for live news.
    pub deaf: bool,
    /// Route that cancels a request: `friends`, `invites` or none.
    pub cancel: &'static str,
    /// The website has ended the session.
    pub logged_out: bool,
    news: broadcast::Sender<(String, String)>,
}

impl Default for Social {
    fn default() -> Self {
        let old = (1..=60).map(|n| {
            json!({"id": n.to_string(), "type": "chat_message",
                   "content": format!("Old message {n}"),
                   "from": author(if n % 2 == 0 { "7" } else { "42" }),
                   "date": format!("2026-05-01T10:{:02}:00+00:00", n - 1)})
        });
        Self {
            friends: vec!["8".into(), "7".into()],
            received: vec!["10".into()],
            sent: Vec::new(),
            messages: old.collect(),
            unread: 1,
            status: Vec::new(),
            posts: 0,
            broken: false,
            deaf: false,
            cancel: "friends",
            logged_out: false,
            news: broadcast::channel(16).0,
        }
    }
}

pub fn routes() -> Router<Mock> {
    Router::new()
        .route("/embed/u/{name}", get(profile))
        .route("/embed/u/{name}/games/stats", get(games))
        .route("/www/u/{name}", get(profile))
        .route("/www/u/{name}/games/stats", get(games))
        .route("/www/userData.json", get(website_user))
        .route("/chat/users/42/friends", get(friends))
        .route("/chat/users/42/rooms", get(rooms).post(open_room))
        .route("/chat/users/42/rooms/500/messages", get(messages).post(send))
        .route("/chat/users/42/rooms/500/unread_messages/{id}", delete(read))
        .route("/users/users/{id}", get(user))
        .route("/users/users/42/{list}", get(invites))
        .route("/users/users/42/invites/{id}", delete(decline))
        .route("/users/users/42/friends/{id}", put(invite).post(accept).delete(remove))
        .route("/presence/statuses", get(statuses))
        .route("/presence/users/42/status", post(set_status).delete(clear_status))
        .route("/pusher", get(pusher))
}

impl Mock {
    pub fn push(&self, topic: &str, content: &Value) {
        // Nobody may be listening.
        let _ = self.lock().social.news.send((topic.into(), content.to_string()));
    }

    fn add_message(&self, from: &str, text: &str) -> Value {
        let message = {
            let s = &mut self.lock().social;
            let id = (s.messages.len() + 1).to_string();
            let message = json!({"id": id, "type": "chat_message", "content": text,
                                 "from": author(from), "date": "2026-05-02T10:00:00+00:00"});
            s.messages.push(message.clone());
            message
        };
        let key = if from == "42" { "newChatMessageForSender" } else { "newChatMessage" };
        let data = json!({"id": message["id"], "message_content": text, "room_id": "500",
                          "publish_date": message["date"], "sender_id": from,
                          "sender_username": name(from)});
        self.push("chat", &json!({"key": key, "data": data}));
        message
    }

    pub fn ada_says(&self, text: &str) {
        self.lock().social.unread += 1;
        self.add_message("7", text);
    }
}

fn name(id: &str) -> &'static str {
    PEOPLE.iter().find(|p| p.0 == id).map_or("", |p| p.1)
}

fn author(id: &str) -> Value {
    json!({"user_id": id, "username": name(id), "is_employee": false, "images": avatar(id)})
}

fn avatar(id: &str) -> Value {
    let base = format!("https://images.gog.com/{}", name(id).to_lowercase());
    json!({"medium": format!("{base}.jpg"), "medium_2x": format!("{base}_2x.jpg")})
}

fn refuse(error: &str) -> Answer {
    Ok((StatusCode::CONFLICT, axum::Json(json!({"error": error}))).into_response())
}

async fn friends(State(m): State<Mock>, h: HeaderMap) -> Answer {
    m.check(&h)?;
    let list = m.lock().social.friends.clone();
    let items: Vec<Value> = list.iter().map(|id| author(id)).collect();
    ok(json!({"items": items}))
}

async fn user(Path(id): Path<String>) -> Answer {
    if name(&id).is_empty() {
        return Err(StatusCode::NOT_FOUND);
    }
    ok(json!({"id": id, "username": name(&id), "avatar": avatar(&id)}))
}

async fn invites(State(m): State<Mock>, h: HeaderMap, Path(list): Path<String>) -> Answer {
    m.check(&h)?;
    let s = &m.lock().social;
    let list = match list.as_str() {
        "invites" => &s.received,
        "sent_invites" => &s.sent,
        _ => return Err(StatusCode::NOT_FOUND),
    };
    ok(json!({"items": list.iter().map(|id| json!({"id": id, "user_id": id})).collect::<Vec<_>>()}))
}

async fn invite(
    State(m): State<Mock>,
    h: HeaderMap,
    Path(id): Path<String>,
    axum::Json(body): axum::Json<Value>,
) -> Answer {
    m.check(&h)?;
    assert_eq!(body, json!({"status": 1}));
    let s = &mut m.lock().social;
    if s.friends.contains(&id) {
        return refuse("friend_exists");
    }
    if s.sent.contains(&id) {
        return refuse("invite_exists");
    }
    s.sent.push(id);
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn accept(
    State(m): State<Mock>,
    h: HeaderMap,
    Path(id): Path<String>,
    axum::Json(body): axum::Json<Value>,
) -> Answer {
    m.check(&h)?;
    assert_eq!(body, json!({"status": 3}));
    let s = &mut m.lock().social;
    if !s.received.contains(&id) {
        return refuse("invite_not_exists");
    }
    s.received.retain(|r| *r != id);
    s.friends.push(id);
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn decline(State(m): State<Mock>, h: HeaderMap, Path(id): Path<String>) -> Answer {
    m.check(&h)?;
    let s = &mut m.lock().social;
    let cancels = s.cancel == "invites" && s.sent.contains(&id);
    if !cancels && !s.received.contains(&id) {
        return refuse("invite_not_exists");
    }
    s.received.retain(|r| *r != id);
    s.sent.retain(|r| !cancels || *r != id);
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn remove(State(m): State<Mock>, h: HeaderMap, Path(id): Path<String>) -> Answer {
    m.check(&h)?;
    let s = &mut m.lock().social;
    s.friends.retain(|f| *f != id);
    if s.cancel == "friends" {
        s.sent.retain(|r| *r != id);
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn statuses(
    State(m): State<Mock>,
    h: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Answer {
    m.check(&h)?;
    let asked = q["user_id"].split(',').any(|id| id == "7");
    let ada = json!({"user_id": "7", "client_id": "77", "game_id": "1001",
                     "data": {"status": "Level 2"}});
    ok(json!({"total_count": 1, "limit": 250, "items": if asked { vec![ada] } else { vec![] }}))
}

async fn set_status(
    State(m): State<Mock>,
    h: HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> Answer {
    m.check(&h)?;
    if body["presence"] != "online" || !body["version"].is_string() {
        return Err(StatusCode::BAD_REQUEST);
    }
    m.lock().social.status.push(body["game_id"].as_str().map(str::to_owned));
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn clear_status(State(m): State<Mock>, h: HeaderMap) -> Answer {
    m.check(&h)?;
    m.lock().social.status.push(None);
    Ok(StatusCode::NO_CONTENT.into_response())
}

// Chat ------------------------------------------------------------------------

async fn rooms(State(m): State<Mock>, h: HeaderMap) -> Answer {
    m.check(&h)?;
    let unread = m.lock().social.unread;
    ok(json!({"items": [
        {"id": "500", "participants": ["42", "7"], "unread_messages_count": unread,
         "last_active": "2026-05-01T11:00:00+0000"},
        {"id": "501", "participants": ["42", "7", "8"], "unread_messages_count": 3}]}))
}

async fn open_room(
    State(m): State<Mock>,
    h: HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> Answer {
    m.check(&h)?;
    if body != json!({"participants": ["7"]}) {
        return Err(StatusCode::FORBIDDEN);
    }
    ok(json!({"id": "500", "participants": ["42", "7"], "unread_messages_count": 0}))
}

async fn messages(
    State(m): State<Mock>,
    h: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Answer {
    m.check(&h)?;
    let limit: usize = q["limit"].parse().unwrap();
    let s = &m.lock().social;
    let end = q
        .get("before_message")
        .map_or(s.messages.len(), |b| s.messages.iter().position(|m| m["id"] == **b).unwrap());
    // Newest first, the client has to sort.
    let items: Vec<&Value> = s.messages[end.saturating_sub(limit)..end].iter().rev().collect();
    ok(json!({"items": items}))
}

async fn send(State(m): State<Mock>, h: HeaderMap, axum::Json(body): axum::Json<Value>) -> Answer {
    m.check(&h)?;
    {
        let s = &mut m.lock().social;
        s.posts += 1;
        if s.broken {
            return Err(StatusCode::BAD_GATEWAY);
        }
    }
    let text = body["content"].as_str().ok_or(StatusCode::BAD_REQUEST)?;
    ok(m.add_message("42", text))
}

async fn read(State(m): State<Mock>, h: HeaderMap, Path(id): Path<String>) -> Answer {
    m.check(&h)?;
    let s = &mut m.lock().social;
    assert_eq!(s.messages.last().unwrap()["id"], *id);
    s.unread = 0;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// Profiles --------------------------------------------------------------------

/// Whether the website knows the visitor. It ignores tokens, like the real one.
fn known(m: &Mock, h: &HeaderMap) -> bool {
    let cookies = h.get("cookie").and_then(|c| c.to_str().ok());
    assert!(cookies.is_none_or(|c| c == SESSION), "unexpected cookies");
    assert!(cookies.is_none() || !h.contains_key("authorization"));
    cookies.is_some() && !m.lock().social.logged_out
}

fn visible(id: &str, known: bool) -> bool {
    match id {
        "8" | "42" => known,
        "10" => false,
        _ => true,
    }
}

async fn website_user(State(m): State<Mock>, h: HeaderMap) -> Answer {
    ok(match known(&m, &h) {
        true => json!({"isLoggedIn": true, "userId": "900042", "username": "tester"}),
        false => json!({"isLoggedIn": false}),
    })
}

async fn games(
    State(m): State<Mock>,
    h: HeaderMap,
    Path(who): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Answer {
    let (id, _) = PEOPLE.iter().find(|p| p.1 == who).ok_or(StatusCode::NOT_FOUND)?;
    if !visible(id, known(&m, &h)) {
        return Err(StatusCode::FORBIDDEN);
    }
    let never = |id: &str, title: &str| json!({"game": {"id": id, "title": title, "url": "/en/game/never"}, "stats": []});
    let page = q["page"].as_str();
    // The second page repeats a game, as if somebody had just played.
    let items = match page {
        "1" => vec![recent(id), never("9", "Never Played")],
        "2" => vec![never("9", "Never Played"), never("11", "Another Quest")],
        _ => panic!("page {page}"),
    };
    ok(json!({"page": page, "pages": 2, "total": 3, "_embedded": {"items": items}}))
}

fn recent(player: &str) -> Value {
    json!({"game": {"id": "1001", "title": "Mock Quest", "url": "/en/game/mock_1001",
                    "achievementSupport": true, "image": "https://images.gog.com/quest.png"},
           "stats": {player: {"playtime": 90, "lastSession": "2026-05-01T10:00:00+00:00",
                           "achievementsPercentage": 50}}})
}

fn activities() -> Value {
    let user = json!({"username": "Ada", "avatar": "https://images.gog.com/ada.jpg"});
    let quest = json!({"title": "Mock Quest", "url": "https://www.gog.com/en/game/mock_1001"});
    let earned = |name: &str| {
        json!({"name": name, "description": "Do it", "rarityLevelSlug": "Rare", "rarity": 4.2,
               "user": user, "product": quest})
    };
    let payloads = [
        ("ACHIEVEMENT", json!([earned("One"), earned("Two")])),
        ("FIRST_TIME_PLAYED_MILESTONE", json!({"product": quest, "user": user})),
        ("PLAYTIME_MILESTONE", json!({"product": quest, "user": user, "playtime": 600})),
        (
            "ACHIEVEMENTS_MILESTONE",
            json!({"product": quest, "user": user, "achievements_percentage": 25}),
        ),
        (
            "PRODUCT_REVIEW",
            json!({"product": quest, "user": user, "title": "Great", "body": "Play it.",
                   "rating": 5, "reviewUrl": "x"}),
        ),
        (
            "FORUM_TOPIC_CREATED",
            json!({"user": user, "forumName": "General", "topicTitle": "Hello",
                   "firstPostText": "Hello <br \\/>world",
                   "url": "https://www.gog.com/forum/general/hello"}),
        ),
        ("CUSTOM_POST", json!({"user": user, "post": {"text": "A thought", "images": []}})),
        ("SOMETHING_NEW", json!({"user": user})),
    ];
    let list = payloads.into_iter().enumerate().map(|(n, (kind, payload))| {
        json!({"id": n.to_string(), "type": kind, "userId": "7",
               "createdAt": 1_606_445_030 - n as i64 * 86400, "payload": payload})
    });
    list.collect()
}

async fn profile(State(m): State<Mock>, h: HeaderMap, Path(who): Path<String>) -> Answer {
    let known = known(&m, &h);
    let found = PEOPLE.iter().find(|p| p.1.eq_ignore_ascii_case(&who));
    let (id, name) = found.ok_or(StatusCode::NOT_FOUND)?;
    let mut data = vec![(
        "profileUser",
        json!({"username": name, "created_date": "2015-12-04T14:02:42+00:00", "userId": id,
               "avatars": avatar(id),
               "stats": {"games_owned": "341", "achievements": null, "hours_played": 5},
               "background": {"name": "Mock", "background_dominant_color": [49, 46, 28]}}),
    )];
    if visible(id, known) {
        let me = json!({"id": "42", "user": {"id": "42", "username": "tester"}, "status": 3,
                        "date_accepted": {"date": "2020-11-26 18:07:59.000000", "timezone": "UTC"},
                        "stats": {"games_owned": "3", "achievements": "1", "hours_played": 2}});
        let achievement = json!({"name": "Night Owl", "description": "Stay up",
                                 "rarityLevelSlug": "Common"});
        data.extend([
            ("profileUserPreferences", json!({"bio": "I count\nthings."})),
            ("profileUserFriends", if ["7", "8"].contains(id) { json!([me]) } else { json!([]) }),
            ("recentGames", json!([recent(id)])),
            ("activities", activities()),
            ("recentAchievements", json!([{"achievement": achievement}])),
        ]);
    }
    let lines: String = data
        .into_iter()
        .map(|(key, value)| format!("    window.profilesData.{key} = {value};\n"))
        .collect();
    let page = format!("<!DOCTYPE html>\n<html><script>\n{lines}</script></html>");
    Ok(axum::response::Html(page).into_response())
}

// Live news -------------------------------------------------------------------

fn field(number: u8, bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![number << 3 | 2];
    // Two bytes are enough for the length.
    out.extend([(bytes.len() & 0x7f) as u8 | 0x80, (bytes.len() >> 7) as u8]);
    out.extend(bytes);
    out
}

/// A frame with the message type and extra header bytes.
fn frame(kind: u8, extra: &[u8], body: &[u8]) -> Message {
    let mut head = vec![0x08, 2, 0x10, kind];
    head.extend(extra);
    let mut out = vec![0, head.len() as u8];
    out.extend(head);
    out.extend(body);
    Message::Binary(Bytes::from(out))
}

async fn pusher(State(m): State<Mock>, ws: WebSocketUpgrade) -> Response {
    if m.lock().social.deaf {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    ws.on_upgrade(move |socket| serve_news(m, socket))
}

async fn serve_news(m: Mock, mut socket: WebSocket) {
    let mut news = m.lock().social.news.subscribe();
    let Some(Ok(Message::Binary(hello))) = socket.recv().await else { return };
    let token = format!("Bearer access-{}", m.lock().tokens);
    let known = hello.ends_with(token.as_bytes());
    // Field 101 is the status, 200 or 401.
    let status = if known { [0xa8, 0x06, 0xc8, 0x01] } else { [0xa8, 0x06, 0x91, 0x03] };
    let _ = socket.send(frame(2, &status, &[])).await;
    if !known {
        return;
    }
    loop {
        tokio::select! {
            request = socket.recv() => match request {
                Some(Ok(Message::Binary(_))) => {
                    let _ = socket.send(frame(4, &[], &[])).await;
                }
                Some(Ok(_)) => {}
                _ => return,
            },
            Ok((topic, content)) = news.recv() => {
                let mut body = field(1, topic.as_bytes());
                body.extend(field(2, content.as_bytes()));
                let _ = socket.send(frame(5, &[], &body)).await;
            }
        }
    }
}
