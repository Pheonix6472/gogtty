//! Mouse on the Linux console, read from evdev. The user has to be in the
//! `input` group. Without it the program works with the keyboard only.

use std::time::{Duration, Instant};

use evdev::{Device, EventSummary, KeyCode, RelativeAxisCode};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::vt;

/// Mouse counts per character cell, times 100 to have room for the speed.
const COLUMN: i32 = 12 * 100;
const ROW: i32 = 24 * 100;
/// The pointer disappears after a while without movement.
const HIDE: Duration = Duration::from_secs(4);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Moved,
    Left,
    Right,
    WheelUp,
    WheelDown,
}

#[derive(Debug, Clone, Copy)]
enum Raw {
    Move(i32, i32),
    Press(Change),
}

pub struct Mouse {
    rx: UnboundedReceiver<Raw>,
    x: i32,
    y: i32,
    moved: Option<Instant>,
    /// Speed in percent.
    pub speed: i32,
}

impl Mouse {
    /// `None` if no mouse can be read.
    pub fn open(tty: &str) -> Option<Self> {
        let (tx, rx) = unbounded_channel();
        let mut found = false;
        for (_, device) in evdev::enumerate() {
            let is_mouse = device
                .supported_relative_axes()
                .is_some_and(|a| a.contains(RelativeAxisCode::REL_X))
                && device.supported_keys().is_some_and(|k| k.contains(KeyCode::BTN_LEFT));
            if is_mouse {
                found = true;
                let (tx, tty) = (tx.clone(), tty.to_owned());
                std::thread::spawn(move || read(device, &tty, &tx));
            }
        }
        found.then_some(Self { rx, x: 0, y: 0, moved: None, speed: 100 })
    }

    pub fn cell(&self) -> (u16, u16) {
        ((self.x / COLUMN) as u16, (self.y / ROW) as u16)
    }

    pub fn visible(&self) -> bool {
        self.moved.is_some_and(|m| m.elapsed() < HIDE)
    }

    /// Next change on a screen of `width` x `height` cells. Movements within
    /// one cell are not reported.
    pub async fn next(&mut self, width: u16, height: u16) -> Change {
        loop {
            let hide = self.moved.map(|m| m + HIDE).filter(|h| *h > Instant::now());
            let raw = tokio::select! {
                raw = self.rx.recv() => raw,
                () = async {
                    match hide {
                        Some(h) => tokio::time::sleep_until(h.into()).await,
                        None => std::future::pending().await,
                    }
                } => return Change::Moved,
            };
            match raw {
                Some(raw) => {
                    if let Some(change) = self.apply(raw, width, height) {
                        return change;
                    }
                }
                // All mice were unplugged.
                None => std::future::pending().await,
            }
        }
    }

    fn apply(&mut self, raw: Raw, width: u16, height: u16) -> Option<Change> {
        let was_visible = self.visible();
        let before = self.cell();
        match raw {
            Raw::Move(dx, dy) => {
                if self.moved.is_none() {
                    self.x = i32::from(width) * COLUMN / 2;
                    self.y = i32::from(height) * ROW / 2;
                }
                self.moved = Some(Instant::now());
                self.x = (self.x + dx.saturating_mul(self.speed))
                    .clamp(0, i32::from(width.max(1)) * COLUMN - 1);
                self.y = (self.y + dy.saturating_mul(self.speed))
                    .clamp(0, i32::from(height.max(1)) * ROW - 1);
                (self.cell() != before || !was_visible).then_some(Change::Moved)
            }
            Raw::Press(change) => {
                // The first click only shows where the pointer is.
                self.moved = Some(Instant::now());
                let wheel = matches!(change, Change::WheelUp | Change::WheelDown);
                Some(if was_visible || wheel { change } else { Change::Moved })
            }
        }
    }
}

fn read(mut device: Device, tty: &str, tx: &UnboundedSender<Raw>) {
    loop {
        let Ok(events) = device.fetch_events() else { return };
        let events: Vec<Raw> = events.filter_map(|e| raw(e.destructure())).collect();
        // The receiver is gone while a game runs. This thread ends with the
        // first movement after that.
        if tx.is_closed() {
            return;
        }
        if vt::active().as_deref() != Some(tty) {
            continue;
        }
        for e in events {
            let _ = tx.send(e);
        }
    }
}

fn raw(event: EventSummary) -> Option<Raw> {
    match event {
        EventSummary::RelativeAxis(_, RelativeAxisCode::REL_X, v) => Some(Raw::Move(v, 0)),
        EventSummary::RelativeAxis(_, RelativeAxisCode::REL_Y, v) => Some(Raw::Move(0, v)),
        EventSummary::RelativeAxis(_, RelativeAxisCode::REL_WHEEL, v) if v != 0 => {
            Some(Raw::Press(if v > 0 { Change::WheelUp } else { Change::WheelDown }))
        }
        EventSummary::Key(_, KeyCode::BTN_LEFT, 1) => Some(Raw::Press(Change::Left)),
        EventSummary::Key(_, KeyCode::BTN_RIGHT, 1) => Some(Raw::Press(Change::Right)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_stays_on_screen() {
        let (_tx, rx) = unbounded_channel();
        let mut m = Mouse { rx, x: 0, y: 0, moved: None, speed: 100 };
        assert_eq!(m.apply(Raw::Press(Change::Left), 80, 25), Some(Change::Moved));
        m.moved = None;
        assert_eq!(m.apply(Raw::Move(1, 0), 80, 25), Some(Change::Moved));
        assert_eq!(m.cell(), (40, 12));
        assert_eq!(m.apply(Raw::Move(2, 0), 80, 25), None, "same cell");
        m.apply(Raw::Move(99999, -99999), 80, 25);
        assert_eq!(m.cell(), (79, 0));
        assert_eq!(m.apply(Raw::Press(Change::Left), 80, 25), Some(Change::Left));
    }
}
