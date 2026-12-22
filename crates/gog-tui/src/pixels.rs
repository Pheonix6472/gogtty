//! Puts covers next to the text of a Linux console.
//!
//! While drawing, the cells of a picture are filled with a marker. Afterwards
//! the pixels go to all cells that still carry it, so menus on top of a
//! picture stay intact. The console repaints a cell only if its text changes,
//! therefore a cell needs its pixels again only if it was something else before.

use std::collections::HashMap;
use std::sync::Arc;

use gog_run::framebuffer::Framebuffer;
use ratatui::buffer::{Buffer, Cell};
use ratatui::layout::{Rect, Size};
use ratatui::style::Color;

use crate::art::Pixels;

/// Foreground of cells that belong to a picture. They hold a space, so the
/// colour itself is never seen.
pub const MARK: Color = Color::Indexed(16);

pub fn is_free(cell: &Cell) -> bool {
    cell.symbol() == " " && cell.fg == MARK && cell.bg == Color::Black
}

pub struct Painter {
    framebuffer: Framebuffer,
    size: Size,
    cell: (u32, u32),
    /// Picture and position in it for every cell on the screen.
    shown: HashMap<(u16, u16), (u64, u16, u16)>,
}

impl Painter {
    /// `None` if pixels and cells do not fit together.
    pub fn new(framebuffer: Framebuffer, size: Size) -> Option<Self> {
        let mut painter = Self { framebuffer, size, cell: (0, 0), shown: HashMap::new() };
        painter.resize(size).then_some(painter)
    }

    /// Adapt to another number of cells, for instance after a font change.
    pub fn resize(&mut self, size: Size) -> bool {
        let (cols, rows) = (u32::from(size.width), u32::from(size.height));
        if cols == 0 || rows == 0 {
            return false;
        }
        let cell = (self.framebuffer.width / cols, self.framebuffer.height / rows);
        self.size = size;
        self.cell = cell;
        self.shown.clear();
        // The console leaves less than one cell free at the edges.
        (4..=64).contains(&cell.0)
            && (8..=128).contains(&cell.1)
            && self.framebuffer.width / cell.0 == cols
            && self.framebuffer.height / cell.1 == rows
    }

    pub fn cell(&self) -> (u16, u16) {
        (self.cell.0 as u16, self.cell.1 as u16)
    }

    /// The console was repainted without pictures.
    pub fn forget(&mut self) {
        self.shown.clear();
    }

    pub fn paint(&mut self, buffer: &Buffer, pictures: &[(Rect, Arc<Pixels>)]) {
        if (buffer.area.width, buffer.area.height) != (self.size.width, self.size.height) {
            return;
        }
        // Another console is on the screen. `watch` reports when we are back.
        if !self.framebuffer.visible() {
            self.shown.clear();
            return;
        }
        let mut next = HashMap::new();
        let origin = self.framebuffer.origin();
        let mut row_buffer = Vec::new();
        for (area, picture) in pictures {
            let area = area.intersection(buffer.area);
            for y in area.top()..area.bottom() {
                let mut run: Option<(u16, u16)> = None;
                for x in area.left()..=area.right() {
                    let inside = x < area.right() && is_free(&buffer[(x, y)]);
                    let mut dirty = false;
                    if inside {
                        let now = (picture.id, x - area.x, y - area.y);
                        dirty = self.shown.get(&(x, y)) != Some(&now);
                        next.insert((x, y), now);
                    }
                    run = match (run, dirty) {
                        (None, true) => Some((x, x + 1)),
                        (Some((from, _)), true) => Some((from, x + 1)),
                        (Some((from, to)), false) => {
                            let part = Rect::new(from, y, to - from, 1);
                            let done = self.copy(origin, part, area, picture, &mut row_buffer);
                            if let Err(e) = done {
                                tracing::debug!("framebuffer: {e}");
                                return;
                            }
                            None
                        }
                        (None, false) => None,
                    };
                }
            }
        }
        self.shown = next;
    }

    /// Copy the cells `part` of a picture that covers `area`.
    fn copy(
        &self,
        origin: (u32, u32),
        part: Rect,
        area: Rect,
        picture: &Pixels,
        buffer: &mut Vec<u8>,
    ) -> std::io::Result<()> {
        let (w, h) = self.cell;
        let left = u32::from(part.x - area.x) * w;
        let top = u32::from(part.y - area.y) * h;
        let width = (u32::from(part.width) * w).min(picture.image.width().saturating_sub(left));
        for line in 0..h.min(picture.image.height().saturating_sub(top)) {
            let pixels = (0..width).map(|x| picture.image.get_pixel(left + x, top + line).0);
            let (x, y) = (u32::from(part.x) * w, u32::from(part.y) * h + line);
            self.framebuffer.row(origin, x, y, pixels, buffer)?;
        }
        Ok(())
    }
}
