//! Friends, their profiles and the chat.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent};
use gog_core::api::Api;
use gog_core::models::{Circle, Friend, FriendGames, Message, PlayedGame, Presence, Profile, Room};
use gog_core::pusher::News;

use super::{Action, App, Apply, Button, Load, Page, Tab, View, Zone, menu};
use crate::input::Input;
use crate::msg::{Answer, Bond, Level, Request};

/// How often an open chat asks for messages while there is no live connection.
const POLL: Duration = Duration::from_secs(5);

/// Relation between the user and somebody else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relation {
    Myself,
    Friend,
    /// They sent a request.
    Received,
    /// They have not answered a request.
    Sent,
    Stranger,
    /// The list of friends is not there yet.
    Unknown,
}

/// Order of the games of a friend.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GameSort {
    #[default]
    LastPlayed,
    Playtime,
    Achievements,
    Title,
    /// Games the user has, too.
    Shared,
}

impl GameSort {
    pub const ALL: [Self; 5] =
        [Self::LastPlayed, Self::Playtime, Self::Achievements, Self::Title, Self::Shared];

    pub fn label(self) -> &'static str {
        match self {
            Self::LastPlayed => "Last played",
            Self::Playtime => "Playtime",
            Self::Achievements => "Achievements",
            Self::Title => "Title",
            Self::Shared => "In your library",
        }
    }

    fn apply(self, games: &mut [PlayedGame], mine: &HashSet<String>) {
        use std::cmp::Reverse;
        games.sort_by_cached_key(|g| g.title.to_lowercase());
        match self {
            Self::Title => {}
            Self::LastPlayed => games.sort_by_key(|g| Reverse(g.last_played)),
            Self::Playtime => games.sort_by_key(|g| Reverse(g.seconds)),
            // In tenths of a percent, games without achievements last.
            Self::Achievements => {
                games.sort_by_key(|g| Reverse(g.achievements.map(|p| (p * 10.0) as i32)));
            }
            Self::Shared => games.sort_by_key(|g| !mine.contains(&g.id)),
        }
    }
}

/// The page of a user.
pub struct Visit {
    /// The id is empty until the profile has arrived if the user typed the name.
    pub user: Friend,
    pub tab: Tab,
    pub view: View,
}

#[derive(Default)]
pub struct Chat {
    pub room: Option<String>,
    pub messages: Load<Vec<Message>>,
    pub input: Input,
    /// Messages GOG has not confirmed, oldest first. Only the first one is on
    /// its way, so that they arrive in order.
    pub outbox: Vec<String>,
    pub unread: u32,
    /// Lines between the last one and the bottom of the screen.
    pub back: usize,
    /// GOG may have older messages.
    more: bool,
    /// Older messages are on their way.
    pub asking: bool,
}

impl Chat {
    fn add(&mut self, new: Vec<Message>) -> usize {
        if !matches!(self.messages, Load::Ready(_)) {
            self.messages = Load::Ready(Vec::new());
        }
        let Load::Ready(list) = &mut self.messages else { return 0 };
        let before = list.len();
        for m in new {
            match list.iter_mut().find(|known| known.id == m.id) {
                Some(known) => *known = m,
                None => list.push(m),
            }
        }
        list.sort_by_key(Message::order);
        list.len() - before
    }
}

#[derive(Default)]
pub struct Social {
    pub circle: Load<Circle>,
    /// Who is online. `None` if GOG did not tell.
    pub online: Option<HashMap<String, Presence>>,
    /// By name in lower case.
    profiles: HashMap<String, Load<Profile>>,
    /// By id.
    pub games: HashMap<String, Load<Option<FriendGames>>>,
    pub sort: GameSort,
    /// Profiles are loaded with the session of the website.
    pub website: bool,
    pub chats: HashMap<String, Chat>,
    pub open: Option<Visit>,
    /// Pages that led to the open one.
    trail: Vec<Visit>,
    /// News arrive on their own.
    live: bool,
    poll: Option<Instant>,
    /// A game or a window covers the UI.
    pub away: bool,
}

impl Social {
    pub fn profile(&self, user: &Friend) -> Option<&Load<Profile>> {
        self.profiles.get(&user.name.to_lowercase())
    }

    pub fn relation(&self, user: &Friend, me: &str) -> Relation {
        if user.name.eq_ignore_ascii_case(me) {
            return Relation::Myself;
        }
        let Some(circle) = self.circle.ready() else { return Relation::Unknown };
        let has = |list: &[Friend]| {
            list.iter().any(|f| f.id == user.id || f.name.eq_ignore_ascii_case(&user.name))
        };
        if has(&circle.friends) {
            Relation::Friend
        } else if has(&circle.received) {
            Relation::Received
        } else if has(&circle.sent) {
            Relation::Sent
        } else {
            Relation::Stranger
        }
    }

    fn unread(&self, id: &str) -> u32 {
        self.chats.get(id).map_or(0, |c| c.unread)
    }

    /// Everybody on the friends page in display order: requests, friends,
    /// unanswered requests.
    pub fn people(&self) -> Vec<(Relation, &Friend)> {
        let Some(circle) = self.circle.ready() else { return Vec::new() };
        let online = |f: &Friend| self.online.as_ref().is_some_and(|o| o.contains_key(&f.id));
        let mut friends: Vec<&Friend> = circle.friends.iter().collect();
        // The list itself is sorted by name.
        friends.sort_by_key(|f| (self.unread(&f.id) == 0, !online(f)));
        let received = circle.received.iter().map(|f| (Relation::Received, f));
        let sent = circle.sent.iter().map(|f| (Relation::Sent, f));
        received.chain(friends.into_iter().map(|f| (Relation::Friend, f))).chain(sent).collect()
    }

    /// Unread messages and open requests.
    pub fn waiting(&self) -> usize {
        let Some(circle) = self.circle.ready() else { return 0 };
        let unread: u32 = circle.friends.iter().map(|f| self.unread(&f.id)).sum();
        circle.received.len() + unread as usize
    }
}

impl App {
    /// Id of the friend whose chat is on the screen.
    pub fn chatting(&self) -> Option<&str> {
        let open = self.social.open.as_ref()?;
        let shown = self.detail.is_none() && open.tab == Tab::Chat;
        shown.then_some(open.user.id.as_str())
    }

    /// The input field of the chat takes all keys.
    pub fn writing(&self) -> bool {
        self.chatting().is_some() && self.view().zone == Zone::Body
    }

    pub fn relation(&self, user: &Friend) -> Relation {
        self.social.relation(user, self.user.as_ref().map_or("", |u| &u.name))
    }

    pub fn visit_tabs(&self) -> Vec<Tab> {
        let Some(open) = &self.social.open else { return Vec::new() };
        let mut tabs = vec![Tab::Profile, Tab::Games, Tab::Circle];
        if self.relation(&open.user) == Relation::Friend {
            tabs.push(Tab::Chat);
        }
        tabs
    }

    /// Buttons on the page of a user.
    pub fn visit_bar(&self) -> Vec<Button> {
        let Some(open) = &self.social.open else { return Vec::new() };
        let user = || open.user.clone();
        let mut bar = Vec::new();
        let mut add = |label: &str, action, primary| {
            bar.push(Button { label: label.into(), action, primary });
        };
        match self.relation(&open.user) {
            Relation::Friend => {
                if open.tab != Tab::Chat {
                    add("Chat", Action::Chat(user()), true);
                }
                add("Remove friend…", Action::AskRemove(user()), false);
            }
            Relation::Received => {
                add("✓ Accept request", Action::Bond(user(), Bond::Accept), true);
                add("Decline", Action::Bond(user(), Bond::Decline), false);
            }
            Relation::Sent => add("Cancel request", Action::Bond(user(), Bond::Cancel), false),
            Relation::Stranger if !open.user.id.is_empty() => {
                add("+ Add friend", Action::Bond(user(), Bond::Invite), true);
            }
            _ => {}
        }
        if self.limited() {
            add("Sign in on gog.com", Action::Website, true);
        } else if let Ok(url) = Api::profile_url(&open.user.name) {
            add("Open on gog.com", Action::Link(url), false);
        }
        add("← All friends", Action::AllFriends, false);
        bar
    }

    /// Something is missing on the open tab that the website may show to the
    /// user, but not to strangers.
    pub fn limited(&self) -> bool {
        let Some(open) = self.social.open.as_ref().filter(|_| !self.social.website) else {
            return false;
        };
        let profile = self.social.profile(&open.user).and_then(Load::ready);
        match open.tab {
            Tab::Profile => profile.is_some_and(|p| p.hidden),
            Tab::Circle => profile.is_some_and(|p| p.friends.is_empty()),
            Tab::Games => {
                matches!(self.social.games.get(&open.user.id), Some(Load::Ready(None)))
            }
            _ => false,
        }
    }

    pub fn friends_bar(&self) -> Vec<Button> {
        let Some(me) = &self.user else { return Vec::new() };
        let me = Friend { id: me.id.clone(), name: me.name.clone(), avatar: None };
        let b = |label: &str, action, primary| Button { label: label.into(), action, primary };
        vec![
            b("+ Add friend", Action::AddFriend, true),
            b("My profile", Action::Friend(me), false),
            b("Refresh", Action::Refresh, false),
        ]
    }

    pub fn visit_len(&self) -> usize {
        match self.social.open.as_ref().map(|v| v.tab) {
            Some(Tab::Games) => self.friend_games().len(),
            Some(Tab::Circle) => self.their_friends().len(),
            _ => 0,
        }
    }

    pub fn friend_games(&self) -> &[PlayedGame] {
        let games = self.social.open.as_ref().and_then(|v| self.social.games.get(&v.user.id));
        games.and_then(Load::ready).and_then(Option::as_ref).map_or(&[], |g| &g.games)
    }

    pub fn their_friends(&self) -> &[(Friend, gog_core::models::Stats)] {
        let profile = self.social.open.as_ref().and_then(|v| self.social.profile(&v.user));
        profile.and_then(Load::ready).map_or(&[], |p| &p.friends)
    }

    /// Open a game a friend plays: here if the user owns it, or in the store.
    pub fn their_game(&self, game: &PlayedGame) -> Action {
        if self.game(&game.id).is_some() {
            Action::Open(game.id.clone())
        } else if game.url.is_empty() {
            Action::None
        } else {
            Action::Link(game.url.clone())
        }
    }

    pub fn visit_action(&self, n: usize) -> Action {
        match self.social.open.as_ref().map(|v| (v.tab, v.view.link)) {
            Some((Tab::Profile, link)) => {
                let link = link.and_then(|n| self.links.get(n));
                link.map_or(Action::None, |(_, url)| Action::Link(url.clone()))
            }
            Some((Tab::Games, _)) => {
                self.friend_games().get(n).map_or(Action::None, |g| self.their_game(g))
            }
            Some((Tab::Circle, _)) => {
                self.their_friends().get(n).map_or(Action::None, |f| Action::Friend(f.0.clone()))
            }
            _ => Action::None,
        }
    }

    /// What Enter does with an entry of the friends page.
    pub fn person_action(&self, n: usize) -> Action {
        match self.social.people().get(n) {
            Some((Relation::Friend, f)) if self.social.unread(&f.id) > 0 => {
                Action::Chat((*f).clone())
            }
            Some((_, f)) => Action::Friend((*f).clone()),
            None => Action::None,
        }
    }

    // Navigation ---------------------------------------------------------------

    pub fn load_friends(&mut self) {
        if self.user.is_some() && !matches!(self.social.circle, Load::Ready(_) | Load::Loading) {
            self.social.circle = Load::Loading;
            self.send(Request::Friends);
        }
    }

    pub fn visit(&mut self, user: Friend, tab: Tab) {
        let same = |v: &Visit| v.user.name.eq_ignore_ascii_case(&user.name);
        if !self.social.open.as_ref().is_some_and(same) {
            let zone = match self.relation(&user) {
                Relation::Friend | Relation::Myself | Relation::Sent => Zone::Tabs,
                _ => Zone::Bar,
            };
            let view = View { zone, ..View::default() };
            let before = self.social.open.replace(Visit { user, tab: Tab::Profile, view });
            self.social.trail.extend(before);
        }
        if let Some(n) = self.visit_tabs().iter().position(|t| *t == tab) {
            self.set_visit_tab(n);
        }
        if tab == Tab::Chat {
            self.view_mut().zone = Zone::Body;
        }
    }

    pub fn leave_visit(&mut self) {
        self.social.open = self.social.trail.pop();
        self.load_visit();
        self.clamp();
    }

    pub fn all_friends(&mut self) {
        self.social.open = None;
        self.social.trail.clear();
    }

    pub fn set_visit_tab(&mut self, n: usize) {
        let Some(tab) = self.visit_tabs().get(n).copied() else { return };
        let Some(open) = &mut self.social.open else { return };
        open.tab = tab;
        open.view = View { zone: open.view.zone, ..View::default() };
        self.load_visit();
        self.see();
    }

    /// Ask for whatever the open page needs and does not have.
    fn load_visit(&mut self) {
        let Some(open) = &self.social.open else { return };
        let (user, tab) = (open.user.clone(), open.tab);
        let name = user.name.to_lowercase();
        let known = matches!(self.social.profiles.get(&name), Some(Load::Ready(_) | Load::Loading));
        if !known {
            self.social.profiles.insert(name, Load::Loading);
            self.send(Request::Profile(user.name.clone()));
        }
        if user.id.is_empty() {
            return;
        }
        if tab == Tab::Games
            && !matches!(self.social.games.get(&user.id), Some(Load::Ready(_) | Load::Loading))
        {
            self.social.games.insert(user.id.clone(), Load::Loading);
            self.send(Request::FriendGames(user));
        } else if tab == Tab::Chat {
            let chat = self.social.chats.entry(user.id.clone()).or_default();
            if !matches!(chat.messages, Load::Ready(_) | Load::Loading) {
                chat.messages = Load::Loading;
                self.ask_messages(&user.id);
            }
        }
    }

    pub fn refresh_visit(&mut self) {
        let Some(open) = &self.social.open else { return };
        let user = open.user.clone();
        self.social.profiles.remove(&user.name.to_lowercase());
        self.social.games.remove(&user.id);
        if self.chatting().is_some() {
            self.ask_messages(&user.id);
        }
        self.load_visit();
    }

    /// Do something to the lists and keep the same person selected.
    fn keep_selection<R>(&mut self, change: impl FnOnce(&mut Self) -> R) -> R {
        let item = self.pages[Page::Friends as usize].item;
        let selected = self.social.people().get(item).map(|p| p.1.id.clone());
        let result = change(self);
        let people = self.social.people();
        let last = people.len().saturating_sub(1);
        let now = selected.and_then(|id| people.iter().position(|p| p.1.id == id));
        self.pages[Page::Friends as usize].item = now.unwrap_or(item.min(last));
        result
    }

    // Chat ------------------------------------------------------------------------

    /// Ask for the newest messages.
    fn ask_messages(&self, friend: &str) {
        let room = self.social.chats.get(friend).and_then(|c| c.room.clone());
        self.send(Request::Messages { friend: friend.into(), room, before: None });
    }

    /// Mark the chat on the screen as read.
    pub fn see(&mut self) {
        if self.social.away {
            return;
        }
        let Some(friend) = self.chatting().map(str::to_owned) else { return };
        let Some(chat) = self.social.chats.get(&friend) else { return };
        if chat.unread == 0 {
            return;
        }
        let last = chat.messages.ready().and_then(|m| m.last()).map(|m| m.id.clone());
        let (Some(room), Some(message)) = (chat.room.clone(), last) else { return };
        self.keep_selection(|app| {
            if let Some(chat) = app.social.chats.get_mut(&friend) {
                chat.unread = 0;
            }
        });
        self.send(Request::Read { room, message });
    }

    /// Scroll the chat, up with positive numbers.
    pub fn chat_scroll(&mut self, lines: isize) {
        let max = self.scroll_max;
        let Some(friend) = self.chatting().map(str::to_owned) else { return };
        let Some(chat) = self.social.chats.get_mut(&friend) else { return };
        let at_top = chat.back >= max;
        chat.back = chat.back.saturating_add_signed(lines).min(max);
        let oldest = chat.messages.ready().and_then(|m| m.first()).map(|m| m.id.clone());
        if lines > 0
            && at_top
            && chat.more
            && !chat.asking
            && let (Some(room), Some(before)) = (chat.room.clone(), oldest)
        {
            chat.asking = true;
            self.send(Request::Messages { friend, room: Some(room), before: Some(before) });
        }
    }

    fn say(&mut self) {
        let Some(friend) = self.chatting().map(str::to_owned) else { return };
        let Some(chat) = self.social.chats.get_mut(&friend) else { return };
        let text = chat.input.text().trim().to_owned();
        if text.is_empty() {
            return;
        }
        chat.input.clear();
        chat.back = 0;
        chat.outbox.push(text);
        if chat.outbox.len() == 1 {
            self.send_next(friend);
        }
    }

    fn send_next(&self, friend: String) {
        let Some(chat) = self.social.chats.get(&friend) else { return };
        if let Some(text) = chat.outbox.first().cloned() {
            self.send(Request::Say { friend, room: chat.room.clone(), text });
        }
    }

    pub fn chat_key(&mut self, key: &KeyEvent) {
        let page = self.page_rows.max(1) as isize;
        match key.code {
            KeyCode::Enter => self.say(),
            KeyCode::Esc | KeyCode::Tab | KeyCode::BackTab => self.view_mut().zone = Zone::Tabs,
            KeyCode::Up => self.chat_scroll(1),
            KeyCode::Down => self.chat_scroll(-1),
            KeyCode::PageUp => self.chat_scroll(page),
            KeyCode::PageDown => self.chat_scroll(-page),
            KeyCode::F(1) => self.act(Action::Help),
            KeyCode::F(5) => self.act(Action::Refresh),
            _ => {
                if let Some(input) = self.chat_input() {
                    input.key(key);
                }
            }
        }
    }

    pub fn chat_input(&mut self) -> Option<&mut Input> {
        let friend = self.chatting()?.to_owned();
        self.social.chats.get_mut(&friend).map(|c| &mut c.input)
    }

    // Friend requests -----------------------------------------------------------------

    pub fn ask_name(&mut self) {
        self.act(Action::Ask {
            title: "Add friend".into(),
            hint: "Name on GOG, or the address of a profile. You see the profile before \
                   anything is sent."
                .into(),
            value: String::new(),
            apply: Apply::AddFriend,
        });
    }

    pub fn find_user(&mut self, value: &str) -> Result<(), &'static str> {
        let value = value.trim();
        let name = value.rsplit_once("/u/").map_or(value, |(_, rest)| rest);
        let name = name.split(['/', '?', '#']).next().unwrap_or_default();
        Api::profile_url(name).map_err(|_| "This is not a GOG user name")?;
        // Another try after a failure.
        if !matches!(self.social.profiles.get(&name.to_lowercase()), Some(Load::Ready(_))) {
            self.social.profiles.remove(&name.to_lowercase());
        }
        let known = self.social.people().into_iter().map(|p| p.1);
        let known = known.into_iter().find(|f| f.name.eq_ignore_ascii_case(name)).cloned();
        let user = known.unwrap_or_else(|| Friend { name: name.into(), ..Friend::default() });
        self.visit(user, Tab::Profile);
        Ok(())
    }

    pub fn ask_remove(&mut self, user: Friend) {
        let text = "You no longer see each other in the list of friends and cannot chat.";
        let title = format!("Remove {}?", user.name);
        let items = vec![
            ("Remove friend".into(), Action::Bond(user, Bond::Remove)),
            ("Cancel".into(), Action::Close),
        ];
        self.overlays.push(menu(title, text, items));
        if let Some(super::Overlay::Menu(m)) = self.overlays.last_mut() {
            m.sel = 1;
        }
    }

    // Events ----------------------------------------------------------------------------

    pub fn on_circle(&mut self, circle: Answer<Circle>) {
        // A list from a minute ago is better than an error.
        if circle.is_err() && matches!(self.social.circle, Load::Ready(_)) {
            return;
        }
        self.keep_selection(|app| app.social.circle = circle.into());
        // The chat is gone if the friend is.
        let tabs = self.visit_tabs();
        if let Some(open) = &mut self.social.open
            && !tabs.contains(&open.tab)
        {
            open.tab = Tab::Profile;
            open.view = View::default();
        }
    }

    pub fn on_presence(&mut self, online: HashMap<String, Presence>) {
        self.keep_selection(|app| app.social.online = Some(online));
    }

    pub fn on_rooms(&mut self, rooms: Vec<Room>) {
        self.keep_selection(|app| {
            for room in rooms {
                let chat = app.social.chats.entry(room.friend).or_default();
                chat.room = Some(room.id);
                chat.unread = room.unread;
            }
        });
        self.see();
    }

    pub fn on_profile(&mut self, name: &str, profile: Answer<Profile>) {
        // The user may have typed another spelling, and no id.
        if let (Ok(p), Some(open)) = (&profile, &mut self.social.open)
            && open.user.name.eq_ignore_ascii_case(name)
        {
            open.user = p.user.clone();
        }
        let found = profile.is_ok();
        self.social.profiles.insert(name.to_lowercase(), profile.into());
        if found {
            // The open tab may have waited for the id.
            self.load_visit();
        }
        self.clamp();
    }

    pub fn on_friend_games(&mut self, id: String, games: Answer<Option<FriendGames>>) {
        self.social.games.insert(id, games.into());
        self.sort_games(self.social.sort);
        self.clamp();
    }

    /// Sort all lists of games that are there, and start at the top.
    pub fn sort_games(&mut self, sort: GameSort) {
        let mine: HashSet<String> = self.library.games.iter().map(|g| g.id.clone()).collect();
        self.social.sort = sort;
        for games in self.social.games.values_mut() {
            if let Load::Ready(Some(g)) = games {
                sort.apply(&mut g.games, &mine);
            }
        }
        if let Some(open) = self.social.open.as_mut().filter(|v| v.tab == Tab::Games) {
            open.view.item = 0;
            open.view.scroll = 0;
        }
    }

    pub fn on_website(&mut self, signed_in: bool) {
        let before = std::mem::replace(&mut self.social.website, signed_in);
        if signed_in && !before {
            // Everything so far is what strangers see.
            self.social.profiles.clear();
            self.social.games.clear();
            self.load_visit();
        }
    }

    pub fn on_messages(
        &mut self,
        friend: &str,
        older: bool,
        answer: Answer<(String, Vec<Message>)>,
    ) {
        let chat = self.social.chats.entry(friend.into()).or_default();
        if older {
            chat.asking = false;
        }
        match answer {
            Ok((room, messages)) => {
                let first = !matches!(chat.messages, Load::Ready(_));
                chat.room = Some(room);
                let new = chat.add(messages);
                if first || older {
                    chat.more = new > 0;
                }
            }
            // What is there stays there.
            Err(e) if matches!(chat.messages, Load::Ready(_)) => {
                if older {
                    self.toast(Level::Error, format!("Chat: {e}"));
                }
            }
            Err(e) => chat.messages = Load::Failed(e),
        }
        self.see();
    }

    pub fn on_said(
        &mut self,
        friend: String,
        room: Option<String>,
        answer: Answer<Option<Message>>,
    ) {
        let Some(chat) = self.social.chats.get_mut(&friend) else { return };
        chat.room = room.or(chat.room.take());
        match answer {
            Ok(message) => {
                if !chat.outbox.is_empty() {
                    chat.outbox.remove(0);
                }
                chat.add(message.into_iter().collect());
                self.send_next(friend);
            }
            Err(e) => {
                // Back into the field, so that nothing typed is lost.
                let mut text = std::mem::take(&mut chat.outbox);
                text.extend(Some(chat.input.text().to_owned()).filter(|t| !t.is_empty()));
                chat.input = Input::new(&text.join(" "));
                self.toast(Level::Error, format!("Not sent: {e}"));
            }
        }
    }

    pub fn on_live(&mut self, live: bool) {
        // Messages may have been missed in the meantime.
        if live && !self.social.live {
            let open = self.chatting().map(str::to_owned);
            for (friend, chat) in &mut self.social.chats {
                if Some(friend) != open.as_ref() && matches!(chat.messages, Load::Ready(_)) {
                    chat.messages = Load::Idle;
                }
            }
            if let Some(friend) = open {
                self.ask_messages(&friend);
            }
        }
        self.social.live = live;
    }

    pub fn on_news(&mut self, news: News) {
        match news {
            News::Message { room, name, message } => self.on_message(room, &name, message),
            News::Request(user) => {
                self.toast(Level::Info, format!("{} wants to be your friend", user.name));
                self.send(Request::Friends);
            }
            News::Friend(user) => {
                self.toast(Level::Good, format!("You and {} are friends now", user.name));
                self.send(Request::Friends);
            }
            News::Friends => self.send(Request::Friends),
            News::Presence(id, presence) => self.keep_selection(|app| {
                let online = app.social.online.get_or_insert_default();
                match presence {
                    Some(p) => online.insert(id, p),
                    None => online.remove(&id),
                };
            }),
        }
    }

    fn on_message(&mut self, room: String, name: &str, message: Message) {
        let mine = self.user.as_ref().is_some_and(|u| u.id == message.sender);
        let known = self.social.chats.iter().find(|(_, c)| c.room.as_ref() == Some(&room));
        let friend = match known.map(|(id, _)| id.clone()) {
            Some(id) => id,
            None if mine => return,
            // Another room than the one with this friend must be a group.
            None if self.social.chats.get(&message.sender).is_some_and(|c| c.room.is_some()) => {
                return;
            }
            None => message.sender.clone(),
        };
        let seen = !self.social.away && self.chatting() == Some(&friend);
        if !mine && !seen {
            let text: String = message.text.chars().take(160).collect();
            self.toast(Level::Info, format!("{name}: {}", text.replace('\n', " ")));
        }
        self.keep_selection(|app| {
            let chat = app.social.chats.entry(friend).or_default();
            chat.room = Some(room);
            // Without the older messages it would look like the whole chat.
            if matches!(chat.messages, Load::Ready(_)) {
                chat.add(vec![message]);
            }
            chat.unread += u32::from(!mine);
        });
        self.see();
    }

    // Time ------------------------------------------------------------------------------

    /// When to ask for messages. Only needed without a live connection.
    pub fn poll_due(&self) -> Option<Instant> {
        let wanted = self.chatting().is_some() && !self.social.live && !self.social.away;
        self.social.poll.filter(|_| wanted)
    }

    pub fn poll(&mut self, now: Instant) {
        if self.poll_due().is_some_and(|due| due <= now)
            && let Some(friend) = self.chatting()
        {
            self.ask_messages(friend);
            self.social.poll = Some(now + POLL);
        }
    }

    /// Start the clock when a chat is opened.
    pub fn start_poll(&mut self) {
        if self.chatting().is_none() || self.social.live {
            self.social.poll = None;
        } else if self.social.poll.is_none() {
            self.social.poll = Some(Instant::now() + POLL);
        }
    }
}
