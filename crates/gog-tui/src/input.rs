//! One-line text field.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Clone, Default)]
pub struct Input {
    text: String,
    /// Cursor position in characters.
    at: usize,
}

impl Input {
    pub fn new(text: &str) -> Self {
        Self { text: text.into(), at: text.chars().count() }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    fn byte(&self, at: usize) -> usize {
        self.text.char_indices().nth(at).map_or(self.text.len(), |(i, _)| i)
    }

    pub fn insert(&mut self, text: &str) {
        for c in text.chars().filter(|c| !c.is_control()) {
            let at = self.byte(self.at);
            self.text.insert(at, c);
            self.at += 1;
        }
    }

    /// Returns whether the key was used.
    pub fn key(&mut self, key: &KeyEvent) -> bool {
        let len = self.text.chars().count();
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('u') if ctrl => self.clear(),
            KeyCode::Char('w') if ctrl => {
                let end = self.byte(self.at);
                let head = self.text[..end].trim_end();
                let start = head.rfind(' ').map_or(0, |i| i + 1);
                self.text.replace_range(start..end, "");
                self.at = self.text[..start].chars().count();
            }
            KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
                self.insert(c.encode_utf8(&mut [0; 4]));
            }
            KeyCode::Backspace if self.at > 0 => {
                self.at -= 1;
                let at = self.byte(self.at);
                self.text.remove(at);
            }
            KeyCode::Delete if self.at < len => {
                let at = self.byte(self.at);
                self.text.remove(at);
            }
            KeyCode::Left => self.at = self.at.saturating_sub(1),
            KeyCode::Right => self.at = (self.at + 1).min(len),
            KeyCode::Home => self.at = 0,
            KeyCode::End => self.at = len,
            _ => return false,
        }
        true
    }

    /// Visible part for a field of `width` cells, and the cursor column in it.
    pub fn view(&self, width: usize) -> (String, usize) {
        use unicode_width::UnicodeWidthChar;
        let chars: Vec<char> = self.text.chars().collect();
        let cells = |c: &char| c.width().unwrap_or(0);
        let mut start = 0;
        while chars[start..self.at].iter().map(cells).sum::<usize>() >= width.max(1) {
            start += 1;
        }
        let mut used = 0;
        let shown = chars[start..].iter().take_while(|c| {
            used += cells(c);
            used <= width
        });
        (shown.collect(), chars[start..self.at].iter().map(cells).sum())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing() {
        let mut i = Input::new("grüße");
        let mut press = |code, m| i.key(&KeyEvent::new(code, m));
        press(KeyCode::Left, KeyModifiers::NONE);
        press(KeyCode::Backspace, KeyModifiers::NONE);
        press(KeyCode::Char('n'), KeyModifiers::NONE);
        assert_eq!(i.text(), "grüne");
        i.insert(" x\ny");
        assert_eq!(i.text(), "grün xye");
        i.key(&KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert_eq!(i.text(), "grün e");
        let long = Input::new("abcdefghij");
        assert_eq!(long.view(4), ("hij".into(), 3));
    }
}
