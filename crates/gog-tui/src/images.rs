//! Pictures that are ready to be drawn, or on their way.

use std::collections::{HashMap, HashSet, VecDeque};

use ratatui_image::picker::Picker;
use ratatui_image::protocol::Protocol;
use tokio::sync::mpsc::UnboundedSender;

use crate::msg::{ImageKey, Request};

/// Enough for a few screens full of covers.
const KEEP: usize = 160;

type Slot = (ImageKey, u16, u16);

pub struct Images {
    /// `None` if the terminal cannot show pictures.
    pub picker: Option<Picker>,
    ready: HashMap<Slot, Option<Box<Protocol>>>,
    order: VecDeque<Slot>,
    pending: HashSet<Slot>,
}

impl Images {
    pub fn new(picker: Option<Picker>) -> Self {
        Self { picker, ready: HashMap::new(), order: VecDeque::new(), pending: HashSet::new() }
    }

    /// Height in cells of a 3:4 cover with the given width.
    pub fn cover_height(&self, width: u16) -> u16 {
        let Some(picker) = &self.picker else { return 5 };
        let font = picker.font_size();
        let pixels = f32::from(width) * f32::from(font.width) * 4.0 / 3.0;
        (pixels / f32::from(font.height.max(1))).round().clamp(4.0, 60.0) as u16
    }

    pub fn get(
        &mut self,
        key: &ImageKey,
        width: u16,
        height: u16,
        tx: &UnboundedSender<Request>,
    ) -> Option<&Protocol> {
        let picker = self.picker.as_ref()?;
        let slot = (key.clone(), width, height);
        if !self.ready.contains_key(&slot) && self.pending.insert(slot.clone()) {
            let picker = Box::new(picker.clone());
            let _ = tx.send(Request::Image { key: slot.0.clone(), width, height, picker });
        }
        self.ready.get(&slot)?.as_deref()
    }

    pub fn insert(&mut self, key: ImageKey, w: u16, h: u16, picture: Option<Box<Protocol>>) {
        let slot = (key, w, h);
        // Answers to requests from before `clear` are for an old terminal state.
        if !self.pending.remove(&slot) {
            return;
        }
        self.ready.insert(slot.clone(), picture);
        self.order.push_back(slot);
        while self.order.len() > KEEP {
            if let Some(old) = self.order.pop_front() {
                self.ready.remove(&old);
            }
        }
    }

    /// The terminal forgot its pictures. Load them again when they are needed.
    pub fn clear(&mut self) {
        self.ready.clear();
        self.order.clear();
        self.pending.clear();
    }

    /// Give failed pictures another chance.
    pub fn retry(&mut self) {
        let ready = &mut self.ready;
        ready.retain(|_, p| p.is_some());
        self.order.retain(|s| ready.contains_key(s));
    }
}
