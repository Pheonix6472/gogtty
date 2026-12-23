//! Live news from GOG: messages, friend requests and who is online.
//!
//! The service talks protocol buffers over a WebSocket. Only a handful of
//! tiny messages are needed, so they are read and written by hand. The
//! definitions are in Yepoleb's gog_protocols, the order of messages follows
//! comet.

use std::time::Duration;

use futures::{SinkExt, StreamExt};
use reqwest::{StatusCode, Upgraded, header};
use serde_json::Value;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message as Frame;
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

use crate::auth::Token;
use crate::endpoints::Endpoints;
use crate::error::{Error, Result};
use crate::http::USER_AGENT;
use crate::models::{Friend, Message, Presence};
use crate::social;

/// Silence after which the connection is checked.
const BEAT: Duration = Duration::from_secs(45);
const PATIENCE: Duration = Duration::from_secs(20);
const TOPICS: [&str; 3] = ["chat", "friends", "presence"];

/// Subprotocol of all messages used here.
const SORT: u64 = 2;
const AUTH_REQUEST: u64 = 1;
const AUTH_RESPONSE: u64 = 2;
const SUBSCRIBE_REQUEST: u64 = 3;
const FROM_TOPIC: u64 = 5;

#[derive(Debug, Clone, PartialEq)]
pub enum News {
    /// A message in a room, also one the user wrote elsewhere.
    Message { room: String, name: String, message: Message },
    /// Somebody wants to become a friend.
    Request(Friend),
    /// Somebody accepted, or a friendship was confirmed elsewhere.
    Friend(Friend),
    /// Friends or requests changed in another way.
    Friends,
    /// `None` if the user went offline.
    Presence(String, Option<Presence>),
}

pub struct Pusher {
    socket: WebSocketStream<Upgraded>,
}

fn broken(what: &str) -> Error {
    Error::Format(format!("live updates: {what}"))
}

impl Pusher {
    /// Connect, sign in and subscribe.
    pub async fn connect(endpoints: &Endpoints, token: &Token) -> Result<Self> {
        let connect = async {
            let mut pusher = Self { socket: open(&endpoints.pusher).await? };
            let bearer = format!("Bearer {}", token.access_token);
            pusher.send(AUTH_REQUEST, 1, &bearer).await?;
            loop {
                let Some(packet) = pusher.packet().await? else {
                    return Err(broken("closed during sign-in"));
                };
                if packet.kind == AUTH_RESPONSE {
                    if packet.code != 200 {
                        let status = u16::try_from(packet.code).unwrap_or(500);
                        return Err(Error::Http { status, what: "live updates".into() });
                    }
                    break;
                }
            }
            for (n, topic) in TOPICS.into_iter().enumerate() {
                pusher.send(SUBSCRIBE_REQUEST, n as u64 + 2, topic).await?;
            }
            Ok(pusher)
        };
        match tokio::time::timeout(PATIENCE, connect).await {
            Ok(result) => result,
            Err(_) => Err(broken("no answer")),
        }
    }

    /// Wait for news. `None` if the connection was closed.
    pub async fn next(&mut self) -> Result<Option<News>> {
        while let Some(packet) = self.packet().await? {
            if packet.kind == FROM_TOPIC
                && let Some(news) = parse_topic(&packet.body)
            {
                return Ok(Some(news));
            }
        }
        Ok(None)
    }

    /// All requests consist of a single text.
    async fn send(&mut self, kind: u64, number: u64, text: &str) -> Result<()> {
        let mut body = Vec::new();
        put_bytes(&mut body, 1, text.as_bytes());
        let frame = Frame::Binary(encode(kind, number, &body).into());
        self.socket.send(frame).await.map_err(|_| broken("connection lost"))
    }

    async fn packet(&mut self) -> Result<Option<Packet>> {
        let mut asked = false;
        loop {
            let frame = match tokio::time::timeout(BEAT, self.socket.next()).await {
                Ok(Some(frame)) => frame.map_err(|_| broken("connection lost"))?,
                Ok(None) => return Ok(None),
                Err(_) if asked => return Err(broken("no answer")),
                Err(_) => {
                    asked = true;
                    let ping = self.socket.send(Frame::Ping(Vec::new().into())).await;
                    ping.map_err(|_| broken("connection lost"))?;
                    continue;
                }
            };
            asked = false;
            match frame {
                Frame::Binary(data) => {
                    return decode(&data).map(Some).ok_or_else(|| broken("damaged message"));
                }
                Frame::Close(_) => return Ok(None),
                _ => {}
            }
        }
    }
}

/// Open the WebSocket through reqwest, so that certificates and proxies work
/// like for everything else.
async fn open(url: &str) -> Result<WebSocketStream<Upgraded>> {
    let client = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(10))
        // HTTP/2 has no upgrades.
        .http1_only()
        .build()
        .map_err(|e| Error::other(format!("HTTP client: {e}")))?;
    let key = generate_key();
    let resp = client
        .get(url)
        .header(header::CONNECTION, "Upgrade")
        .header(header::UPGRADE, "websocket")
        .header(header::SEC_WEBSOCKET_VERSION, "13")
        .header(header::SEC_WEBSOCKET_KEY, &key)
        .send()
        .await?;
    if resp.status() != StatusCode::SWITCHING_PROTOCOLS {
        return Err(Error::Http { status: resp.status().as_u16(), what: "live updates".into() });
    }
    let accept = resp.headers().get(header::SEC_WEBSOCKET_ACCEPT);
    if accept.is_none_or(|a| a.as_bytes() != derive_accept_key(key.as_bytes()).as_bytes()) {
        return Err(broken("not a WebSocket"));
    }
    let limits =
        WebSocketConfig::default().max_message_size(Some(1 << 20)).max_frame_size(Some(1 << 20));
    let stream = resp.upgrade().await?;
    Ok(WebSocketStream::from_raw_socket(stream, Role::Client, Some(limits)).await)
}

fn parse_topic(body: &[u8]) -> Option<News> {
    let (mut topic, mut content) = (&[][..], &[][..]);
    for field in Fields(body) {
        match field? {
            (1, Field::Bytes(b)) => topic = b,
            (2, Field::Bytes(b)) => content = b,
            _ => {}
        }
    }
    let raw: Value = serde_json::from_slice(content).ok()?;
    let (key, data) = (raw["key"].as_str()?, &raw["data"]);
    let user = || crate::api::text(&data["user_id"]);
    Some(match (topic, key) {
        (b"chat", "newChatMessage" | "newChatMessageForSender") => News::Message {
            room: crate::api::text(&data["room_id"])?,
            name: crate::util::clean(data["sender_username"].as_str().unwrap_or("")),
            message: social::message(data)?,
        },
        (b"friends", "new_invite") if data["status"] == "invited" => {
            News::Request(social::person(data)?)
        }
        (b"friends", "new_friend") => News::Friend(social::person(data)?),
        (b"friends", "new_invite" | "invite_removed" | "friend_removed") => News::Friends,
        (b"presence", "new_presence_status") => {
            let (id, presence) = social::presence(data)?;
            News::Presence(id, Some(presence))
        }
        (b"presence", "delete_presence_status") => News::Presence(user()?, None),
        _ => return None,
    })
}

// Protocol buffers ------------------------------------------------------------

struct Packet {
    kind: u64,
    /// Like an HTTP status, 200 if missing.
    code: u64,
    body: Vec<u8>,
}

/// Length of the header in two bytes, header, body.
fn encode(kind: u64, number: u64, body: &[u8]) -> Vec<u8> {
    let mut head = Vec::new();
    for (field, value) in [(1, SORT), (2, kind), (3, body.len() as u64), (4, number)] {
        put_varint(&mut head, field << 3);
        put_varint(&mut head, value);
    }
    let mut out = (head.len() as u16).to_be_bytes().to_vec();
    out.extend(head);
    out.extend(body);
    out
}

fn decode(data: &[u8]) -> Option<Packet> {
    let (length, rest) = data.split_first_chunk::<2>()?;
    let (head, body) = rest.split_at_checked(u16::from_be_bytes(*length).into())?;
    let mut packet = Packet { kind: 0, code: 200, body: body.to_vec() };
    for field in Fields(head) {
        match field? {
            (2, Field::Number(n)) => packet.kind = n,
            (101, Field::Number(n)) => packet.code = n,
            _ => {}
        }
    }
    Some(packet)
}

fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn put_bytes(out: &mut Vec<u8>, field: u64, bytes: &[u8]) {
    put_varint(out, field << 3 | 2);
    put_varint(out, bytes.len() as u64);
    out.extend(bytes);
}

enum Field<'a> {
    Number(u64),
    Bytes(&'a [u8]),
    /// Fixed-size numbers, which nothing here uses.
    Other,
}

/// The fields of a message. An item is `None` where the data is damaged.
struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn varint(&mut self) -> Option<u64> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let (byte, rest) = self.0.split_first()?;
            self.0 = rest;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    }

    fn take(&mut self, length: u64) -> Option<&'a [u8]> {
        let (bytes, rest) = self.0.split_at_checked(usize::try_from(length).ok()?)?;
        self.0 = rest;
        Some(bytes)
    }

    fn field(&mut self) -> Option<(u64, Field<'a>)> {
        let tag = self.varint()?;
        let value = match tag & 7 {
            0 => Field::Number(self.varint()?),
            1 => self.take(8).map(|_| Field::Other)?,
            2 => {
                let length = self.varint()?;
                Field::Bytes(self.take(length)?)
            }
            5 => self.take(4).map(|_| Field::Other)?,
            _ => return None,
        };
        Some((tag >> 3, value))
    }
}

impl<'a> Iterator for Fields<'a> {
    type Item = Option<(u64, Field<'a>)>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.0.is_empty() {
            return None;
        }
        let field = self.field();
        if field.is_none() {
            self.0 = &[];
        }
        Some(field)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn topic(name: &str, content: &str) -> Vec<u8> {
        let mut body = Vec::new();
        put_bytes(&mut body, 1, name.as_bytes());
        put_bytes(&mut body, 2, content.as_bytes());
        body
    }

    #[test]
    fn packets_survive() {
        let body = topic("chat", &"x".repeat(300));
        let packet = decode(&encode(FROM_TOPIC, 9, &body)).unwrap();
        assert_eq!((packet.kind, packet.code), (FROM_TOPIC, 200));
        assert_eq!(packet.body, body);
        // Header with a status, as in answers.
        let refused = [0, 7, 0x08, 2, 0x10, 2, 0xa8, 0x06, 0x91];
        assert!(decode(&refused).is_none(), "cut off");
        let refused = [0, 8, 0x08, 2, 0x10, 2, 0xa8, 0x06, 0x91, 0x03];
        assert_eq!(decode(&refused).unwrap().code, 401);
    }

    #[test]
    fn damaged_packets_are_refused() {
        for bad in [&[][..], &[0], &[0, 9, 1], &[0, 1, 0x80], &[0, 2, 0x12, 0xff]] {
            assert!(decode(bad).is_none(), "{bad:?}");
        }
        assert!(parse_topic(&[0x0a, 0xff, 1]).is_none());
    }

    #[test]
    fn topics_become_news() {
        let chat = r#"{"key":"newChatMessage","data":{"id":"3","room_id":"9","sender_id":"7",
            "sender_username":"Ada","message_content":"Hi","publish_date":"2026-05-01T10:00:00+0000"}}"#;
        let Some(News::Message { room, name, message }) = parse_topic(&topic("chat", chat)) else {
            panic!("no message");
        };
        assert_eq!((room.as_str(), name.as_str(), message.text.as_str()), ("9", "Ada", "Hi"));
        let news = |t: &str, c: &str| parse_topic(&topic(t, c));
        let invite = r#"{"key":"new_invite","data":{"user_id":"7","status":"invited","user":{"username":"Ada"}}}"#;
        assert!(matches!(news("friends", invite), Some(News::Request(f)) if f.name == "Ada"));
        let playing = r#"{"key":"new_presence_status","data":{"user_id":"7","game_id":"1001","data":{"status":"Level 2"}}}"#;
        let expected = Presence { game: Some("1001".into()), text: "Level 2".into() };
        assert_eq!(news("presence", playing), Some(News::Presence("7".into(), Some(expected))));
        let gone = r#"{"key":"delete_presence_status","data":{"user_id":"7"}}"#;
        assert_eq!(news("presence", gone), Some(News::Presence("7".into(), None)));
        assert_eq!(news("chat", r#"{"key":"something_new","data":{}}"#), None);
        assert_eq!(news("chat", "not json"), None);
    }
}
