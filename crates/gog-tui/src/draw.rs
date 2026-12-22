//! Draws the state in `app.rs` and records where things can be clicked.

use gog_core::models::{Game, StoreItem};
use gog_core::util::{LINK_END, LINK_START, RichText, human_duration, human_size, now};
use qrcode::{EcLevel, QrCode};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui_image::Image;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::{Action, App, Hit, Load, Overlay, Page, RemoteLogin, Row, Tab, Zone};
use crate::art::Picture;
use crate::msg::{DownloadState, ImageKey, Level};
use crate::pixels::MARK;

const CARD: u16 = 18;
const GAP: u16 = 2;

/// Shorten to `width` cells.
fn cut(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    let mut used = 1;
    let mut out: String = text
        .chars()
        .take_while(|c| {
            used += c.width().unwrap_or(0);
            used <= width
        })
        .collect();
    if width > 0 {
        out.push('…');
    }
    out
}

fn pad(text: &str, width: usize) -> String {
    let text = cut(text, width);
    let fill = width.saturating_sub(text.width());
    text + &" ".repeat(fill)
}

fn wrap(text: &str, width: u16) -> Vec<String> {
    text.lines()
        .flat_map(|l| {
            if l.is_empty() {
                vec![String::new()]
            } else {
                textwrap::wrap(l, usize::from(width.max(4)))
                    .into_iter()
                    .map(std::borrow::Cow::into_owned)
                    .collect()
            }
        })
        .collect()
}

fn ago(time: i64) -> String {
    match (now() - time).max(0) / 86400 {
        _ if time == 0 => "never".into(),
        0 => "today".into(),
        1 => "yesterday".into(),
        d @ 2..=30 => format!("{d} days ago"),
        d @ 31..=364 => format!("{} months ago", d / 30),
        d => format!("{} years ago", d / 365),
    }
}

/// Instructions for signing in on another device, and the address for the code.
fn remote_hint(remote: &RemoteLogin) -> (String, String) {
    let gog = gog_core::auth::LOGIN_URL;
    match &remote.phone {
        Some(url) if !remote.by_hand => (
            format!(
                "1. Scan the code with a phone in the same network, or open\n   {url}\n\
                 2. Follow the steps on that page. gogtty then signs in by itself.\n\
                 F2 shows how to do it without this page."
            ),
            url.clone(),
        ),
        _ if remote.by_hand => (
            format!(
                "1. Open this address and sign in to GOG there:\n\n{gog}\n\n\
                 2. You end up on an empty page. Copy its address and paste it here."
            ),
            gog.into(),
        ),
        _ => (
            "1. Scan the code and sign in to GOG there.\n\
             2. You end up on an empty page. Copy its address and paste it here.\n\
             F2 shows the address instead."
                .into(),
            gog.into(),
        ),
    }
}

/// A QR code from half blocks, or nothing if it does not fit.
fn qr_code(text: &str, room: (u16, u16)) -> Vec<String> {
    let Ok(code) = QrCode::with_error_correction_level(text, EcLevel::L) else {
        return Vec::new();
    };
    let size = code.width();
    let colors = code.into_colors();
    // Four modules of margin are recommended, two are enough for most scanners.
    let fits = |m: &usize| {
        let full = size + 2 * m;
        full <= room.0.into() && full.div_ceil(2) <= room.1.into()
    };
    let Some(margin) = [4, 3, 2].into_iter().find(fits) else { return Vec::new() };
    let full = size + 2 * margin;
    let dark = |x: usize, y: usize| {
        let inside = |v: usize| (margin..margin + size).contains(&v);
        inside(x) && inside(y) && colors[(y - margin) * size + x - margin] == qrcode::Color::Dark
    };
    (0..full)
        .step_by(2)
        .map(|y| {
            (0..full)
                .map(|x| match (dark(x, y), dark(x, y + 1)) {
                    (true, true) => '█',
                    (true, false) => '▀',
                    (false, true) => '▄',
                    (false, false) => ' ',
                })
                .collect()
        })
        .collect()
}

/// `width` cells filled up to `part` of `total`.
fn bar(width: usize, part: u64, total: u64) -> (String, String) {
    let share = if total == 0 { 0.0 } else { part as f64 / total as f64 };
    let full = ((share * width as f64) as usize).min(width);
    ("█".repeat(full), "░".repeat(width - full))
}

fn at(x: u16, y: u16, width: u16, height: u16, within: Rect) -> Rect {
    Rect::new(x, y, width, height).intersection(within)
}

impl App {
    pub fn draw(&mut self, f: &mut Frame) {
        self.hits.clear();
        self.links.clear();
        self.pictures.clear();
        let area = f.area();
        let base = Style::new().bg(self.theme.bg).fg(self.theme.text);
        f.render_widget(Block::new().style(base), area);
        if area.width < 60 || area.height < 18 {
            let text = format!(
                "gogtty needs 60 x 18 characters.\nThis window has {} x {}.",
                area.width, area.height
            );
            f.render_widget(Paragraph::new(text).centered(), area);
            return;
        }
        if let Some(Overlay::Setup { step, sel }) = self.overlays.first() {
            let (step, sel) = (*step, *sel);
            self.draw_setup(f, area, step, sel);
        } else {
            let side = if area.width >= 90 { 24 } else { 13 };
            let [left, right] =
                Layout::horizontal([Constraint::Length(side), Constraint::Min(0)]).areas(area);
            self.draw_side(f, left);
            let [main, hints] = Layout::vertical([Constraint::Min(0), Constraint::Length(1)])
                .spacing(1)
                .areas(right);
            self.draw_hints(f, hints);
            let main = Rect { x: main.x + 2, width: main.width.saturating_sub(3), ..main };
            if self.detail.is_some() {
                self.draw_detail(f, main);
            } else {
                self.draw_page(f, main);
            }
        }
        self.draw_overlays(f, area);
        self.draw_toasts(f, area);
        self.theme.simplify(f.buffer_mut());
    }

    fn hit(&mut self, area: Rect, hit: Hit) {
        self.hits.push((area, hit));
    }

    /// Prices use currency signs the console font lacks.
    fn price(&self, text: &str) -> String {
        if self.theme.console {
            text.replace('€', "EUR ").replace('£', "GBP ").replace("zł", "PLN")
        } else {
            text.to_owned()
        }
    }

    fn focused(&self, zone: Zone) -> bool {
        self.view().zone == zone && self.overlays.is_empty()
    }

    // Frame around the pages ------------------------------------------------------

    fn draw_side(&mut self, f: &mut Frame, area: Rect) {
        let t = &self.theme;
        f.render_widget(Block::new().style(Style::new().bg(t.side)), area);
        let wide = area.width >= 20;
        let indent = if wide { "  " } else { " " };
        let logo = Line::from(vec![
            Span::raw(indent),
            Span::styled("▟▙ ", Style::new().fg(t.accent)),
            Span::styled("gogtty", Style::new().fg(t.text).bold()),
        ]);
        let logo = if t.console {
            Line::from(vec![
                Span::raw(indent),
                Span::styled("gogtty", Style::new().fg(t.accent).bold()),
            ])
        } else {
            logo
        };
        f.render_widget(logo, at(area.x, area.y + 1, area.width, 1, area));

        let focus = self.focused(Zone::Side);
        for (n, page) in Page::ALL.into_iter().enumerate() {
            let t = &self.theme;
            let current = page == self.page;
            let rect = at(area.x, area.y + 3 + n as u16 * 2, area.width, 1, area);
            let style = match (current, focus) {
                (true, true) => Style::new().bg(t.accent).fg(t.on_accent).bold(),
                (true, false) => Style::new().bg(t.raised).fg(t.text).bold(),
                _ => Style::new().fg(t.dim),
            };
            let count = match page {
                Page::Downloads => self.active_downloads(),
                Page::Library => {
                    self.library.installed.iter().filter(|i| i.update_available.is_some()).count()
                }
                _ => 0,
            };
            let badge = if count > 0 { format!("{count} ") } else { String::new() };
            let room = usize::from(area.width) - badge.len();
            let mark = if current { "▌" } else { " " };
            let text = pad(&format!("{mark}{}{}", &indent[1..], page.label()), room) + &badge;
            f.render_widget(Span::styled(text, style), rect);
            self.hit(rect, Hit::Side(n));
        }

        let t = &self.theme;
        let width = area.width.saturating_sub(indent.len() as u16 * 2);
        let mut lines = Vec::new();
        if let Some(a) = &self.activity {
            for l in wrap(a, width).into_iter().take(4) {
                lines.push(Line::styled(l, Style::new().fg(t.good)));
            }
            lines.push(Line::default());
        }
        let account = match &self.user {
            Some(u) => (u.name.clone(), Style::new().fg(t.text)),
            None => ("Sign in".to_owned(), Style::new().fg(t.accent)),
        };
        lines.push(Line::styled(cut(&account.0, width.into()), account.1));
        if wide {
            lines.push(Line::styled(
                cut(&self.session.label(), width.into()),
                Style::new().fg(t.dim),
            ));
        }
        let height = lines.len() as u16;
        let y = (area.bottom()).saturating_sub(height + 1).max(area.y + 15);
        let rect = at(area.x + indent.len() as u16, y, width, height, area);
        f.render_widget(Paragraph::new(lines), rect);
        let action = if self.user.is_some() { Action::Go(Page::Settings) } else { Action::Login };
        self.hit(rect, Hit::Act(Box::new(action)));
    }

    fn draw_hints(&mut self, f: &mut Frame, area: Rect) {
        let zone = self.view().zone;
        let hints: &[(&str, &str, Action)] = if self.typing {
            &[("Enter", "show results", Action::None), ("Esc", "clear", Action::None)]
        } else if self.detail.is_some() {
            &[
                ("Enter", "select", Action::None),
                ("Esc", "back", Action::None),
                ("m", "manage", Action::None),
                ("?", "keys", Action::Help),
            ]
        } else if zone == Zone::Side {
            &[
                ("▲▼", "page", Action::None),
                ("►", "open", Action::None),
                ("?", "keys", Action::Help),
                ("q", "quit", Action::AskQuit),
            ]
        } else {
            &[
                ("Enter", "open", Action::None),
                ("Esc", "menu", Action::None),
                ("/", "search", Action::Search),
                ("?", "keys", Action::Help),
                ("q", "quit", Action::AskQuit),
            ]
        };
        let mut x = area.x + 2;
        for (key, text, action) in hints {
            let t = &self.theme;
            let line = Line::from(vec![
                Span::styled(*key, Style::new().fg(t.accent)),
                Span::raw(" "),
                Span::styled(*text, Style::new().fg(t.dim)),
            ]);
            let rect = at(x, area.y, line.width() as u16, 1, area);
            x += rect.width + 3;
            f.render_widget(line, rect);
            self.hit(rect, Hit::Act(Box::new(action.clone())));
        }
    }

    // Pages --------------------------------------------------------------------------

    fn draw_page(&mut self, f: &mut Frame, area: Rect) {
        let count = match self.page {
            Page::Library => Some(self.shown_games().len()),
            Page::Store if self.store.total > 0 => Some(self.store.total as usize),
            Page::Wishlist => self.wishlist.ready().map(Vec::len),
            Page::Friends if self.friend.is_some() => None,
            Page::Friends => self.friends.ready().map(Vec::len),
            _ => None,
        };
        let t = &self.theme;
        let mut title = vec![Span::styled(self.page.label(), Style::new().fg(t.text).bold())];
        if let Some((friend, _)) = &self.friend {
            title.push(Span::styled(format!("  {}", friend.name), Style::new().fg(t.accent)));
        }
        if let Some(n) = count {
            title.push(Span::styled(format!("  {n}"), Style::new().fg(t.dim)));
        }
        f.render_widget(Line::from(title), at(area.x, area.y + 1, area.width, 1, area));
        let mut y = area.y + 3;
        if !self.bar().is_empty() {
            self.draw_bar(f, at(area.x, y, area.width, 1, area));
            y += 2;
        }
        let body = at(area.x, y, area.width, area.bottom().saturating_sub(y), area);
        match self.page {
            Page::Library => self.draw_library(f, body),
            Page::Store => self.draw_store(f, body),
            Page::Wishlist => self.draw_wishlist(f, body),
            Page::Downloads => self.draw_downloads(f, body),
            Page::Friends if self.friend.is_some() => self.draw_friend(f, body),
            Page::Friends => self.draw_friends(f, body),
            Page::Settings => {
                let rows = self.setting_rows();
                self.draw_rows(f, body, &rows);
            }
        }
    }

    fn draw_bar(&mut self, f: &mut Frame, area: Rect) {
        let focus = self.focused(Zone::Bar);
        let current = self.view().bar;
        let mut x = area.x;
        let buttons = self.bar();
        let others: u16 = buttons
            .iter()
            .filter(|b| !matches!(b.action, Action::Search))
            .map(|b| self.price(&b.label).width() as u16 + 5)
            .sum();
        for (n, button) in buttons.into_iter().enumerate() {
            let t = &self.theme;
            let here = focus && n == current;
            let style = if here {
                Style::new().bg(t.accent).fg(t.on_accent).bold()
            } else if button.primary {
                Style::new().bg(t.raised).fg(t.accent).bold()
            } else {
                Style::new().bg(t.raised).fg(t.text)
            };
            let width = if matches!(button.action, Action::Search) {
                area.width.saturating_sub(others).clamp(10, 30)
            } else {
                self.price(&button.label).width() as u16 + 4
            };
            let rect = at(x, area.y, width, 1, area);
            if matches!(button.action, Action::Search) {
                let input =
                    if self.page == Page::Store { &self.store.search } else { &self.search };
                let room = usize::from(rect.width.saturating_sub(4));
                let (text, cursor) = input.view(room);
                let empty = text.is_empty() && !self.typing;
                let shown = if empty { "Search" } else { &text };
                let style = if self.typing {
                    Style::new().bg(t.raised).fg(t.text)
                } else if empty && !here {
                    style.fg(t.dim)
                } else {
                    style
                };
                f.render_widget(Span::styled(format!(" / {} ", pad(shown, room)), style), rect);
                if self.typing && self.overlays.is_empty() {
                    f.set_cursor_position((rect.x + 3 + cursor as u16, rect.y));
                }
            } else {
                let label = format!("  {}  ", self.price(&button.label));
                f.render_widget(Span::styled(label, style), rect);
            }
            self.hit(rect, Hit::Bar(n));
            x = rect.right() + 1;
        }
    }

    fn message(&self, f: &mut Frame, area: Rect, title: &str, text: &str) {
        let t = &self.theme;
        let width = area.width.min(64);
        let mut lines = vec![Line::styled(title.to_owned(), Style::new().fg(t.text).bold())];
        lines.push(Line::default());
        lines
            .extend(wrap(text, width).into_iter().map(|l| Line::styled(l, Style::new().fg(t.dim))));
        let height = lines.len() as u16;
        let y = area.y + area.height.saturating_sub(height) / 3;
        f.render_widget(Paragraph::new(lines), at(area.x, y, width, height, area));
    }

    fn draw_library(&mut self, f: &mut Frame, area: Rect) {
        let games = self.shown_games();
        if games.is_empty() {
            let (title, text) = if !self.search.text().is_empty() {
                ("No match", "No game in your library has this in its name or genre.")
            } else if self.user.is_none() && self.library.games.is_empty() {
                (
                    "You are not signed in",
                    "Go to Settings to sign in to GOG. The store works without an account.",
                )
            } else if self.library.games.is_empty() {
                ("Nothing here yet", "Games you buy on GOG appear here. Press r to reload.")
            } else {
                ("No games", "Choose another filter above.")
            };
            return self.message(f, area, title, text);
        }
        if self.settings.list_view {
            return self.draw_game_list(f, area, &games);
        }
        let cards: Vec<Card> = games
            .iter()
            .map(|g| {
                let (text, color) = self.game_state(g);
                Card {
                    title: g.title.clone(),
                    key: ImageKey::Cover(g.id.clone(), g.cover.clone()),
                    line: Line::styled(text, Style::new().fg(color)),
                }
            })
            .collect();
        self.draw_cards(f, area, cards);
    }

    /// Short text about what can be done with a game.
    fn game_state(&self, g: &Game) -> (String, Color) {
        let t = &self.theme;
        if let Some(d) = self.download(&g.id) {
            let share = (d.done * 100).checked_div(d.total).unwrap_or(0);
            match d.state {
                DownloadState::Running => return (format!("↓ {share}%"), t.accent),
                DownloadState::Queued => return ("↓ waiting".into(), t.accent),
                DownloadState::Paused => return ("Paused".into(), t.warn),
                DownloadState::Failed(_) => return ("Download failed".into(), t.bad),
                DownloadState::Done(_) => {}
            }
        }
        match self.installed(&g.id) {
            Some(i) if i.update_available.is_some() => ("↑ Update".into(), t.warn),
            Some(_) => ("● Installed".into(), t.good),
            None if g.linux => ("Linux".into(), t.dim),
            None => ("Windows".into(), t.dim),
        }
    }

    fn draw_game_list(&mut self, f: &mut Frame, area: Rect, games: &[Game]) {
        let wide = area.width >= 96;
        let cover = ImageKey::Cover(String::new(), None);
        let preview = wide && self.settings.images;
        let list = if preview { Rect { width: area.width - 28, ..area } } else { area };
        let rows = usize::from(list.height);
        self.page_rows = rows;
        let item = self.view().item;
        let scroll = &mut self.view_mut().scroll;
        *scroll = (*scroll).clamp(item.saturating_sub(rows.saturating_sub(1)), item);
        let first = *scroll;
        let focus = self.focused(Zone::Body);

        let state = 16;
        let rest = usize::from(list.width).saturating_sub(state + 2);
        let (played, genre) = if rest > 70 {
            (24, 16)
        } else if rest > 46 {
            (0, 14)
        } else {
            (0, 0)
        };
        let title = rest.saturating_sub(played + genre);
        for (n, g) in games.iter().enumerate().skip(first).take(rows) {
            let t = &self.theme;
            let (text, color) = self.game_state(g);
            let rect = at(list.x, list.y + (n - first) as u16, list.width, 1, list);
            let here = focus && n == item;
            let time = self.library.playtimes.get(&g.id).copied().unwrap_or_default();
            let time = if time.last_played == 0 {
                String::new()
            } else {
                format!("{}, {}", human_duration(time.seconds), ago(time.last_played))
            };
            let style = if here {
                Style::new().bg(t.accent).fg(t.on_accent).bold()
            } else if n == item {
                Style::new().bg(t.raised).fg(t.text)
            } else {
                Style::new().fg(t.text)
            };
            let dim = if here { Style::new() } else { Style::new().fg(t.dim) };
            let tint = if here { Style::new() } else { Style::new().fg(color) };
            let line = Line::from(vec![
                Span::raw(format!(" {}", pad(&g.title, title.saturating_sub(1)) + " ")),
                Span::styled(pad(&g.genre, genre), dim),
                Span::styled(pad(&time, played), dim),
                Span::styled(pad(&text, state), tint),
            ]);
            f.render_widget(line.style(style), rect);
            self.hit(rect, Hit::Item(n));
        }
        if preview && let Some(g) = games.get(item) {
            let key = match cover {
                ImageKey::Cover(..) => ImageKey::Cover(g.id.clone(), g.cover.clone()),
                other @ ImageKey::Url(_) => other,
            };
            let height = self.images.cover_height(24);
            let rect = at(list.right() + 3, area.y, 24, height, area);
            self.draw_cover(f, rect, 24, height, &key, &g.title);
        }
    }

    fn store_card(&self, i: &StoreItem) -> Card {
        let t = &self.theme;
        let line = if self.game(&i.id).is_some() {
            Line::styled("In your library", Style::new().fg(t.good))
        } else if i.coming_soon {
            Line::styled("Coming soon", Style::new().fg(t.dim))
        } else {
            match &i.price {
                Some(p) if p.free => Line::styled("Free", Style::new().fg(t.good)),
                Some(p) if p.discount > 0 => Line::from(vec![
                    Span::styled(
                        format!(" -{}% ", p.discount),
                        Style::new().bg(t.good).fg(Color::Black),
                    ),
                    Span::raw(format!(" {}", self.price(&p.final_price))),
                ]),
                Some(p) => Line::raw(self.price(&p.final_price)),
                None => Line::styled("No price", Style::new().fg(t.dim)),
            }
        };
        Card {
            title: i.title.clone(),
            key: i.cover.clone().map_or(ImageKey::Cover(i.id.clone(), None), ImageKey::Url),
            line,
        }
    }

    fn draw_store(&mut self, f: &mut Frame, area: Rect) {
        if let Some(e) = &self.store.error {
            return self.message(
                f,
                area,
                "The store could not be loaded",
                &format!("{e}. Press r to try again."),
            );
        }
        if self.store.items.is_empty() {
            let (title, text) = if self.store.loading {
                ("Loading…", "")
            } else {
                ("Nothing found", "Try other words or show all systems.")
            };
            return self.message(f, area, title, text);
        }
        let cards = self.store.items.iter().map(|i| self.store_card(i)).collect();
        self.draw_cards(f, area, cards);
    }

    fn draw_wishlist(&mut self, f: &mut Frame, area: Rect) {
        let cards: Vec<Card> = match &self.wishlist {
            _ if self.user.is_none() => {
                return self.message(
                    f,
                    area,
                    "You are not signed in",
                    "Go to Settings to sign in to GOG.",
                );
            }
            Load::Idle | Load::Loading => return self.message(f, area, "Loading…", ""),
            Load::Failed(e) => {
                return self.message(f, area, "The wishlist could not be loaded", e);
            }
            Load::Ready(w) if w.is_empty() => {
                return self.message(
                    f,
                    area,
                    "Your wishlist is empty",
                    "Open a game in the store and choose Add to wishlist.",
                );
            }
            Load::Ready(w) => w.iter().map(|i| self.store_card(i)).collect(),
        };
        self.draw_cards(f, area, cards);
    }

    fn draw_cards(&mut self, f: &mut Frame, area: Rect, cards: Vec<Card>) {
        let cover = if self.settings.images { self.images.cover_height(CARD) } else { 5 };
        let (cell_w, cell_h) = (CARD + GAP, cover + 4);
        let columns = usize::from((area.width / cell_w).max(1));
        let rows = usize::from((area.height / cell_h).max(1));
        self.columns = columns;
        self.page_rows = rows;
        let item = self.view().item;
        let row = item / columns;
        let scroll = &mut self.view_mut().scroll;
        *scroll = (*scroll).clamp((row + 1).saturating_sub(rows), row);
        let first = *scroll;
        let focus = self.focused(Zone::Body);
        // A row that only fits partly still hints at more below.
        let visible = usize::from(area.height.div_ceil(cell_h));
        for (n, card) in cards.into_iter().enumerate().skip(first * columns).take(visible * columns)
        {
            let x = area.x + (n % columns) as u16 * cell_w;
            let y = area.y + (n / columns - first) as u16 * cell_h;
            let cell = at(x, y, cell_w, cell_h, area);
            let t = &self.theme;
            let here = n == item;
            if here {
                let color = if focus { t.accent } else { t.raised };
                let block =
                    Block::bordered().border_set(t.border).border_style(Style::new().fg(color));
                if cell.height == cell_h {
                    f.render_widget(block, cell);
                }
            }
            let title = Style::new().fg(if here && focus { t.accent } else { t.text });
            let title = if here { title.bold() } else { title };
            let width = usize::from(CARD);
            f.render_widget(
                Span::styled(cut(&card.title, width), title),
                at(x + 1, y + 1 + cover, CARD, 1, area),
            );
            f.render_widget(card.line, at(x + 1, y + 2 + cover, CARD, 1, area));
            self.draw_cover(
                f,
                at(x + 1, y + 1, CARD, cover, area),
                CARD,
                cover,
                &card.key,
                &card.title,
            );
            self.hit(cell, Hit::Item(n));
        }
    }

    /// A picture of `width` x `height` cells, or a text card. `area` may be
    /// smaller at the edge of the screen.
    fn draw_cover(
        &mut self,
        f: &mut Frame,
        area: Rect,
        width: u16,
        height: u16,
        key: &ImageKey,
        title: &str,
    ) {
        if area.is_empty() {
            return;
        }
        let tx = self.sender();
        if self.settings.images
            && let Some(p) = self.images.get(key, width, height, &tx)
        {
            match p {
                Picture::Terminal(p) => {
                    f.render_widget(Image::new(p).allow_clipping(true), area);
                }
                Picture::Pixels(p) => {
                    let mark = Style::new().fg(MARK).bg(Color::Black);
                    f.render_widget(Clear, area);
                    f.render_widget(Block::new().style(mark), area);
                    self.pictures.push((area, p.clone()));
                }
                Picture::Blocks(cells) => {
                    for (n, (c, fg, bg)) in cells.iter().enumerate() {
                        let (x, y) = (n as u16 % width, n as u16 / width);
                        if x < area.width && y < area.height {
                            let cell = &mut f.buffer_mut()[(area.x + x, area.y + y)];
                            cell.set_char(*c).set_fg(*fg).set_bg(*bg);
                        }
                    }
                }
            }
            return;
        }
        let t = &self.theme;
        let style = Style::new().bg(t.card(title)).fg(Color::White);
        f.render_widget(Block::new().style(style), area);
        let lines = wrap(title, width.saturating_sub(2));
        let lines: Vec<Line> = lines
            .into_iter()
            .take(usize::from(height.saturating_sub(1)))
            .map(|l| Line::raw(l).centered())
            .collect();
        let top = height.saturating_sub(lines.len() as u16) / 2;
        let inner = at(area.x + 1, area.y + top, area.width.saturating_sub(2), height, area);
        f.render_widget(Paragraph::new(lines).style(style.bold()), inner);
    }

    fn draw_downloads(&mut self, f: &mut Frame, area: Rect) {
        if self.downloads.is_empty() {
            return self.message(
                f,
                area,
                "No downloads",
                "Install a game from your library. Downloads continue after a restart.",
            );
        }
        const HEIGHT: usize = 4;
        let rows = (usize::from(area.height) / HEIGHT).max(1);
        self.page_rows = rows;
        let item = self.view().item;
        let scroll = &mut self.view_mut().scroll;
        *scroll = (*scroll).clamp((item + 1).saturating_sub(rows), item);
        let first = *scroll;
        let focus = self.focused(Zone::Body);
        for (n, d) in self.downloads.clone().iter().enumerate().skip(first).take(rows) {
            let t = &self.theme;
            let rect = at(
                area.x,
                area.y + ((n - first) * HEIGHT) as u16,
                area.width,
                HEIGHT as u16 - 1,
                area,
            );
            let here = n == item;
            let bg = if here { t.raised } else { t.bg };
            f.render_widget(Block::new().style(Style::new().bg(bg)), rect);
            if here && focus {
                let edge =
                    Block::new().borders(Borders::LEFT).border_set(ratatui::symbols::border::THICK);
                f.render_widget(edge.border_style(Style::new().fg(t.accent)), rect);
            }
            let inner = Rect { x: rect.x + 2, width: rect.width.saturating_sub(4), ..rect };
            let (state, color) = match &d.state {
                DownloadState::Queued => ("Waiting".to_owned(), t.dim),
                DownloadState::Running if d.total == 0 => {
                    (format!("{}, reading the file list", d.task.action.label()), t.accent)
                }
                DownloadState::Running => (d.task.action.label().to_owned(), t.accent),
                DownloadState::Paused => ("Paused".into(), t.warn),
                DownloadState::Done(s) => (s.clone(), t.good),
                DownloadState::Failed(e) => (e.clone(), t.bad),
            };
            let half = usize::from(inner.width / 2);
            let line =
                |y, line: Line<'static>| (line, at(inner.x, inner.y + y, inner.width, 1, inner));
            let (l, r) =
                line(0, Line::styled(cut(&d.task.title, half), Style::new().fg(t.text).bold()));
            f.render_widget(l, r);
            if !matches!(d.state, DownloadState::Failed(_)) {
                let (l, r) = line(0, Line::styled(state, Style::new().fg(color)).right_aligned());
                f.render_widget(l, r);
                let (full, empty) = match d.state {
                    DownloadState::Done(_) => bar(usize::from(inner.width), 1, 1),
                    _ => bar(usize::from(inner.width), d.done, d.total),
                };
                let color =
                    if matches!(d.state, DownloadState::Done(_)) { t.good } else { t.accent };
                let (l, r) = line(
                    1,
                    Line::from(vec![
                        Span::styled(full, Style::new().fg(color)),
                        Span::styled(empty, Style::new().fg(t.dim)),
                    ]),
                );
                f.render_widget(l, r);
            } else {
                let text = Paragraph::new(state)
                    .wrap(ratatui::widgets::Wrap { trim: true })
                    .style(Style::new().fg(color));
                f.render_widget(text, at(inner.x, inner.y + 1, inner.width, 2, inner));
            }
            let mut facts = Vec::new();
            if d.total > 0 {
                facts.push(format!("{} of {}", human_size(d.done), human_size(d.total)));
            }
            if d.state == DownloadState::Running && d.speed > 0 {
                facts.push(format!("{}/s", human_size(d.speed)));
                facts.push(format!(
                    "{} left",
                    human_duration((d.total - d.done.min(d.total)) / d.speed)
                ));
            }
            let (l, r) = line(2, Line::styled(facts.join("   "), Style::new().fg(t.dim)));
            f.render_widget(l, r);
            self.hit(rect, Hit::Item(n));
        }
    }

    fn draw_friends(&mut self, f: &mut Frame, area: Rect) {
        let names: Vec<String> = match &self.friends {
            _ if self.user.is_none() => {
                return self.message(
                    f,
                    area,
                    "You are not signed in",
                    "Go to Settings to sign in to GOG.",
                );
            }
            Load::Idle | Load::Loading => return self.message(f, area, "Loading…", ""),
            Load::Failed(e) => return self.message(f, area, "Friends could not be loaded", e),
            Load::Ready(l) if l.is_empty() => {
                return self.message(f, area, "No friends yet", "You can add friends on gog.com.");
            }
            Load::Ready(l) => l.iter().map(|f| f.name.clone()).collect(),
        };
        let rows = usize::from(area.height);
        self.page_rows = rows;
        let item = self.view().item;
        let scroll = &mut self.view_mut().scroll;
        *scroll = (*scroll).clamp((item + 1).saturating_sub(rows), item);
        let first = *scroll;
        let focus = self.focused(Zone::Body);
        for (n, name) in names.into_iter().enumerate().skip(first).take(rows) {
            let t = &self.theme;
            let rect = at(area.x, area.y + (n - first) as u16, area.width, 1, area);
            let mut line = Line::from(vec![
                Span::styled("  ● ", Style::new().fg(t.card(&name))),
                Span::raw(name),
            ]);
            if n == item && focus {
                line = line.style(Style::new().bg(t.raised).bold());
            }
            f.render_widget(line, rect);
            self.hit(rect, Hit::Item(n));
        }
    }

    /// What a friend plays.
    fn draw_friend(&mut self, f: &mut Frame, area: Rect) {
        let Some((friend, _)) = &self.friend else { return };
        let profile = match self.profiles.get(&friend.id) {
            None | Some(Load::Idle | Load::Loading) => {
                return self.message(f, area, "Loading…", "");
            }
            Some(Load::Failed(e)) => {
                return self.message(f, area, "The profile could not be loaded", e);
            }
            Some(Load::Ready(None)) => {
                return self.message(
                    f,
                    area,
                    "No games to see here",
                    "Your friend hides their games in the privacy settings of GOG. \
                     The page on gog.com may show more once you are signed in there.",
                );
            }
            Some(Load::Ready(Some(p))) if p.games.is_empty() => {
                return self.message(f, area, "No games to show", "");
            }
            Some(Load::Ready(Some(p))) => p.clone(),
        };
        let common = profile.games.iter().filter(|g| self.game(&g.id).is_some()).count();
        let shown = profile.games.len();
        let t = &self.theme;
        let mut facts = format!("{} games", profile.total);
        if profile.total > shown as u64 {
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
        let rows = usize::from(area.height).max(1);
        self.page_rows = rows;
        let item = self.view().item;
        let scroll = &mut self.view_mut().scroll;
        *scroll = (*scroll).clamp((item + 1).saturating_sub(rows), item);
        let first = *scroll;
        let focus = self.focused(Zone::Body);
        // Columns that do not fit are left out.
        let wide = area.width >= 84;
        let title_width = usize::from(area.width).saturating_sub(if wide { 54 } else { 22 });
        for (n, g) in profile.games.iter().enumerate().skip(first).take(rows) {
            let t = &self.theme;
            let rect = at(area.x, area.y + (n - first) as u16, area.width, 1, area);
            let mine = self.game(&g.id).is_some();
            let title = cut(&g.title, title_width.saturating_sub(2));
            let gap = title_width.saturating_sub(title.width());
            let played = match g.seconds {
                0 => "not played".into(),
                s => human_duration(s),
            };
            let dim = Style::new().fg(t.dim);
            let mut line = vec![
                Span::styled(if mine { " ● " } else { "   " }, Style::new().fg(t.good)),
                Span::raw(title + &" ".repeat(gap)),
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

    /// Settings-like list with sections and a help line at the bottom.
    fn draw_rows(&mut self, f: &mut Frame, area: Rect, rows: &[Row]) {
        let [list, help] =
            Layout::vertical([Constraint::Min(0), Constraint::Length(2)]).areas(area);
        let item = self.view().item;
        let focus = self.focused(Zone::Body);
        // Section titles take lines but cannot be selected.
        let mut lines: Vec<Option<usize>> = Vec::new();
        for (n, row) in rows.iter().enumerate() {
            if row.section.is_some() {
                if n > 0 {
                    lines.push(None);
                }
                lines.push(None);
            }
            lines.push(Some(n));
        }
        let height = usize::from(list.height);
        self.page_rows = height;
        let line = lines.iter().position(|l| *l == Some(item)).unwrap_or(0);
        let scroll = &mut self.view_mut().scroll;
        // Keep the section title above the first row visible.
        *scroll = (*scroll).clamp((line + 1).saturating_sub(height), line.saturating_sub(1));
        let first = *scroll;
        let label = usize::from(list.width / 2).min(34);
        for (y, l) in lines.iter().enumerate().skip(first).take(height) {
            let rect = at(list.x, list.y + (y - first) as u16, list.width, 1, list);
            let t = &self.theme;
            let Some(n) = *l else {
                if let Some(Some(next)) = lines.get(y + 1)
                    && let Some(title) = rows[*next].section
                {
                    f.render_widget(Span::styled(title, Style::new().fg(t.accent).bold()), rect);
                }
                continue;
            };
            let row = &rows[n];
            let here = focus && n == item;
            let value = cut(&row.value, usize::from(list.width).saturating_sub(label + 3));
            let line = Line::from(vec![
                Span::raw(format!(" {}", pad(&row.label, label))),
                Span::styled(value, if here { Style::new() } else { Style::new().fg(t.dim) }),
            ]);
            let style = if here {
                Style::new().bg(t.accent).fg(t.on_accent).bold()
            } else if n == item {
                Style::new().bg(t.raised)
            } else {
                Style::new()
            };
            f.render_widget(Block::new().style(style), rect);
            f.render_widget(line.style(style), rect);
            self.hit(rect, Hit::Item(n));
        }
        if let Some(row) = rows.get(item) {
            let t = &self.theme;
            let text = Span::styled(row.help, Style::new().fg(t.dim));
            f.render_widget(text, at(help.x + 1, help.y + 1, help.width, 1, help));
        }
    }

    // Game page -------------------------------------------------------------------------

    fn draw_detail(&mut self, f: &mut Frame, area: Rect) {
        let Some(d) = &self.detail else { return };
        let (id, title, key, tab) = (d.id.clone(), d.title.clone(), d.cover.clone(), d.tab);
        let details = self.details.get(&id).cloned().unwrap_or_default();
        let info = details.ready();

        let cover_w = 24;
        let cover_h = if self.settings.images { self.images.cover_height(cover_w) } else { 5 };
        let with_cover = area.width >= 76 && area.height >= cover_h + 10;
        let mut head = Rect { y: area.y + 1, height: area.height - 1, ..area };
        if with_cover {
            let rect = at(head.x, head.y, cover_w, cover_h, area);
            self.draw_cover(f, rect, cover_w, cover_h, &key, &title);
            head.x += cover_w + 3;
            head.width -= cover_w + 3;
        }

        let t = &self.theme;
        let mut lines: Vec<Line> = wrap(&title, head.width)
            .into_iter()
            .take(2)
            .map(|l| Line::styled(l, Style::new().fg(t.text).bold()))
            .collect();
        if let Some(i) = info {
            let year = i.release_date.get(..4).unwrap_or("").to_owned();
            let parts = [i.developers.clone(), year];
            let mut by = parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(", ");
            if let Some(r) = i.rating {
                by.push_str(&format!("   ★ {r:.1}"));
            }
            lines.push(Line::styled(cut(&by, head.width.into()), Style::new().fg(t.dim)));
            lines.push(Line::styled(
                cut(&i.genres.join(", "), head.width.into()),
                Style::new().fg(t.dim),
            ));
        }
        lines.push(Line::default());
        lines.extend(self.detail_state(&id));
        lines.push(self.time_to_beat(&id, head.width.into()));
        lines.push(Line::default());
        let used = lines.len() as u16;
        f.render_widget(Paragraph::new(lines), at(head.x, head.y, head.width, used, area));
        self.draw_bar(f, at(head.x, head.y + used, head.width, 1, area));

        let mut y = head.y + used + 2;
        if with_cover {
            y = y.max(area.y + cover_h + 2);
        }
        let tabs = self.tabs();
        if !tabs.is_empty() {
            let focus = self.focused(Zone::Tabs);
            let mut x = area.x;
            for (n, tab_n) in tabs.into_iter().enumerate() {
                let t = &self.theme;
                let style = match (tab_n == tab, focus) {
                    (true, true) => Style::new().bg(t.accent).fg(t.on_accent).bold(),
                    (true, false) => Style::new()
                        .fg(t.accent)
                        .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
                    _ => Style::new().fg(t.dim),
                };
                let text = format!(" {} ", tab_n.label());
                let rect = at(x, y, text.width() as u16, 1, area);
                f.render_widget(Span::styled(text, style), rect);
                self.hit(rect, Hit::Tab(n));
                x += rect.width + 2;
            }
            y += 2;
        }
        let body = at(area.x, y, area.width, area.bottom().saturating_sub(y), area);
        self.scroll_max = 0;
        match tab {
            Tab::Options => {
                let rows = self.option_rows(&id);
                self.draw_rows(f, body, &rows);
            }
            Tab::About => match details {
                Load::Ready(i) => self.draw_about(f, body, &i),
                Load::Failed(e) => {
                    self.message(f, body, "No description", &format!("{e}. Press r to try again."));
                }
                _ => self.message(f, body, "Loading…", ""),
            },
            Tab::Achievements => self.draw_achievements(f, body, &id),
        }
    }

    fn time_to_beat(&self, id: &str, width: usize) -> Line<'static> {
        let t = &self.theme;
        let dim = Style::new().fg(t.dim);
        let note = |text: &str| Line::styled(cut(&format!("Time to beat  {text}"), width), dim);
        let times = match self.times.get(id) {
            Some(Load::Ready(times)) => times,
            Some(Load::Failed(_)) => return note("could not be loaded"),
            _ => return note("…"),
        };
        // Short names where the long ones do not fit.
        let names = if width >= 66 {
            ["Main story", "With sides", "100%"]
        } else {
            ["Main", "Sides", "100%"]
        };
        let mut line = vec![Span::styled(if width >= 66 { "Time to beat" } else { "Time" }, dim)];
        for (name, hours) in names.into_iter().zip([times.main, times.with_sides, times.complete]) {
            if let Some(h) = hours {
                line.push(Span::styled(format!("  {name} "), dim));
                line.push(Span::raw(format!("{h}h")).bold());
            }
        }
        if line.len() == 1 { note("no estimate on GOG") } else { Line::from(line) }
    }

    fn detail_state(&self, id: &str) -> Vec<Line<'static>> {
        let t = &self.theme;
        let dim = Style::new().fg(t.dim);
        if let Some(item) = self.detail.as_ref().and_then(|d| d.item.as_ref()) {
            return match &item.price {
                Some(p) if p.discount > 0 => vec![Line::from(vec![
                    Span::styled(
                        format!(" -{}% ", p.discount),
                        Style::new().bg(t.good).fg(Color::Black),
                    ),
                    Span::styled(
                        format!(" {}", self.price(&p.base_price)),
                        dim.add_modifier(Modifier::CROSSED_OUT),
                    ),
                    Span::raw(format!(" {}", self.price(&p.final_price))).bold(),
                ])],
                _ => vec![Line::styled(
                    if item.systems.iter().any(|s| s == "linux") {
                        "Windows and Linux"
                    } else {
                        "Windows, runs through Proton"
                    },
                    dim,
                )],
            };
        }
        let Some(i) = self.installed(id) else {
            return vec![Line::styled("Not installed", dim)];
        };
        let time = self.library.playtimes.get(id).copied().unwrap_or_default();
        let played = if time.last_played == 0 {
            "Not played yet".to_owned()
        } else {
            format!("{} played, last {}", human_duration(time.seconds), ago(time.last_played))
        };
        let mut state = vec![Span::styled("● Installed", Style::new().fg(t.good))];
        state.push(Span::styled(
            format!("   {}   {}   {}", i.platform.label(), i.version, human_size(i.size)),
            dim,
        ));
        if let Some(v) = &i.update_available {
            state.push(Span::styled(format!("   Update: {v}"), Style::new().fg(t.warn)));
        }
        vec![Line::from(state), Line::styled(played, dim)]
    }

    fn draw_about(&mut self, f: &mut Frame, area: Rect, info: &gog_core::models::GameDetails) {
        let mut area = area;
        // Screenshots go on top if there is room for pictures and text.
        let shots = self.settings.images;
        if shots && area.height >= 24 && !info.screenshots.is_empty() {
            let count = 3.min(info.screenshots.len()) as u16;
            let width = ((area.width - GAP * (count - 1)) / count).min(44);
            // 16:9 instead of 3:4.
            let height = (self.images.cover_height(width) * 27 / 64).max(3);
            if height + 8 < area.height {
                for (n, url) in info.screenshots.iter().take(count.into()).enumerate() {
                    let rect = at(area.x + n as u16 * (width + GAP), area.y, width, height, area);
                    self.draw_cover(f, rect, width, height, &ImageKey::Url(url.clone()), " ");
                }
                area = at(area.x, area.y + height + 1, area.width, area.height - height - 1, area);
            }
        }
        let width = area.width.min(100);
        let mut lines = self.draw_links(f, area, width, &info.description);
        let t2 = &self.theme;
        lines.push(Line::default());
        let systems = info
            .systems
            .iter()
            .map(|s| match s.as_str() {
                "osx" | "mac" => "macOS".into(),
                s => s[..1].to_uppercase() + &s[1..],
            })
            .collect::<Vec<String>>();
        let size = if info.size > 0 { human_size(info.size) } else { String::new() };
        for (label, value) in [
            ("Publisher", info.publisher.clone()),
            ("Released", info.release_date.clone()),
            ("Systems", systems.join(", ")),
            ("Features", info.features.join(", ")),
            ("Languages", info.languages.join(", ")),
            ("Size", size),
        ] {
            if value.is_empty() {
                continue;
            }
            for (n, l) in wrap(&value, width.saturating_sub(12)).into_iter().enumerate() {
                let head = if n == 0 { label } else { "" };
                lines.push(Line::from(vec![
                    Span::styled(pad(head, 12), Style::new().fg(t2.dim)),
                    Span::raw(l),
                ]));
            }
        }
        self.draw_scroll(f, area, lines);
    }

    /// Lines of a text with links. Remembers the links, makes them clickable
    /// and highlights the selected one.
    fn draw_links(
        &mut self,
        _f: &Frame,
        area: Rect,
        width: u16,
        rich: &RichText,
    ) -> Vec<Line<'static>> {
        // Pieces of text with the number of their link.
        let mut lines: Vec<Vec<(String, Option<usize>)>> = Vec::new();
        let (mut count, mut open) = (0, false);
        for line in wrap(&rich.text, width) {
            let mut parts = vec![(String::new(), open.then(|| count - 1))];
            for c in line.chars() {
                match c {
                    LINK_START => {
                        count += 1;
                        open = true;
                        parts.push((String::new(), Some(count - 1)));
                    }
                    LINK_END => {
                        open = false;
                        parts.push((String::new(), None));
                    }
                    c => {
                        if let Some(p) = parts.last_mut() {
                            p.0.push(c);
                        }
                    }
                }
            }
            parts.retain(|p| !p.0.is_empty());
            for (_, link) in &parts {
                if let Some(url) =
                    link.filter(|n| *n >= self.links.len()).and_then(|n| rich.links.get(n))
                {
                    self.links.push((lines.len(), url.clone()));
                }
            }
            lines.push(parts);
        }

        let height = usize::from(area.height);
        let scroll = self.view().scroll;
        let seen = |line: usize| (scroll..scroll + height).contains(&line);
        let link = self.view().link.filter(|n| self.links.get(*n).is_some_and(|l| seen(l.0)));
        let link = link.or_else(|| self.links.iter().position(|l| seen(l.0)));
        self.view_mut().link = link;

        let focus = self.focused(Zone::Body);
        let mut drawn = Vec::new();
        for (n, parts) in lines.into_iter().enumerate() {
            let mut x = area.x;
            let mut spans = Vec::new();
            for (text, target) in parts {
                let cells = text.width() as u16;
                let t = &self.theme;
                let style = match target {
                    None => Style::new(),
                    Some(_) if focus && target == link => {
                        Style::new().bg(t.accent).fg(t.on_accent).bold()
                    }
                    Some(_) => Style::new().fg(t.accent).add_modifier(Modifier::UNDERLINED),
                };
                if let Some((_, url)) = target.and_then(|n| self.links.get(n))
                    && seen(n)
                {
                    let rect = at(x, area.y + (n - scroll) as u16, cells, 1, area);
                    let action = Action::Link(url.clone());
                    self.hit(rect, Hit::Act(Box::new(action)));
                }
                x += cells;
                spans.push(Span::styled(text, style));
            }
            drawn.push(Line::from(spans));
        }
        drawn
    }

    fn draw_scroll(&mut self, f: &mut Frame, area: Rect, lines: Vec<Line>) {
        let height = usize::from(area.height);
        self.scroll_max = lines.len().saturating_sub(height);
        self.page_rows = height.saturating_sub(1).max(1);
        let max = self.scroll_max;
        let view = self.view_mut();
        view.scroll = view.scroll.min(max);
        let first = view.scroll;
        let shown: Vec<Line> = lines.into_iter().skip(first).take(height).collect();
        f.render_widget(Paragraph::new(shown), area);
        if max > 0 && area.width > 2 {
            let t = &self.theme;
            let focus = self.focused(Zone::Body);
            let thumb = (height * height / (max + height)).max(1);
            let top = first * (height - thumb.min(height)) / max;
            for y in 0..height {
                let on = (top..top + thumb).contains(&y);
                let color = if on && focus {
                    t.accent
                } else if on {
                    t.dim
                } else {
                    t.raised
                };
                let rect = at(area.right() - 1, area.y + y as u16, 1, 1, area);
                f.render_widget(Span::styled("▐", Style::new().fg(color)), rect);
            }
        }
    }

    fn draw_achievements(&mut self, f: &mut Frame, area: Rect, id: &str) {
        let list = match self.achievements.get(id) {
            _ if self.user.is_none() => {
                return self.message(
                    f,
                    area,
                    "You are not signed in",
                    "Achievements need your GOG account.",
                );
            }
            Some(Load::Ready(l)) if l.is_empty() => {
                return self.message(f, area, "No achievements", "This game has none on GOG.");
            }
            Some(Load::Ready(l)) => l.clone(),
            Some(Load::Failed(e)) => {
                return self.message(f, area, "Achievements could not be loaded", e);
            }
            _ => return self.message(f, area, "Loading…", ""),
        };
        let t = &self.theme;
        let done = list.iter().filter(|a| a.unlocked.is_some()).count();
        let (full, empty) = bar(30, done as u64, list.len() as u64);
        let mut lines = vec![
            Line::from(vec![
                Span::styled(full, Style::new().fg(t.good)),
                Span::styled(empty, Style::new().fg(t.dim)),
                Span::raw(format!("  {done} of {}", list.len())),
            ]),
            Line::default(),
        ];
        for a in &list {
            let open = a.unlocked.is_some();
            let secret = !a.visible && !open;
            let name = if secret { "Hidden achievement" } else { &a.name };
            let mark = if open { ("✓ ", t.good) } else { ("· ", t.dim) };
            let style = Style::new().fg(if open { t.text } else { t.dim });
            let when = a.unlocked.as_deref().and_then(|u| u.get(..10)).unwrap_or("");
            lines.push(Line::from(vec![
                Span::styled(mark.0, Style::new().fg(mark.1)),
                Span::styled(name.to_owned(), style.bold()),
                Span::styled(
                    format!("   {:.1}% of players   {when}", a.rarity),
                    Style::new().fg(t.dim),
                ),
            ]));
            if !secret {
                for l in wrap(&a.description, area.width.saturating_sub(6)) {
                    lines.push(Line::styled(format!("  {l}"), Style::new().fg(t.dim)));
                }
            }
        }
        self.draw_scroll(f, area, lines);
    }

    // Overlays ------------------------------------------------------------------------------

    fn window(&self, f: &mut Frame, area: Rect, width: u16, height: u16, title: &str) -> Rect {
        let t = &self.theme;
        let width = width.min(area.width.saturating_sub(4));
        let height = height.min(area.height.saturating_sub(2));
        let rect = Rect::new(
            area.x + (area.width - width) / 2,
            area.y + (area.height - height) / 2,
            width,
            height,
        );
        f.render_widget(Clear, rect);
        let block = Block::bordered()
            .border_set(t.border)
            .border_style(Style::new().fg(t.accent))
            .style(Style::new().bg(t.side).fg(t.text))
            .title(Line::styled(format!(" {title} "), Style::new().fg(t.accent).bold()));
        let inner = block.inner(rect);
        f.render_widget(block, rect);
        Rect { x: inner.x + 2, width: inner.width.saturating_sub(4), ..inner }
    }

    /// Selectable lines of an overlay. Scrolls if there are too many.
    fn choices(&mut self, f: &mut Frame, area: Rect, items: &[String], sel: usize, active: bool) {
        let height = usize::from(area.height);
        let first = (sel + 1).saturating_sub(height);
        for (n, text) in items.iter().enumerate().skip(first).take(height) {
            let t = &self.theme;
            let rect = at(area.x, area.y + (n - first) as u16, area.width, 1, area);
            let style = if n == sel && active {
                Style::new().bg(t.accent).fg(t.on_accent).bold()
            } else {
                Style::new().fg(t.text)
            };
            let text = pad(&format!(" {text}"), rect.width.into());
            f.render_widget(Span::styled(text, style), rect);
            if active {
                self.hit(rect, Hit::Overlay(n));
            }
        }
    }

    fn draw_overlays(&mut self, f: &mut Frame, area: Rect) {
        // Taken out for the time of drawing, `choices` needs `self`.
        let mut overlays = std::mem::take(&mut self.overlays);
        let top = overlays.len().saturating_sub(1);
        for (n, overlay) in overlays.iter_mut().enumerate() {
            let active = n == top;
            if active {
                // Everything below stops reacting to clicks.
                if !matches!(overlay, Overlay::Setup { .. }) {
                    self.hits.clear();
                }
            }
            match overlay {
                Overlay::Setup { .. } => {}
                Overlay::Menu(m) => {
                    let items: Vec<String> = m.items.iter().map(|i| i.0.clone()).collect();
                    let widest = items.iter().map(|i| i.width()).max().unwrap_or(0) as u16 + 8;
                    let text_width = if m.text.is_empty() { 0 } else { 62 };
                    let width = widest.max(text_width).max(m.title.width() as u16 + 8).max(30);
                    let width = width.min(area.width - 4);
                    let text =
                        if m.text.is_empty() { Vec::new() } else { wrap(&m.text, width - 6) };
                    let lead = if text.is_empty() { 1 } else { text.len() as u16 + 2 };
                    let inner =
                        self.window(f, area, width, lead + items.len() as u16 + 3, &m.title);
                    let lines: Vec<Line> = text.into_iter().map(Line::raw).collect();
                    let dim = Style::new().fg(self.theme.dim);
                    f.render_widget(
                        Paragraph::new(lines).style(dim),
                        at(inner.x, inner.y + 1, inner.width, lead - 1, inner),
                    );
                    let rest = inner.height.saturating_sub(lead + 1);
                    let list = at(inner.x, inner.y + lead, inner.width, rest, inner);
                    self.choices(f, list, &items, m.sel, active);
                }
                Overlay::Prompt { title, hint, input, remote, .. } => {
                    let width = 76.min(area.width - 4);
                    let mut code = Vec::new();
                    let hint = match remote {
                        None => hint.clone(),
                        Some(r) => {
                            let (text, qr) = remote_hint(r);
                            let lines = wrap(&text, width - 6).len() as u16;
                            if !r.by_hand {
                                code = qr_code(
                                    &qr,
                                    (width - 6, area.height.saturating_sub(lines + 10)),
                                );
                            }
                            if code.is_empty() && r.phone.is_none() {
                                // Too small for a code, or asked for the text.
                                remote_hint(&RemoteLogin { by_hand: true, ..r.clone() }).0
                            } else {
                                text
                            }
                        }
                    };
                    let hint = wrap(&hint, width - 6);
                    let height = (hint.len() + code.len()) as u16 + 7 + u16::from(!code.is_empty());
                    let inner = self.window(f, area, width, height, title);
                    let t = &self.theme;
                    let lines: Vec<Line> = hint.into_iter().map(Line::raw).collect();
                    let mut used = lines.len() as u16;
                    f.render_widget(
                        Paragraph::new(lines).style(Style::new().fg(t.dim)),
                        at(inner.x, inner.y + 1, inner.width, used, inner),
                    );
                    if !code.is_empty() {
                        // Scanners want dark on light, whatever the theme is.
                        let (dark, light) = if t.console {
                            (Color::Black, Color::Gray)
                        } else {
                            (Color::Rgb(0, 0, 0), Color::Rgb(255, 255, 255))
                        };
                        let style = Style::new().fg(dark).bg(light);
                        let cells = code[0].width() as u16;
                        let x = inner.x + inner.width.saturating_sub(cells) / 2;
                        for (n, line) in code.iter().enumerate() {
                            let y = inner.y + used + 2 + n as u16;
                            f.render_widget(
                                Span::styled(line.clone(), style),
                                at(x, y, cells, 1, inner),
                            );
                        }
                        used += code.len() as u16 + 1;
                    }
                    let field = at(inner.x, inner.y + used + 2, inner.width, 1, inner);
                    let (text, cursor) = input.view(usize::from(field.width.saturating_sub(2)));
                    let text = pad(&format!(" {text}"), field.width.into());
                    f.render_widget(
                        Span::styled(text, Style::new().bg(t.raised).fg(t.text)),
                        field,
                    );
                    if active {
                        f.set_cursor_position((field.x + 1 + cursor as u16, field.y));
                    }
                    let keys = "Enter save   Esc cancel";
                    f.render_widget(
                        Span::styled(keys, Style::new().fg(t.dim)),
                        at(inner.x, field.y + 2, inner.width, 1, inner),
                    );
                }
                Overlay::Install(d) => {
                    let inner = self.window(f, area, 70, 14, &format!("Install {}", d.title));
                    let folder = d.library.display().to_string();
                    let platform = d.platform.label().to_owned()
                        + if d.platforms.len() > 1 { "  (Enter changes it)" } else { "" };
                    let items = [
                        format!("Version    {platform}"),
                        format!("Language   {}", gog_core::manifest::language_name(&d.language)),
                        format!("Folder     {folder}"),
                        "↓ Install".into(),
                        "Cancel".into(),
                    ];
                    let list = at(inner.x, inner.y + 1, inner.width, 5, inner);
                    self.choices(f, list, &items, d.sel, active);
                    let t = &self.theme;
                    let (text, color) = match &d.info {
                        Load::Ready(i) => {
                            let free = i.free.unwrap_or(u64::MAX);
                            let mut s = format!(
                                "Download {}, needs {} on disk",
                                human_size(i.download),
                                human_size(i.disk)
                            );
                            if let Some(free) = i.free {
                                s.push_str(&format!(", {} free", human_size(free)));
                            }
                            if i.language != d.language {
                                s.push_str(&format!(
                                    ". Not available in {}, you get {}.",
                                    gog_core::manifest::language_name(&d.language),
                                    gog_core::manifest::language_name(&i.language)
                                ));
                            }
                            (s, if free < i.disk { t.bad } else { t.dim })
                        }
                        Load::Failed(e) => (e.clone(), t.bad),
                        _ => ("Asking GOG for the size…".into(), t.dim),
                    };
                    let lines: Vec<Line> =
                        wrap(&text, inner.width).into_iter().map(Line::raw).collect();
                    f.render_widget(
                        Paragraph::new(lines).style(Style::new().fg(color)),
                        at(inner.x, inner.y + 7, inner.width, 4, inner),
                    );
                }
                Overlay::Text { title, body, scroll } => {
                    let width = area.width.saturating_sub(6).min(110);
                    let lines = wrap(body, width - 6);
                    let height = (lines.len() as u16).saturating_add(4).min(area.height - 2);
                    let inner = self.window(f, area, width, height, title);
                    let rows = usize::from(inner.height.saturating_sub(2));
                    *scroll = (*scroll).min(lines.len().saturating_sub(rows));
                    let shown: Vec<Line> =
                        lines.into_iter().skip(*scroll).take(rows).map(Line::raw).collect();
                    f.render_widget(
                        Paragraph::new(shown),
                        at(inner.x, inner.y + 1, inner.width, rows as u16, inner),
                    );
                }
            }
        }
        self.overlays = overlays;
    }

    fn draw_setup(&mut self, f: &mut Frame, area: Rect, step: usize, sel: usize) {
        let t = &self.theme;
        let width = 66.min(area.width - 4);
        let x = area.x + (area.width - width) / 2;
        let mut y = area.y + (area.height.saturating_sub(24) / 2).max(1);
        const LOGO: [&str; 5] = [
            "                    █   █  ",
            "█▀▀█ █▀▀█ █▀▀█ ▀█▀ ▀█▀ █  █",
            "█  █ █  █ █  █  █   █  █  █",
            "▀▀▀█ ▀▀▀▀ ▀▀▀█  ▀▀  ▀▀ ▀▀▀█",
            "▀▀▀▀      ▀▀▀▀         ▀▀▀▀",
        ];
        for (n, l) in LOGO.iter().enumerate().skip(1) {
            let line = Line::styled(*l, Style::new().fg(t.accent)).centered();
            f.render_widget(line, at(x, y + n as u16 - 1, width, 1, area));
        }
        y += 5;
        let folder = self.settings.library.display().to_string();
        let free = gog_core::util::free_space(&self.settings.library);
        let (title, text) = match step {
            0 => (
                "Welcome",
                "Your GOG library in the terminal: install, update and play your games, look \
                 around in the store and keep an eye on your wishlist.\n\nThis is an unofficial \
                 program. It is not made or endorsed by GOG."
                    .to_owned(),
            ),
            1 => match &self.user {
                Some(u) => ("Account", format!("You are signed in as {}.", u.name)),
                None => (
                    "Account",
                    "GOG's own sign-in page opens in a small window and closes by itself when you \
                     are done. gogtty never sees your password. It keeps a token in your home \
                     directory that only you can read."
                        .into(),
                ),
            },
            2 => (
                "Install folder",
                format!(
                    "Games go to\n\n{folder}\n\n{}You can choose another folder for every game.",
                    free.map(|f| format!("{} are free there. ", human_size(f))).unwrap_or_default()
                ),
            ),
            3 => {
                let mut s = "Windows games need a few tools. They go to your data folder, nothing \
                             is installed system-wide. The download is about 600 MB.\n"
                    .to_owned();
                for (tool, version) in &self.tools.versions {
                    let state = match (&self.tools.busy, version) {
                        (Some((t, done, total)), _) if t == tool => {
                            format!("{} of {}", human_size(*done), human_size(*total))
                        }
                        (_, Some(v)) => format!("✓ {v}"),
                        _ => "missing".into(),
                    };
                    s.push_str(&format!(
                        "\n{} {} {state}",
                        pad(tool.label(), 14),
                        pad(tool.purpose(), 32)
                    ));
                }
                ("Tools", s)
            }
            _ => (
                "Ready",
                "Move with the arrow keys, open things with Enter, go back with Esc. Press ? at \
                 any time to see all keys. The mouse works, too."
                    .into(),
            ),
        };
        let head = Line::from(vec![
            Span::styled(title, Style::new().fg(t.text).bold()),
            Span::styled(format!("   {} of 5", step + 1), Style::new().fg(t.dim)),
        ]);
        f.render_widget(head, at(x, y, width, 1, area));
        let lines: Vec<Line> = wrap(&text, width).into_iter().map(Line::raw).collect();
        let used = lines.len() as u16;
        let body = Paragraph::new(Text::from(lines)).style(Style::new().fg(t.dim));
        f.render_widget(body, at(x, y + 2, width, used, area));
        let items: Vec<String> = self.setup_items(step).into_iter().map(|i| i.0).collect();
        let list = at(x, y + 3 + used, width, items.len() as u16, area);
        let active = self.overlays.len() == 1;
        let sel = sel.min(items.len().saturating_sub(1));
        self.choices(f, list, &items, sel, active);
        if let Some(a) = self.activity.clone() {
            let rect = at(x, list.bottom() + 1, width, 1, area);
            f.render_widget(Span::styled(a, Style::new().fg(self.theme.good)), rect);
        }
    }

    fn draw_toasts(&mut self, f: &mut Frame, area: Rect) {
        let mut bottom = area.bottom().saturating_sub(2);
        for toast in self.toasts.iter().rev() {
            let t = &self.theme;
            let width = 56.min(area.width - 4);
            let lines = wrap(&toast.text, width - 4);
            let height = lines.len().min(6) as u16;
            if bottom < area.y + height + 2 {
                break;
            }
            let color = match toast.level {
                Level::Info => t.accent,
                Level::Good => t.good,
                Level::Error => t.bad,
            };
            let width = lines.iter().map(|l| l.width()).max().unwrap_or(0) as u16 + 4;
            let rect = Rect::new(area.right() - width - 1, bottom - height, width, height);
            f.render_widget(Clear, rect);
            let block = Block::new()
                .borders(Borders::LEFT)
                .border_set(ratatui::symbols::border::THICK)
                .border_style(Style::new().fg(color))
                .style(Style::new().bg(t.raised).fg(t.text));
            let inner = Rect { x: rect.x + 2, width: rect.width - 3, ..rect };
            f.render_widget(block, rect);
            f.render_widget(
                Paragraph::new(lines.into_iter().map(Line::raw).collect::<Vec<_>>()),
                inner,
            );
            bottom = rect.y.saturating_sub(1);
        }
    }
}

struct Card {
    title: String,
    key: ImageKey,
    line: Line<'static>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_helpers() {
        assert_eq!(cut("Baldur's Gate", 8), "Baldur'…");
        assert_eq!(cut("日本語のゲーム", 7), "日本語…");
        assert_eq!(pad("ab", 4), "ab  ");
        assert_eq!(bar(10, 5, 10), ("█████".into(), "░░░░░".into()));
        assert_eq!(bar(4, 1, 0).0, "");
        assert_eq!(ago(0), "never");
    }
}
