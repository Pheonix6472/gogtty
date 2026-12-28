//! Friends, friend requests, chat and profiles.
//!
//! GOG documents none of this. The routes for friends and rooms are the ones
//! the website and the Galaxy SDK use. Profiles are read from the data the
//! website's profile page carries for its own scripts.

use std::collections::{HashMap, HashSet};

use futures::stream::{self, StreamExt, TryStreamExt};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

use crate::api::{Api, text};
use crate::error::{Error, Result};
use crate::models::*;
use crate::util::{absolute_link, clean, rich_text};

/// Messages per request.
const PAGE: &str = "50";

/// Pages of a list of games, with 50 on each.
const MOST_PAGES: u64 = 60;

/// Friend states of GOG.
const INVITED: u8 = 1;
const FRIENDS: u8 = 3;

impl Api {
    /// Address below `/users/<me>` of a service.
    async fn mine(&self, base: &str, path: &[&str]) -> Result<String> {
        let me = self.auth.user_id().await.ok_or(Error::NotLoggedIn)?;
        let mut url = format!("{base}/users/{me}");
        for part in path {
            // Parts from the network must not lead to another address.
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                return Err(Error::Format("an id".into()));
            }
            url = url + "/" + part;
        }
        Ok(url)
    }

    /// Change something. Unlike other requests this is never repeated after a
    /// failure, or a message could arrive twice.
    pub(crate) async fn change(
        &self,
        method: Method,
        url: &str,
        body: Option<Value>,
        what: &str,
    ) -> Result<Value> {
        let mut token = self.auth.token().await?;
        let mut fresh = false;
        loop {
            let mut req = self.http.request(method.clone(), url).bearer_auth(&token.access_token);
            if let Some(body) = &body {
                req = req.json(body);
            }
            let resp = req.send().await?;
            let status = resp.status();
            // Refused before anything happened.
            if status == StatusCode::UNAUTHORIZED && !fresh {
                fresh = true;
                token = self.auth.refresh().await?;
                continue;
            }
            let data = resp.bytes().await.unwrap_or_default();
            let answer = serde_json::from_slice(&data).unwrap_or(Value::Null);
            if status.is_success() {
                return Ok(answer);
            }
            return Err(refusal(&answer)
                .unwrap_or_else(|| Error::Http { status: status.as_u16(), what: what.into() }));
        }
    }

    // ---- friends -------------------------------------------------------

    pub async fn friends(&self) -> Result<Vec<Friend>> {
        let url = self.mine(&self.endpoints.chat, &["friends"]).await?;
        let raw: Value = self.authed("your friends", |c| c.get(&url)).await?;
        Ok(people(&raw))
    }

    /// Open friend requests, received or sent.
    pub async fn invites(&self, sent: bool) -> Result<Vec<Friend>> {
        let list = if sent { "sent_invites" } else { "invites" };
        let url = self.mine(&self.endpoints.users, &[list]).await?;
        let raw: Value = self.authed("friend requests", |c| c.get(&url)).await?;
        let mut found = people(&raw);
        for person in found.iter_mut().filter(|p| p.name.is_empty()) {
            if let Ok(p) = self.person(&person.id).await {
                *person = p;
            }
        }
        found.retain(|p| !p.name.is_empty());
        Ok(found)
    }

    /// Name and picture of a user.
    pub async fn person(&self, id: &str) -> Result<Friend> {
        let url = format!("{}/users/{id}", self.endpoints.users);
        let raw: Value = self.get(url, "a user").await?;
        person(&raw).ok_or_else(|| Error::Format("a user".into()))
    }

    pub async fn invite(&self, id: &str) -> Result<()> {
        self.set_friend(Method::PUT, id, INVITED).await
    }

    pub async fn accept_invite(&self, id: &str) -> Result<()> {
        self.set_friend(Method::POST, id, FRIENDS).await
    }

    async fn set_friend(&self, method: Method, id: &str, status: u8) -> Result<()> {
        let url = self.mine(&self.endpoints.users, &["friends", id]).await?;
        self.change(method, &url, Some(json!({"status": status})), "the friend request").await?;
        Ok(())
    }

    pub async fn decline_invite(&self, id: &str) -> Result<()> {
        let url = self.mine(&self.endpoints.users, &["invites", id]).await?;
        self.change(Method::DELETE, &url, None, "the friend request").await?;
        Ok(())
    }

    /// Take back a request that nobody has answered yet.
    pub async fn cancel_invite(&self, id: &str) -> Result<()> {
        // By now they may be friends, and nobody wants to end that.
        if !self.is_invited(id).await? {
            return Err(Error::other("This request is not open any more"));
        }
        // GOG documents no way to do this. The request was made by adding the
        // friend, so removing the friend should undo it. If not, this is a
        // request like the ones others sent. The list knows whether it worked.
        let removed = self.remove_friend(id).await;
        if !self.is_invited(id).await? {
            return Ok(());
        }
        let declined = self.decline_invite(id).await;
        if !self.is_invited(id).await? {
            return Ok(());
        }
        removed.and(declined)?;
        Err(Error::other("GOG did not cancel the request"))
    }

    async fn is_invited(&self, id: &str) -> Result<bool> {
        let url = self.mine(&self.endpoints.users, &["sent_invites"]).await?;
        let raw: Value = self.authed("friend requests", |c| c.get(&url)).await?;
        Ok(people(&raw).iter().any(|p| p.id == id))
    }

    pub async fn remove_friend(&self, id: &str) -> Result<()> {
        let url = self.mine(&self.endpoints.users, &["friends", id]).await?;
        self.change(Method::DELETE, &url, None, "your friends").await?;
        Ok(())
    }

    /// Which of these users are online.
    pub async fn presence(&self, ids: &[String]) -> Result<HashMap<String, Presence>> {
        let mut online = HashMap::new();
        for ids in ids.chunks(100) {
            let url = format!("{}/statuses?user_id={}", self.endpoints.presence, ids.join(","));
            let raw: Value = self.authed("who is online", |c| c.get(&url)).await?;
            online.extend(list(&raw).iter().filter_map(presence));
        }
        Ok(online)
    }

    /// Show friends that the user plays a game. GOG forgets it after a few
    /// minutes, so it has to be repeated.
    pub async fn set_playing(&self, game: &str) -> Result<()> {
        let url = self.mine(&self.endpoints.presence, &["status"]).await?;
        let body = json!({
            "application_type": "gogtty",
            "force_update": false,
            "presence": "online",
            "version": env!("CARGO_PKG_VERSION"),
            "game_id": game,
        });
        self.change(Method::POST, &url, Some(body), "your online status").await?;
        Ok(())
    }

    /// Appear offline again.
    pub async fn clear_status(&self) -> Result<()> {
        let url = self.mine(&self.endpoints.presence, &["status"]).await?;
        self.change(Method::DELETE, &url, None, "your online status").await?;
        Ok(())
    }

    // ---- chat ----------------------------------------------------------

    /// Chats with a single friend.
    pub async fn rooms(&self) -> Result<Vec<Room>> {
        let me = self.auth.user_id().await.ok_or(Error::NotLoggedIn)?;
        let url = self.mine(&self.endpoints.chat, &["rooms"]).await?;
        let raw: Value = self.authed("your chats", |c| c.get(&url)).await?;
        Ok(list(&raw).iter().filter_map(|r| room(r, &me)).collect())
    }

    /// Id of the chat with a friend. GOG creates it if there is none yet.
    pub async fn room_with(&self, friend: &str) -> Result<String> {
        let url = self.mine(&self.endpoints.chat, &["rooms"]).await?;
        let body = json!({"participants": [friend]});
        let raw = self.change(Method::POST, &url, Some(body), "the chat").await?;
        text(&raw["id"]).ok_or_else(|| Error::Format("a chat without id".into()))
    }

    /// The newest messages, or the ones before the message `before`. Oldest
    /// first.
    pub async fn messages(&self, room: &str, before: Option<&str>) -> Result<Vec<Message>> {
        let url = self.mine(&self.endpoints.chat, &["rooms", room, "messages"]).await?;
        let mut query = vec![("limit", PAGE)];
        query.extend(before.map(|id| ("before_message", id)));
        let raw: Value = self.authed("the messages", |c| c.get(&url).query(&query)).await?;
        let mut found: Vec<Message> = list(&raw).iter().filter_map(message).collect();
        found.sort_by_key(Message::order);
        Ok(found)
    }

    /// Returns the message as GOG stored it, if the answer contains it.
    pub async fn send_message(&self, room: &str, text: &str) -> Result<Option<Message>> {
        let url = self.mine(&self.endpoints.chat, &["rooms", room, "messages"]).await?;
        let body = json!({"content": text});
        let raw = self.change(Method::POST, &url, Some(body), "your message").await?;
        Ok(message(&raw).filter(|m| !m.sender.is_empty()))
    }

    /// Mark everything up to a message as read.
    pub async fn mark_read(&self, room: &str, message: &str) -> Result<()> {
        let path = ["rooms", room, "unread_messages", message];
        let url = self.mine(&self.endpoints.chat, &path).await?;
        self.change(Method::DELETE, &url, None, "the chat").await?;
        Ok(())
    }

    // ---- profiles ------------------------------------------------------

    /// Profile page of a user on gog.com.
    pub fn profile_url(name: &str) -> Result<String> {
        if name.is_empty()
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            || name.bytes().all(|b| b == b'.')
        {
            return Err(Error::other("This is not a GOG user name"));
        }
        Ok(format!("https://www.gog.com/u/{name}"))
    }

    fn profile_path(name: &str) -> Result<String> {
        Self::profile_url(name).map(|_| format!("/u/{name}"))
    }

    pub async fn profile(&self, name: &str) -> Result<Profile> {
        let path = Self::profile_path(name)?;
        let me = self.auth.user_id().await.unwrap_or_default();
        let page = match self.profile_page(&path, "the profile").await {
            Err(Error::Http { status: 404, .. }) => {
                return Err(Error::Other(format!("There is no GOG user called {name}")));
            }
            page => page?,
        };
        let profile = parse_profile(&page, &me)
            .ok_or_else(|| Error::Format("a profile without a user".into()))?;
        if profile.hidden || profile.friends.is_empty() {
            self.check_website().await;
        }
        Ok(profile)
    }

    /// Games on the profile of a user, as far as the signed-in user may see
    /// them. `None` if they are hidden.
    pub async fn friend_games(&self, friend: &Friend) -> Result<Option<FriendGames>> {
        let path = Self::profile_path(&friend.name)?;
        let page = async |n: u64| -> Result<Value> {
            let path = format!("{path}/games/stats?sort=recent_playtime&order=desc&page={n}");
            let body = self.profile_page(&path, "the games").await?;
            serde_json::from_str(&body).map_err(|e| Error::Format(format!("the games: {e}")))
        };
        let first = match page(1).await {
            Err(Error::Http { status: 401 | 403 | 404, .. }) => {
                self.check_website().await;
                return Ok(None);
            }
            first => first?,
        };
        let pages = first["pages"].as_u64().unwrap_or(1).min(MOST_PAGES);
        let rest: Vec<Value> = stream::iter(2..=pages).map(&page).buffered(4).try_collect().await?;
        let mut games = Vec::new();
        for raw in std::iter::once(&first).chain(&rest) {
            games.extend(played(&raw["_embedded"]["items"], &friend.id));
        }
        // Somebody who plays right now moves games between the pages.
        let mut known = HashSet::new();
        games.retain(|g: &PlayedGame| known.insert(g.id.clone()));
        Ok(Some(FriendGames { games, total: first["total"].as_u64().unwrap_or(0) }))
    }
}

impl Message {
    /// Sorts messages by age. Ids grow, but only make sense as numbers.
    pub fn order(&self) -> (i64, u64) {
        (self.time, self.id.parse().unwrap_or(u64::MAX))
    }
}

/// Reasons GOG gives in its own words.
fn refusal(answer: &Value) -> Option<Error> {
    let text = match answer["error"].as_str()? {
        "invite_exists" => "You already sent this user a request",
        "friend_exists" => "You are already friends",
        "opposite_invite_exists" => "This user already sent you a request. Accept it instead",
        "invite_not_exists" => "This request does not exist any more",
        "receiver_disallowed_inviting" => "This user does not accept requests",
        "sender_blocked_receiver" => "You blocked this user",
        "receiver_blocked_sender" => "This user does not want to be contacted",
        _ => return None,
    };
    Some(Error::other(text))
}

/// Entries of an answer that is a list or has one in `items`.
fn list(raw: &Value) -> &[Value] {
    raw["items"].as_array().or(raw.as_array()).map_or(&[], Vec::as_slice)
}

/// A user, either itself or as part of a friendship.
pub(crate) fn person(raw: &Value) -> Option<Friend> {
    let inner = if raw["user"].is_object() { &raw["user"] } else { raw };
    let id = [&raw["user_id"], &inner["id"], &raw["id"]].into_iter().find_map(text)?;
    let picture = |v: &Value| {
        let sizes = ["medium_2x", "medium", "large", "small_2x"];
        let url = v.as_str().or_else(|| sizes.iter().find_map(|s| v[s].as_str()))?;
        absolute_link(url)
    };
    Some(Friend {
        id,
        name: clean(inner["username"].as_str().unwrap_or("")),
        avatar: ["avatars", "avatar", "images"].iter().find_map(|k| picture(&inner[k])),
    })
}

fn people(raw: &Value) -> Vec<Friend> {
    let mut found: Vec<Friend> = list(raw).iter().filter_map(person).collect();
    found.sort_by_key(|f| f.name.to_lowercase());
    found
}

/// Only users who are online have an entry.
pub(crate) fn presence(raw: &Value) -> Option<(String, Presence)> {
    Some((
        text(&raw["user_id"])?,
        Presence {
            game: text(&raw["game_id"]).filter(|g| g != "0"),
            text: clean(raw["data"]["status"].as_str().unwrap_or("")),
        },
    ))
}

fn room(raw: &Value, me: &str) -> Option<Room> {
    let ids = raw["participants"].as_array()?.iter();
    let ids =
        ids.filter_map(|p| text(p).or_else(|| text(&p["user_id"])).or_else(|| text(&p["id"])));
    let mut others = ids.filter(|id| id != me);
    let friend = others.next()?;
    // Groups cannot be shown.
    others.next().is_none().then_some(())?;
    Some(Room {
        id: text(&raw["id"])?,
        friend,
        unread: raw["unread_messages_count"].as_u64().unwrap_or(0) as u32,
    })
}

/// A message from the list or from a notification, which name things
/// differently.
pub(crate) fn message(raw: &Value) -> Option<Message> {
    let either = |a: &str, b: &str| if raw[a].is_null() { raw[b].clone() } else { raw[a].clone() };
    let sender = either("from", "sender_id");
    let content = either("content", "message_content");
    let invitation = raw["type"].as_str().is_some_and(|t| t.contains("invit"));
    Some(Message {
        id: text(&raw["id"])?,
        // A user in the list, only the id in a notification.
        sender: [&sender, &sender["user_id"], &sender["id"]]
            .into_iter()
            .find_map(text)
            .unwrap_or_default(),
        text: match content.as_str() {
            Some(text) if !invitation => lines(text),
            _ => "[invitation to a game]".into(),
        },
        time: moment(&either("date", "publish_date")),
    })
}

/// Text of a user, without anything that could drive the terminal.
fn lines(raw: &str) -> String {
    let lines: Vec<String> = raw.lines().map(|l| clean(&l.replace('\t', "    "))).collect();
    lines.join("\n").trim().to_owned()
}

/// Unix time from any of the ways GOG writes it, or zero.
fn moment(raw: &Value) -> i64 {
    let number = raw.as_i64().or_else(|| raw.as_str()?.parse().ok());
    if let Some(n) = number {
        return if n > 100_000_000_000 { n / 1000 } else { n };
    }
    let Some(date) = raw.as_str().or(raw["date"].as_str()) else { return 0 };
    let zoned = chrono::DateTime::parse_from_rfc3339(date)
        .or_else(|_| chrono::DateTime::parse_from_str(date, "%Y-%m-%dT%H:%M:%S%z"));
    let plain = || chrono::NaiveDateTime::parse_from_str(date, "%Y-%m-%d %H:%M:%S%.f");
    zoned.map(|d| d.timestamp()).or_else(|_| plain().map(|d| d.and_utc().timestamp())).unwrap_or(0)
}

fn day(raw: &Value) -> String {
    let date = raw.as_str().or(raw["date"].as_str()).and_then(|d| d.get(..10));
    clean(date.unwrap_or(""))
}

/// GOG switches between numbers and strings here, too.
fn number(raw: &Value) -> Option<u64> {
    raw.as_u64().or_else(|| raw.as_str()?.parse().ok())
}

fn stats(raw: &Value) -> Stats {
    Stats {
        games: number(&raw["games_owned"]),
        achievements: number(&raw["achievements"]),
        hours: number(&raw["hours_played"]),
    }
}

fn played(raw: &Value, user: &str) -> Vec<PlayedGame> {
    let items = raw.as_array().map_or(&[][..], Vec::as_slice);
    let games = items.iter().filter_map(|i| {
        let game = &i["game"];
        // An empty list instead of an object for games never played.
        let stats = &i["stats"][user];
        Some(PlayedGame {
            id: text(&game["id"])?,
            title: clean(game["title"].as_str()?),
            url: game["url"].as_str().and_then(absolute_link).unwrap_or_default(),
            seconds: stats["playtime"].as_u64().unwrap_or(0) * 60,
            last_played: moment(&stats["lastSession"]),
            achievements: stats["achievementsPercentage"].as_f64().map(|p| p as f32),
            image: game["image"].as_str().and_then(absolute_link),
        })
    });
    games.collect()
}

fn earned(raw: &Value) -> Option<Earned> {
    Some(Earned {
        name: clean(raw["name"].as_str()?),
        description: clean(raw["description"].as_str().unwrap_or("")),
        rarity: clean(raw["rarityLevelSlug"].as_str().unwrap_or("")),
    })
}

fn activity(raw: &Value) -> Option<Activity> {
    let payload = &raw["payload"];
    let word = |key: &str| clean(payload[key].as_str().unwrap_or(""));
    let prose = |raw: &Value| rich_text(raw.as_str().unwrap_or("")).plain();
    let list = payload.as_array().map_or(&[][..], Vec::as_slice);
    let product = &list.first().unwrap_or(payload)["product"];
    let game = product["title"].as_str().map(|title| {
        (clean(title), product["url"].as_str().and_then(absolute_link).unwrap_or_default())
    });
    let kind = match raw["type"].as_str()? {
        "FIRST_TIME_PLAYED_MILESTONE" => ActivityKind::Started,
        "PLAYTIME_MILESTONE" => ActivityKind::Playtime(number(&payload["playtime"])? * 60),
        "ACHIEVEMENT" => ActivityKind::Earned(list.iter().filter_map(earned).collect()),
        "ACHIEVEMENTS_MILESTONE" => {
            ActivityKind::Progress(payload["achievements_percentage"].as_f64()? as f32)
        }
        "PRODUCT_REVIEW" => ActivityKind::Review {
            title: word("title"),
            text: prose(&payload["body"]),
            rating: payload["rating"].as_f64().map(|r| r as f32),
        },
        "FORUM_TOPIC_CREATED" => ActivityKind::Topic {
            forum: word("forumName"),
            title: word("topicTitle"),
            url: payload["url"].as_str().and_then(absolute_link).unwrap_or_default(),
            text: prose(&payload["firstPostText"]),
        },
        "CUSTOM_POST" => ActivityKind::Post(prose(&payload["post"]["text"])),
        _ => return None,
    };
    Some(Activity { time: moment(&raw["createdAt"]), game, kind })
}

/// Read what the profile page assigns to `window.profilesData.<name>`.
fn page_data(html: &str, name: &str) -> Option<Value> {
    let mark = format!("window.profilesData.{name} = ");
    // At the start of a line, so that no text of a user can pose as data.
    let at = html
        .match_indices(&mark)
        .find(|(i, _)| html[..*i].trim_end_matches([' ', '\t']).ends_with('\n'))?
        .0;
    let rest = &html[at + mark.len()..];
    serde_json::Deserializer::from_str(rest).into_iter::<Value>().next()?.ok()
}

/// Read a profile page. `me` is the id of the signed-in user.
pub fn parse_profile(html: &str, me: &str) -> Option<Profile> {
    let user = page_data(html, "profileUser")?;
    let data = |name: &str| page_data(html, name);
    let rows = |name: &str| match page_data(html, name) {
        Some(Value::Array(rows)) => rows,
        _ => Vec::new(),
    };
    let color = user["background"]["background_dominant_color"].as_array();
    let color = color.and_then(|c| {
        let part = |n: usize| u8::try_from(c.get(n)?.as_u64()?).ok();
        Some([part(0)?, part(1)?, part(2)?])
    });
    let who = person(&json!({"id": user["userId"], "user": {
        "id": user["userId"], "username": user["username"], "avatars": user["avatars"]}}))?;
    let friends = rows("profileUserFriends");
    let ours = friends.iter().find(|f| text(&f["id"]).is_some_and(|id| id == me));
    let recent = data("recentGames");
    Some(Profile {
        since: day(&user["created_date"]),
        friends_since: ours.map(|f| day(&f["date_accepted"])).unwrap_or_default(),
        bio: lines(
            data("profileUserPreferences").unwrap_or_default()["bio"].as_str().unwrap_or(""),
        ),
        stats: stats(&user["stats"]),
        color,
        hidden: recent.is_none() && data("activities").is_none(),
        recent: played(&recent.unwrap_or_default(), &who.id),
        achievements: rows("recentAchievements")
            .iter()
            .filter_map(|a| earned(&a["achievement"]))
            .collect(),
        activities: rows("activities").iter().filter_map(activity).collect(),
        friends: friends.iter().filter_map(|f| Some((person(f)?, stats(&f["stats"])))).collect(),
        user: who,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_in_all_formats() {
        for raw in [
            json!("2026-05-01T10:00:00+00:00"),
            json!("2026-05-01T12:00:00+0200"),
            json!({"date": "2026-05-01 10:00:00.000000", "timezone": "UTC"}),
            json!(1_777_629_600),
            json!("1777629600"),
            json!(1_777_629_600_000_i64),
        ] {
            assert_eq!(moment(&raw), 1_777_629_600, "{raw}");
        }
        assert_eq!(moment(&Value::Null), 0);
    }

    #[test]
    fn messages_from_list_and_notification() {
        let a = message(&json!({"id": 5, "type": "chat_message", "content": "Hi\u{1b}[2J\nyou",
                                "date": "2026-05-01T10:00:00+00:00",
                                "from": {"user_id": "7", "username": "Ada", "is_employee": false}}));
        let b = message(&json!({"id": "5", "message_content": "Hi[2J\nyou", "sender_id": 7,
                                "publish_date": "2026-05-01T10:00:00+0000", "room_id": "1"}));
        assert_eq!(a, b);
        let a = a.unwrap();
        assert_eq!((a.sender.as_str(), a.text.as_str()), ("7", "Hi[2J\nyou"));
        let game = message(&json!({"id": 6, "type": "game_invitation", "content": "secret"}));
        assert_eq!(game.unwrap().text, "[invitation to a game]");
        assert!(message(&json!({"content": "no id"})).is_none());
    }

    #[test]
    fn rooms_with_one_friend() {
        let of =
            |p: Value| room(&json!({"id": 9, "participants": p, "unread_messages_count": 2}), "1");
        let expected = Some(Room { id: "9".into(), friend: "7".into(), unread: 2 });
        assert_eq!(of(json!(["1", "7"])), expected);
        assert_eq!(of(json!([{"id": 7}, {"id": 1}])), expected);
        assert_eq!(of(json!(["1", "7", "8"])), None);
        assert_eq!(of(json!(["1"])), None);
    }

    #[test]
    fn names_that_are_no_users() {
        assert_eq!(
            Api::profile_url("tea.and-dice_1").unwrap(),
            "https://www.gog.com/u/tea.and-dice_1"
        );
        for bad in ["", "..", ".", "a/b", "a?b", "ä", "a b"] {
            assert!(Api::profile_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn users_cannot_fake_profile_data() {
        let html = "<script>\n  window.profilesData.a = {\"bio\": \"window.profilesData.b = 1;\"};\n\
                    window.profilesData.b = [2];\n</script>";
        assert_eq!(page_data(html, "b"), Some(json!([2])));
        assert_eq!(page_data(html, "c"), None);
    }
}
