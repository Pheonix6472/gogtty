//! Friends, their profiles and the chat.

use chrono::{DateTime, Local};
use gog_core::models::{Activity, ActivityKind, Earned, Friend, FriendGames, Message, Profile};
use gog_core::util::{LINK_END, LINK_START, RichText, human_duration};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use unicode_width::UnicodeWidthStr;

use super::{DIM, HEAD, ago, at, cut, pad, wrap};
use crate::app::{Action, App, Hit, Load, Relation, Tab, Zone};
use crate::msg::ImageKey;

/// Seconds after which a message gets its own headline again.
const PAUSE: i64 = 300;

/// Instead of something the website may show to the user, but not to strangers.
const LIMITED: &str = "GOG hides this from strangers. It recognises you after you signed in on \
                       its website once: choose \"Sign in on gog.com\" above. The window closes \
                       by itself afterwards.";

fn local(time: i64) -> DateTime<Local> {
    DateTime::from_timestamp(time, 0).unwrap_or_default().with_timezone(&Local)
}

/// `1234567` as `1,234,567`.
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn many(n: u64, one: &str, more: &str) -> String {
    format!("{} {}", thousands(n), if n == 1 { one } else { more })
}

/// `2015-12-04` in words.
fn day(date: &str) -> String {
    let date = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d");
    date.map(|d| d.format("%-d %B %Y").to_string()).unwrap_or_default()
}

/// Address of a small version of a game's picture, as on the website.
fn small(image: &str) -> String {
    let base = image.strip_suffix(".png").or(image.strip_suffix(".jpg"));
    base.map_or_else(|| image.to_owned(), |b| format!("{b}_prof_game_200x120.jpg"))
}

/// Builds the text of a profile. Titles are links to follow.
#[derive(Default)]
struct Feed {
    rich: RichText,
    width: u16,
}

impl Feed {
    fn clean(text: &str) -> String {
        text.replace([LINK_START, LINK_END, HEAD, DIM], "")
    }

    fn head(&mut self, text: &str) {
        if !self.rich.text.is_empty() {
            self.rich.text.push('\n');
        }
        self.rich.text += &format!("{HEAD}{text}\n\n");
    }

    fn link(&mut self, title: &str, url: &str) -> String {
        let title = Self::clean(title);
        if url.is_empty() {
            return title;
        }
        self.rich.links.push(url.to_owned());
        format!("{LINK_START}{title}{LINK_END}")
    }

    fn line(&mut self, text: &str) {
        self.rich.text += &format!("{text}\n");
    }

    /// Indented text with at most `lines` lines.
    fn quote(&mut self, text: &str, lines: usize) {
        let text = Self::clean(text);
        let all = wrap(&text, self.width.saturating_sub(4));
        let mut all = all.into_iter().filter(|l| !l.trim().is_empty());
        for l in all.by_ref().take(lines) {
            self.rich.text += &format!("{DIM}  {l}\n");
        }
        if all.next().is_some() {
            self.rich.text += &format!("{DIM}  …\n");
        }
    }

    fn earned(&mut self, list: &[Earned], limit: usize) {
        for e in list.iter().take(limit) {
            let rarity =
                if e.rarity.is_empty() { String::new() } else { format!(" ({})", e.rarity) };
            self.quote(&format!("{}: {}{rarity}", e.name, e.description), 2);
        }
        if list.len() > limit {
            self.quote(&format!("and {} more", list.len() - limit), 1);
        }
    }

    fn activity(&mut self, a: &Activity) {
        // Every link has to appear in the text, or the next ones lead elsewhere.
        let game = match (&a.game, &a.kind) {
            (_, ActivityKind::Post(_) | ActivityKind::Topic { .. }) => String::new(),
            (Some((title, url)), _) => self.link(title, url),
            (None, _) => "a game".into(),
        };
        let when = pad(&ago(a.time), 15);
        match &a.kind {
            ActivityKind::Started => self.line(&format!("{when}Started playing {game}")),
            ActivityKind::Playtime(s) => {
                self.line(&format!("{when}Has played {game} for {}", human_duration(*s)));
            }
            ActivityKind::Earned(list) => {
                let count = match list.len() {
                    1 => "an achievement".into(),
                    n => format!("{n} achievements"),
                };
                self.line(&format!("{when}Earned {count} in {game}"));
                self.earned(list, 3);
            }
            ActivityKind::Progress(p) => {
                self.line(&format!("{when}Has {p:.0}% of the achievements in {game}"));
            }
            ActivityKind::Review { title, text, rating } => {
                let stars = rating.map_or(String::new(), |r| format!("   ★ {r:.1}"));
                self.line(&format!("{when}Reviewed {game}{stars}"));
                self.quote(title, 1);
                self.quote(text, 4);
            }
            ActivityKind::Topic { forum, title, url, text } => {
                let topic = self.link(title, url);
                let forum = Self::clean(forum);
                self.line(&format!("{when}Started a topic in the forum {forum}: {topic}"));
                self.quote(text, 3);
            }
            ActivityKind::Post(text) => {
                self.line(&format!("{when}Shared a thought"));
                self.quote(text, 8);
            }
        }
        self.rich.text.push('\n');
    }
}

fn feed(p: &Profile, width: u16, with_games: bool) -> RichText {
    let mut feed = Feed { width, ..Feed::default() };
    if with_games && !p.recent.is_empty() {
        feed.head("Recently played");
        for g in &p.recent {
            let title = feed.link(&g.title, &g.url);
            let last = pad(&ago(g.last_played), 15);
            feed.line(&format!("{last}{title}, {} in total", human_duration(g.seconds)));
        }
    }
    if !p.achievements.is_empty() {
        feed.head("Latest achievements");
        feed.earned(&p.achievements, 5);
    }
    if !p.activities.is_empty() {
        feed.head("Activity");
        for a in &p.activities {
            feed.activity(a);
        }
    }
    feed.rich
}

impl App {
    /// What somebody does right now, and whether they are online.
    fn doing(&self, user: &Friend) -> Option<(String, bool)> {
        let online = self.social.online.as_ref()?;
        let Some(p) = online.get(&user.id) else { return Some(("Offline".into(), false)) };
        let mut text = match &p.game {
            None => "Online".to_owned(),
            Some(id) => self.game(id).map_or("In a game".into(), |g| format!("Plays {}", g.title)),
        };
        if !p.text.is_empty() {
            text = format!("{text}, {}", p.text);
        }
        Some((text, true))
    }

    /// The picture of a user, or their initial.
    fn draw_avatar(&mut self, f: &mut Frame, area: Rect, size: (u16, u16), user: &Friend) {
        let key = user.avatar.clone().map(ImageKey::Url);
        if key.is_some_and(|key| self.draw_picture(f, area, size.0, size.1, &key)) {
            return;
        }
        let style = Style::new().bg(self.theme.card(&user.name)).fg(Color::White).bold();
        f.render_widget(Block::new().style(style), area);
        let initial = user.name.chars().next().map(|c| c.to_uppercase().to_string());
        let line = Line::styled(initial.unwrap_or_default(), style).centered();
        let y = area.y + size.1.saturating_sub(1) / 2;
        f.render_widget(line, at(area.x, y, size.0, 1, area));
    }

    pub(super) fn draw_friends(&mut self, f: &mut Frame, area: Rect) {
        match &self.social.circle {
            _ if self.user.is_none() => {
                let text = "Go to Settings to sign in to GOG.";
                return self.message(f, area, "You are not signed in", text);
            }
            Load::Idle | Load::Loading => return self.message(f, area, "Loading…", ""),
            Load::Failed(e) => return self.message(f, area, "Friends could not be loaded", e),
            Load::Ready(_) => {}
        }
        let people: Vec<(Relation, Friend)> =
            self.social.people().into_iter().map(|(r, f)| (r, f.clone())).collect();
        if people.is_empty() {
            let text = "Choose Add friend above and enter their name on GOG.";
            return self.message(f, area, "No friends yet", text);
        }
        // Everybody has two lines and a gap, some have a headline above.
        let headline = |n: usize| {
            let relation = people[n].0;
            let new = n == 0 || people[n - 1].0 != relation;
            // No need for one if there are only friends.
            let mixed = people.iter().any(|p| p.0 != Relation::Friend);
            (new && mixed).then_some(match relation {
                Relation::Received => "Friend requests",
                Relation::Sent => "Waiting for an answer",
                _ => "Friends",
            })
        };
        let height = |n: usize| if headline(n).is_some() { 5 } else { 3 };
        let room = usize::from(area.height);
        self.page_rows = (room / 3).max(1);
        let item = self.view().item.min(people.len() - 1);
        let mut first = self.view().scroll.min(item);
        while first < item && (first..=item).map(height).sum::<usize>() > room + 1 {
            first += 1;
        }
        self.view_mut().scroll = first;
        let focus = self.focused(Zone::Body);
        let mut y = area.y;
        for (n, (relation, user)) in people.iter().enumerate().skip(first) {
            if y >= area.bottom() {
                break;
            }
            if let Some(text) = headline(n) {
                let style = Style::new().fg(self.theme.accent).bold();
                f.render_widget(Span::styled(text, style), at(area.x, y, area.width, 1, area));
                y += 2;
            }
            let rect = at(area.x, y, area.width.min(90), 2, area);
            y += 3;
            if rect.is_empty() {
                break;
            }
            let t = &self.theme;
            let here = n == item;
            if here {
                f.render_widget(Block::new().style(Style::new().bg(t.raised)), rect);
                if focus {
                    let edge = Style::new().fg(t.accent);
                    for row in rect.rows() {
                        f.render_widget(Span::styled("▌", edge), Rect { width: 1, ..row });
                    }
                }
            }
            let (state, color) = match relation {
                Relation::Received => ("Wants to be your friend".to_owned(), t.warn),
                Relation::Sent => ("Has not answered yet".to_owned(), t.dim),
                _ => match self.doing(user) {
                    Some((text, true)) => (text, t.good),
                    Some((text, false)) => (text, t.dim),
                    None => (String::new(), t.dim),
                },
            };
            let unread = self.social.chats.get(&user.id).map_or(0, |c| c.unread);
            let badge = if unread > 0 { format!(" {unread} new ") } else { String::new() };
            let text = at(rect.x + 7, rect.y, rect.width.saturating_sub(8), 2, rect);
            let room = usize::from(text.width).saturating_sub(badge.width() + 1);
            let name = Style::new().fg(if here && focus { t.accent } else { t.text }).bold();
            let lines = vec![
                Line::from(vec![
                    Span::styled(pad(&user.name, room), name),
                    Span::styled(badge, Style::new().bg(t.accent).fg(t.on_accent).bold()),
                ]),
                Line::styled(cut(&state, text.width.into()), Style::new().fg(color)),
            ];
            f.render_widget(Paragraph::new(lines), text);
            self.draw_avatar(f, at(rect.x + 2, rect.y, 4, 2, rect), (4, 2), user);
            self.hit(rect, Hit::Item(n));
        }
    }

    // The page of a user -----------------------------------------------------------------

    pub(super) fn draw_visit(&mut self, f: &mut Frame, area: Rect) {
        let Some(open) = &self.social.open else { return };
        let (user, tab) = (open.user.clone(), open.tab);
        let profile = self.social.profile(&user).cloned().unwrap_or_default();
        let info = profile.ready();
        // The chat needs its room for messages.
        let rows = match area.height {
            _ if tab == Tab::Chat => 0,
            34.. => 6,
            24.. => 2,
            _ => 0,
        };
        let banner = rows == 6;
        let t = &self.theme;
        let mut title = vec![Span::styled("Friends  ", Style::new().fg(t.text).bold())];
        if !banner {
            title.extend(self.person_name(&user));
        }
        f.render_widget(Line::from(title), at(area.x, area.y + 1, area.width, 1, area));

        let mut y = area.y + 3;
        if banner {
            let back = at(area.x, y, area.width, rows + 2, area);
            f.render_widget(Block::new().style(self.banner(info.and_then(|p| p.color))), back);
            let width = self.images.square(rows);
            self.draw_avatar(f, at(area.x + 2, y + 1, width, rows, area), (width, rows), &user);
            let x = area.x + width + 5;
            let head = at(x, y + 1, area.width.saturating_sub(width + 7), rows, area);
            let mut lines = vec![Line::from(self.person_name(&user))];
            lines.extend(self.person_lines(info, head.width, rows - 1));
            f.render_widget(Paragraph::new(lines), head);
            y += rows + 3;
        } else if rows > 0 {
            let lines = self.person_lines(info, area.width, rows);
            f.render_widget(Paragraph::new(lines), at(area.x, y, area.width, rows, area));
            y += rows + 1;
        }
        self.draw_bar(f, at(area.x, y, area.width, 1, area));
        self.draw_tabs(f, at(area.x, y + 2, area.width, 1, area));
        y += 4;

        let body = at(area.x, y, area.width, area.bottom().saturating_sub(y), area);
        self.scroll_max = 0;
        match (tab, profile) {
            (Tab::Chat, _) => self.draw_chat(f, body, &user),
            (Tab::Games, _) => self.draw_their_games(f, body, &user),
            (_, Load::Idle | Load::Loading) => self.message(f, body, "Loading…", ""),
            (_, Load::Failed(e)) => self.message(f, body, "The profile could not be loaded", &e),
            (Tab::Circle, Load::Ready(p)) => self.draw_their_friends(f, body, &p),
            (_, Load::Ready(p)) => self.draw_profile(f, body, &p),
        }
    }

    /// Dark version of the main colour of the user's background picture.
    fn banner(&self, color: Option<[u8; 3]>) -> Style {
        let t = &self.theme;
        match color {
            Some(rgb) if !t.console => {
                let top = u16::from(rgb.into_iter().max().unwrap_or(0)).max(72);
                let [r, g, b] = rgb.map(|c| (u16::from(c) * 72 / top) as u8);
                Style::new().bg(Color::Rgb(r, g, b))
            }
            _ if t.console => Style::new(),
            _ => Style::new().bg(t.side),
        }
    }

    /// Name and state.
    fn person_name(&self, user: &Friend) -> Vec<Span<'static>> {
        let t = &self.theme;
        let mut line = vec![Span::styled(user.name.clone(), Style::new().fg(t.accent).bold())];
        let (text, color) = match (self.relation(user), self.doing(user)) {
            (Relation::Friend, Some((text, true))) => (format!("● {text}"), t.good),
            (Relation::Friend, Some((text, false))) => (format!("● {text}"), t.dim),
            (Relation::Received, _) => ("Wants to be your friend".into(), t.warn),
            (Relation::Sent, _) => ("Request sent, no answer yet".into(), t.dim),
            (Relation::Myself, _) => ("This is you".into(), t.dim),
            _ => return line,
        };
        line.push(Span::styled(format!("   {text}"), Style::new().fg(color)));
        line
    }

    /// Dates, numbers and the text about themselves.
    fn person_lines(&self, profile: Option<&Profile>, width: u16, rows: u16) -> Vec<Line<'static>> {
        let Some(p) = profile else { return Vec::new() };
        let t = &self.theme;
        let dim = Style::new().fg(t.dim);
        let mut lines = Vec::new();
        let mut dates = Vec::new();
        for (label, date) in [("On GOG since", &p.since), ("Friends since", &p.friends_since)] {
            let date = day(date);
            if !date.is_empty() {
                dates.push(format!("{label} {date}"));
            }
        }
        lines.push(Line::styled(cut(&dates.join("   "), width.into()), dim));
        let mut numbers = Vec::new();
        for (value, one, more) in [
            (p.stats.games, "game", "games"),
            (p.stats.achievements, "achievement", "achievements"),
            (p.stats.hours, "hour played", "hours played"),
        ] {
            let Some(n) = value else { continue };
            numbers.push(Span::styled(thousands(n), Style::new().fg(t.accent).bold()));
            numbers.push(Span::raw(format!(" {}   ", if n == 1 { one } else { more })));
        }
        lines.push(Line::from(numbers));
        let bio = wrap(&p.bio, width);
        let room = usize::from(rows).saturating_sub(lines.len());
        let long = bio.len() > room;
        lines.extend(bio.into_iter().take(room).map(|l| Line::styled(l, dim.italic())));
        if long
            && room > 0
            && let Some(last) = lines.last_mut()
        {
            last.push_span(" …");
        }
        lines
    }

    fn draw_profile(&mut self, f: &mut Frame, area: Rect, p: &Profile) {
        if p.hidden && self.limited() {
            return self.message(f, area, "More on gog.com", LIMITED);
        }
        if p.hidden {
            let text = "This user shows their profile only to some people, as set in the privacy \
                        settings of GOG.";
            return self.message(f, area, "This profile is private", text);
        }
        if p.recent.is_empty() && p.achievements.is_empty() && p.activities.is_empty() {
            return self.message(f, area, "Nothing here yet", "No games, achievements or posts.");
        }
        let mut area = area;
        // Wide pictures of the last games, if text still fits below.
        let width = 22;
        let height = (self.images.cover_height(width) * 9 / 20).max(3);
        let strip = self.settings.images && !p.recent.is_empty() && area.height >= height + 12;
        if strip {
            let style = Style::new().fg(self.theme.accent).bold();
            f.render_widget(
                Span::styled("Recently played", style),
                at(area.x, area.y, 20, 1, area),
            );
            let count = usize::from((area.width + 2) / (width + 2));
            for (n, g) in p.recent.iter().take(count).enumerate() {
                let x = area.x + n as u16 * (width + 2);
                let y = area.y + 2;
                let key = g.image.as_deref().map(|i| ImageKey::Url(small(i)));
                let key = key.unwrap_or_else(|| ImageKey::Cover(g.id.clone(), None));
                let picture = at(x, y, width, height, area);
                self.draw_cover(f, picture, width, height, &key, &g.title);
                let t = &self.theme;
                let text = vec![
                    Line::styled(cut(&g.title, width.into()), Style::new().fg(t.text)),
                    Line::styled(
                        cut(
                            &format!("{}, {}", human_duration(g.seconds), ago(g.last_played)),
                            width.into(),
                        ),
                        Style::new().fg(t.dim),
                    ),
                ];
                f.render_widget(Paragraph::new(text), at(x, y + height, width, 2, area));
                let action = self.their_game(g);
                self.hit(at(x, y, width, height + 2, area), Hit::Act(Box::new(action)));
            }
            let used = height + 5;
            area = at(area.x, area.y + used, area.width, area.height - used, area);
        }
        let width = area.width.saturating_sub(2).min(100);
        let rich = feed(p, width, !strip);
        let lines = self.draw_links(f, area, width, &rich);
        self.draw_scroll(f, area, lines);
    }

    /// Button at the right end of a line, the key is `s`.
    fn sort_button(&mut self, f: &mut Frame, line: Rect) {
        let t = &self.theme;
        let text = format!("  Sort: {} ▾  ", self.social.sort.label());
        let width = (text.width() as u16).min(line.width);
        let rect = at(line.right() - width, line.y, width, 1, line);
        f.render_widget(Span::styled(text, Style::new().bg(t.raised).fg(t.text)), rect);
        self.hit(rect, Hit::Act(Box::new(Action::PickGameSort)));
    }

    /// First visible line of a list with one line for every entry.
    fn list_start(&mut self, rows: usize) -> usize {
        self.page_rows = rows.max(1);
        let item = self.view().item;
        let scroll = &mut self.view_mut().scroll;
        *scroll = (*scroll).clamp((item + 1).saturating_sub(rows.max(1)), item);
        *scroll
    }

    fn draw_their_games(&mut self, f: &mut Frame, area: Rect, user: &Friend) {
        let FriendGames { games, total } = match self.social.games.get(&user.id) {
            None | Some(Load::Idle | Load::Loading) => {
                return self.message(f, area, "Loading…", "");
            }
            Some(Load::Failed(e)) => {
                return self.message(f, area, "The games could not be loaded", e);
            }
            Some(Load::Ready(None)) if self.limited() => {
                return self.message(f, area, "More on gog.com", LIMITED);
            }
            Some(Load::Ready(None)) => {
                let text = "This user hides their games in the privacy settings of GOG.";
                return self.message(f, area, "No games to see here", text);
            }
            Some(Load::Ready(Some(g))) if g.games.is_empty() => {
                return self.message(f, area, "No games to show", "");
            }
            Some(Load::Ready(Some(g))) => g.clone(),
        };
        self.sort_button(f, at(area.x, area.y, area.width, 1, area));
        let common = games.iter().filter(|g| self.game(&g.id).is_some()).count();
        let shown = games.len();
        let t = &self.theme;
        let mut facts = many(total, "game", "games");
        if total > shown as u64 {
            facts += &format!(", the last {shown} played are shown");
        }
        let dim = Style::new().fg(t.dim);
        let head = Line::from(vec![
            Span::styled(facts, dim),
            Span::styled("   ● ", Style::new().fg(t.good)),
            Span::styled(format!("{common} in your library"), dim),
        ]);
        f.render_widget(head, at(area.x, area.y, area.width, 1, area));
        let area = at(area.x, area.y + 2, area.width, area.height.saturating_sub(2), area);
        let rows = usize::from(area.height);
        let first = self.list_start(rows);
        let item = self.view().item;
        let focus = self.focused(Zone::Body);
        // Columns that do not fit are left out.
        let wide = area.width >= 84;
        let title_width = usize::from(area.width).saturating_sub(if wide { 54 } else { 22 });
        for (n, g) in games.iter().enumerate().skip(first).take(rows) {
            let t = &self.theme;
            let rect = at(area.x, area.y + (n - first) as u16, area.width, 1, area);
            let mine = self.game(&g.id).is_some();
            let title = pad(&g.title, title_width.saturating_sub(2)) + "  ";
            let played = match g.seconds {
                0 => "not played".into(),
                s => human_duration(s),
            };
            let dim = Style::new().fg(t.dim);
            let mut line = vec![
                Span::styled(if mine { " ● " } else { "   " }, Style::new().fg(t.good)),
                Span::raw(title),
                Span::styled(format!("{played:>12}"), dim),
            ];
            if wide {
                let last = if g.last_played == 0 { String::new() } else { ago(g.last_played) };
                let done = g.achievements.map_or(String::new(), |p| format!("{p:.0}% achieved"));
                line.push(Span::styled(format!("{last:>17}{done:>18}"), dim));
            }
            let mut line = Line::from(line);
            if n == item && focus {
                line = line.style(Style::new().bg(t.raised).bold());
            }
            f.render_widget(line, rect);
            self.hit(rect, Hit::Item(n));
        }
    }

    fn draw_their_friends(&mut self, f: &mut Frame, area: Rect, p: &Profile) {
        if p.friends.is_empty() && self.limited() {
            return self.message(f, area, "More on gog.com", LIMITED);
        }
        if p.friends.is_empty() {
            let text = "There are none, or this user hides them.";
            return self.message(f, area, "No friends to show", text);
        }
        let rows = usize::from(area.height);
        let first = self.list_start(rows);
        let item = self.view().item;
        let focus = self.focused(Zone::Body);
        let wide = area.width >= 84;
        for (n, (user, stats)) in p.friends.iter().enumerate().skip(first).take(rows) {
            let t = &self.theme;
            let rect = at(area.x, area.y + (n - first) as u16, area.width, 1, area);
            let mark = match self.relation(user) {
                Relation::Friend => ("friend of yours", t.good),
                Relation::Myself => ("you", t.accent),
                _ => ("", t.dim),
            };
            let number =
                |n: Option<u64>, one, more| n.map_or(String::new(), |n| many(n, one, more));
            let mut line = vec![
                Span::raw(format!(" {}", pad(&user.name, 26))),
                Span::styled(pad(mark.0, 17), Style::new().fg(mark.1)),
            ];
            if wide {
                line.push(Span::styled(
                    format!(
                        "{:>12}{:>20}",
                        number(stats.games, "game", "games"),
                        number(stats.achievements, "achievement", "achievements")
                    ),
                    Style::new().fg(t.dim),
                ));
            }
            let mut line = Line::from(line);
            if n == item && focus {
                line = line.style(Style::new().bg(t.raised).bold());
            }
            f.render_widget(line, rect);
            self.hit(rect, Hit::Item(n));
        }
    }

    // Chat ----------------------------------------------------------------------------------

    fn draw_chat(&mut self, f: &mut Frame, area: Rect, user: &Friend) {
        let writing = self.writing() && self.overlays.is_empty();
        let me = self.user.as_ref().map(|u| u.id.clone()).unwrap_or_default();
        let Some(chat) = self.social.chats.get(&user.id) else { return };
        let (text, cursor) = chat.input.view(usize::from(area.width.saturating_sub(5)));
        let empty = chat.input.text().is_empty();
        let field = at(area.x, area.bottom().saturating_sub(1), area.width, 1, area);
        let t = &self.theme;
        let style = if writing { t.accent } else { t.dim };
        let shown = if empty { format!("Message to {}", user.name) } else { text };
        let line = Line::from(vec![
            Span::styled(" > ", Style::new().fg(style).bold()),
            Span::styled(
                pad(&shown, usize::from(area.width.saturating_sub(3))),
                Style::new().fg(if empty { t.dim } else { t.text }),
            ),
        ]);
        f.render_widget(line.style(Style::new().bg(t.raised)), field);
        if writing {
            f.set_cursor_position((field.x + 3 + cursor as u16, field.y));
        }

        let list = at(area.x, area.y, area.width, area.height.saturating_sub(2), area);
        let messages = match &chat.messages {
            Load::Ready(m) => m.as_slice(),
            // Something is on its way, that is more interesting.
            _ if !chat.outbox.is_empty() => &[],
            Load::Failed(e) => {
                let text = format!("{e}. Press F5 to try again.");
                self.message(f, list, "The chat could not be loaded", &text);
                return self.hit(field, Hit::Item(0));
            }
            _ => {
                self.message(f, list, "Loading…", "");
                return self.hit(field, Hit::Item(0));
            }
        };
        if messages.is_empty() && chat.outbox.is_empty() {
            let text = format!("Write something to {} and press Enter.", user.name);
            self.message(f, list, "No messages yet", &text);
            self.scroll_max = 0;
            return self.hit(field, Hit::Item(0));
        }
        let mut lines = self.message_lines(messages, &me, &user.name, list.width);
        for text in &chat.outbox {
            lines.push(Line::default());
            lines.extend(self.bubble(text, true, list.width));
            let note = Line::styled("sending… ", Style::new().fg(t.dim).italic());
            lines.push(note.right_aligned());
        }
        let height = usize::from(list.height);
        let max = lines.len().saturating_sub(height);
        let back = chat.back.min(max);
        let note = match (chat.asking, back) {
            (true, _) => "Loading older messages…".to_owned(),
            (false, 1..) => format!("▼ {}", many(back as u64, "more line", "more lines")),
            _ => String::new(),
        };
        // New messages appear right above the input field.
        let top = list.y + height.saturating_sub(lines.len()) as u16;
        let visible: Vec<Line> = lines.into_iter().skip(max - back).take(height).collect();
        f.render_widget(Paragraph::new(visible), at(list.x, top, list.width, list.height, list));
        let note = Line::styled(note, Style::new().fg(t.accent)).right_aligned();
        f.render_widget(note, at(list.x, list.bottom(), list.width, 1, area));
        self.scroll_max = max;
        self.page_rows = height.saturating_sub(1).max(1);
        if let Some(chat) = self.social.chats.get_mut(&user.id) {
            chat.back = back;
        }
        self.hit(area, Hit::Item(0));
    }

    fn message_lines(
        &self,
        messages: &[Message],
        me: &str,
        friend: &str,
        width: u16,
    ) -> Vec<Line<'static>> {
        let t = &self.theme;
        let dim = Style::new().fg(t.dim);
        let mut lines: Vec<Line> = Vec::new();
        let mut before: Option<&Message> = None;
        for m in messages {
            let time = local(m.time);
            let new_day = before.is_none_or(|b| local(b.time).date_naive() != time.date_naive());
            let same = before.is_some_and(|b| b.sender == m.sender && m.time - b.time < PAUSE);
            if new_day || !same {
                if before.is_some() {
                    lines.push(Line::default());
                }
                if new_day {
                    let day = time.format("%A, %-d %B %Y").to_string();
                    lines.push(Line::styled(day, dim).centered());
                    lines.push(Line::default());
                }
                let time = Span::styled(time.format("%H:%M").to_string(), dim);
                let name = |name: &str, color| {
                    Span::styled(name.to_owned(), Style::new().fg(color).bold())
                };
                lines.push(if m.sender == me {
                    Line::from(vec![time, "  ".into(), name("You", t.accent), " ".into()])
                        .right_aligned()
                } else {
                    Line::from(vec![" ".into(), name(friend, t.good), "  ".into(), time])
                });
            }
            lines.extend(self.bubble(&m.text, m.sender == me, width));
            before = Some(m);
        }
        lines
    }

    /// Text on a coloured background, the user's own on the right.
    fn bubble(&self, text: &str, mine: bool, width: u16) -> Vec<Line<'static>> {
        let t = &self.theme;
        let color = if mine { t.raised } else { t.side };
        let text = wrap(text, (width * 3 / 4).max(24).min(width).saturating_sub(2));
        let block = text.iter().map(|l| l.width()).max().unwrap_or(0);
        let left = if mine { usize::from(width).saturating_sub(block + 2) } else { 0 };
        let line = |l: String| {
            let style = Style::new().fg(t.text).bg(color);
            Line::from(vec![
                Span::raw(" ".repeat(left)),
                Span::styled(format!(" {} ", pad(&l, block)), style),
            ])
        };
        text.into_iter().map(line).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_dates_and_pictures() {
        assert_eq!(thousands(7), "7");
        assert_eq!(thousands(1234), "1,234");
        assert_eq!(thousands(123_456), "123,456");
        assert_eq!(many(1, "game", "games"), "1 game");
        assert_eq!(day("2015-12-04"), "4 December 2015");
        assert_eq!(day(""), "");
        assert_eq!(small("https://a/b.png"), "https://a/b_prof_game_200x120.jpg");
        assert_eq!(small("other"), "other");
    }

    #[test]
    fn marks_in_foreign_text_are_harmless() {
        let bad = format!("a{LINK_END}b{LINK_START}{HEAD}");
        let p = Profile {
            activities: vec![Activity {
                time: 0,
                game: Some((bad.clone(), "https://www.gog.com/x".into())),
                kind: ActivityKind::Post(bad),
            }],
            ..Profile::default()
        };
        let mut started = p.clone();
        started.activities[0].kind = ActivityKind::Started;
        let rich = feed(&started, 60, true);
        assert_eq!((rich.links.len(), rich.text.matches(LINK_START).count()), (1, 1));
        let rich = feed(&p, 60, true);
        assert!(rich.links.is_empty() && !rich.text.contains([LINK_START, LINK_END]));
        assert!(rich.text.contains("  ab\n"));
    }
}
