//! Invented friends who even answer.

use std::collections::HashMap;
use std::time::Duration;

use gog_core::models::{
    Activity, ActivityKind, Circle, Earned, Friend, FriendGames, Message, PlayedGame, Presence,
    Profile, Room, Stats,
};
use gog_core::pusher::News;
use gog_core::util;

use super::{Demo, library_games, store_items};
use crate::art;
use crate::msg::{Bond, Event, Level};

const FRIENDS: [&str; 4] = ["Marlow_77", "pixelwitch", "SaltyCaptain", "tea.and.dice"];
/// More people who have a profile.
const OTHERS: [&str; 5] = ["NightHeron", "old_kettle", "moonwhale", "RustyCompass", "demo_player"];
const ANSWERS: [&str; 4] = [
    "Ha, same here!",
    "Give me ten minutes, I am in the middle of a boss fight.",
    "Sounds good. Tonight at eight?",
    "I am only a demo, but thank you for asking.",
];

pub(super) struct Social {
    circle: Circle,
    chats: HashMap<String, Vec<Message>>,
    unread: HashMap<String, u32>,
    last_id: u64,
    website: bool,
}

fn person(name: &str) -> Friend {
    Friend { id: name.into(), name: name.into(), avatar: Some(format!("avatar of {name}")) }
}

impl Default for Social {
    fn default() -> Self {
        let mut s = Self {
            circle: Circle {
                friends: FRIENDS.map(person).to_vec(),
                received: vec![person("NightHeron")],
                sent: vec![person("old_kettle")],
            },
            chats: HashMap::new(),
            unread: HashMap::from([("pixelwitch".into(), 2)]),
            last_id: 0,
            website: false,
        };
        let now = util::now();
        for (friend, mine, minutes, text) in [
            ("Marlow_77", false, 3000, "Did you finish Echoes Under Glass?"),
            ("Marlow_77", true, 2990, "Almost. The mirror room is driving me mad."),
            ("Marlow_77", false, 2989, "Look at the floor, not at the mirrors :)"),
            ("Marlow_77", true, 95, "You were right. Done!"),
            ("pixelwitch", true, 500, "Is Lanternfall any good?"),
            ("pixelwitch", false, 42, "It is lovely. The second half is even better."),
            ("pixelwitch", false, 41, "And it runs natively on Linux."),
        ] {
            s.add(friend, mine, now - minutes * 60, text);
        }
        s
    }
}

impl Social {
    fn add(&mut self, friend: &str, mine: bool, time: i64, text: &str) -> Message {
        self.last_id += 1;
        let message = Message {
            id: self.last_id.to_string(),
            // The id of the demo user.
            sender: if mine { "1".into() } else { friend.into() },
            text: text.into(),
            time,
        };
        self.chats.entry(friend.into()).or_default().push(message.clone());
        message
    }
}

/// Games of a user, always the same for the same name.
fn games(name: &str) -> Vec<PlayedGame> {
    let owned = library_games().into_iter().map(|g| (g.id, g.title, g.slug));
    let others = store_items().into_iter().map(|i| (i.id, i.title, i.slug));
    let mut games: Vec<PlayedGame> = owned
        .chain(others)
        .map(|(id, title, slug)| (art::seed(&(name.to_owned() + &title)), id, title, slug))
        .filter(|(seed, ..)| seed % 3 == 0)
        .map(|(seed, id, title, slug)| PlayedGame {
            id,
            title,
            url: format!("https://www.gog.com/en/game/{slug}"),
            seconds: u64::from(seed % 200_000),
            last_played: util::now() - i64::from(seed % 400) * 86400,
            achievements: (seed % 2 == 0).then_some((seed / 7 % 101) as f32),
            image: None,
        })
        .collect();
    games.sort_by(|a, b| b.last_played.cmp(&a.last_played).then_with(|| a.title.cmp(&b.title)));
    // The store also has some of the owned games.
    games.dedup_by(|a, b| a.title == b.title);
    games
}

/// Somebody who shows themselves only on the website.
const SHY: &str = "RustyCompass";

fn profile(name: &str) -> Option<Profile> {
    let name = *FRIENDS.iter().chain(&OTHERS).find(|n| n.eq_ignore_ascii_case(name))?;
    let seed = art::seed(name);
    let games = games(name);
    let game = |n: usize| {
        let g = &games[n % games.len()];
        Some((g.title.clone(), g.url.clone()))
    };
    let earned = |name: &str, description: &str, rarity: &str| Earned {
        name: name.into(),
        description: description.into(),
        rarity: rarity.into(),
    };
    let achievements = vec![
        earned("Night Owl", "Play past midnight.", "Common"),
        earned("Collector", "Find every lantern.", "Rare"),
        earned("No Way Back", "Finish the game without saving.", "Very rare"),
        earned("Sightseer", "Visit all locations.", "Uncommon"),
    ];
    let forum = "https://www.gog.com/forum/general/";
    let kinds = [
        (2, game(0), ActivityKind::Earned(achievements.clone())),
        (6, game(1), ActivityKind::Started),
        (11, game(0), ActivityKind::Playtime(36_000)),
        (
            30,
            game(2),
            ActivityKind::Review {
                title: "A quiet little wonder".into(),
                text: "I expected a puzzle game and got a story I still think about. Play it with \
                       headphones, take your time, and do not read the wiki."
                    .into(),
                rating: Some(4.5),
            },
        ),
        (64, None, ActivityKind::Post("Finally finished the attic. Time for more games!".into())),
        (
            200,
            None,
            ActivityKind::Topic {
                forum: "General discussion".into(),
                title: "Which game do you replay every winter?".into(),
                url: forum.into(),
                text: "Snow outside, tea on the desk. What do you start first?".into(),
            },
        ),
        (420, game(3), ActivityKind::Progress(100.0)),
    ];
    let activities =
        kinds.map(|(days, game, kind)| Activity { time: util::now() - days * 86400, game, kind });
    let friends = FRIENDS.iter().chain(&OTHERS).filter(|n| **n != name && **n != "old_kettle");
    let stats = |seed: u32, games: usize| Stats {
        games: Some(games as u64),
        achievements: Some(u64::from(seed % 4000)),
        hours: Some(u64::from(seed / 5 % 2500)),
    };
    Some(Profile {
        user: person(name),
        since: format!("20{:02}-0{}-1{}", 9 + seed % 14, 1 + seed % 9, seed / 7 % 9),
        friends_since: if FRIENDS.contains(&name) { "2024-02-17".into() } else { String::new() },
        bio: "Slow games, long nights and too many browser tabs. Always happy about \
              recommendations for good stories."
            .into(),
        stats: stats(seed, games.len()),
        color: Some(art::hsv(seed % 360, 0.5, 0.5)),
        hidden: name == SHY,
        recent: games.iter().take(4).cloned().collect(),
        achievements,
        activities: activities.to_vec(),
        friends: friends.map(|n| (person(n), stats(art::seed(n), 12))).collect(),
    })
}

impl Demo {
    pub(super) fn friends(&self) {
        let (circle, rooms) = {
            let s = self.lock();
            if !s.signed_in {
                return;
            }
            let rooms = s.social.chats.keys().map(|f| Room {
                id: format!("room of {f}"),
                friend: f.clone(),
                unread: s.social.unread.get(f).copied().unwrap_or(0),
            });
            (s.social.circle.clone(), rooms.collect())
        };
        self.send(Event::Circle(Ok(circle)));
        self.send(Event::Rooms(rooms));
        let plays = Presence { game: Some("12".into()), text: "Chapter 3".into() };
        self.send(Event::Presence(HashMap::from([
            ("Marlow_77".into(), plays),
            ("SaltyCaptain".into(), Presence::default()),
        ])));
    }

    pub(super) fn bond(&self, user: &Friend, bond: Bond) {
        let message = {
            let c = &mut self.lock().social.circle;
            let name = &user.name;
            c.received.retain(|f| f.id != user.id);
            match bond {
                Bond::Invite => {
                    c.sent.push(user.clone());
                    format!("Friend request sent to {name}")
                }
                Bond::Accept => {
                    c.friends.push(user.clone());
                    c.friends.sort_by_key(|f| f.name.to_lowercase());
                    format!("You and {name} are friends now")
                }
                Bond::Decline => format!("Request from {name} declined"),
                Bond::Cancel => {
                    c.sent.retain(|f| f.id != user.id);
                    format!("Request to {name} cancelled")
                }
                Bond::Remove => {
                    c.friends.retain(|f| f.id != user.id);
                    format!("{name} is no longer your friend")
                }
            }
        };
        self.toast(Level::Good, message);
        self.friends();
    }

    pub(super) fn profile(&self, name: String) {
        let mut answer =
            profile(&name).ok_or_else(|| format!("There is no GOG user called {name}"));
        if let Ok(p) = &mut answer {
            p.hidden &= !self.lock().social.website;
        }
        self.send(Event::Profile(name, Box::new(answer)));
    }

    pub(super) fn friend_games(&self, friend: Friend) {
        let games = games(&friend.name);
        let total = games.len() as u64;
        let visible = match friend.name.as_str() {
            "tea.and.dice" => false,
            SHY => self.lock().social.website,
            _ => true,
        };
        let games = visible.then_some(FriendGames { games, total });
        self.send(Event::FriendGames(friend.id, Ok(games)));
    }

    pub(super) fn website(&self) {
        self.lock().social.website = true;
        self.toast(Level::Good, "You see profiles like on gog.com now");
        self.send(Event::Website(true));
    }

    pub(super) fn messages(&self, friend: String, older: bool) {
        let messages = match older {
            true => Vec::new(),
            false => self.lock().social.chats.get(&friend).cloned().unwrap_or_default(),
        };
        let answer = Ok((format!("room of {friend}"), messages));
        self.send(Event::Messages { friend, older, answer });
    }

    pub(super) fn read(&self, room: &str) {
        if let Some(friend) = room.strip_prefix("room of ") {
            self.lock().social.unread.remove(friend);
        }
    }

    pub(super) async fn say(&self, friend: String, text: String) {
        tokio::time::sleep(Duration::from_millis(150)).await;
        let message = self.lock().social.add(&friend, true, util::now(), &text);
        let answer = ANSWERS[message.id.parse::<usize>().unwrap_or(0) % ANSWERS.len()];
        let room = format!("room of {friend}");
        let said = Event::Said {
            friend: friend.clone(),
            room: Some(room.clone()),
            answer: Ok(Some(message)),
        };
        self.send(said);
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let message = {
            let mut s = self.lock();
            *s.social.unread.entry(friend.clone()).or_default() += 1;
            s.social.add(&friend, false, util::now(), answer)
        };
        self.send(Event::News(News::Message { room, name: friend, message }));
    }
}
