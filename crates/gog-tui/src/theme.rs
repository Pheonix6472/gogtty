use ratatui::buffer::Buffer;
use ratatui::style::Color;
use ratatui::symbols::border;

use crate::art;

pub struct Theme {
    pub bg: Color,
    pub side: Color,
    pub raised: Color,
    pub text: Color,
    pub dim: Color,
    pub accent: Color,
    /// Text on accent colour.
    pub on_accent: Color,
    pub good: Color,
    pub warn: Color,
    pub bad: Color,
    pub border: border::Set<'static>,
    /// The Linux console: 16 colours and a small font.
    pub console: bool,
}

impl Theme {
    pub fn desktop() -> Self {
        Self {
            bg: Color::Rgb(18, 17, 28),
            side: Color::Rgb(26, 24, 40),
            raised: Color::Rgb(44, 40, 66),
            text: Color::Rgb(232, 230, 242),
            dim: Color::Rgb(146, 141, 172),
            accent: Color::Rgb(255, 176, 84),
            on_accent: Color::Rgb(34, 22, 8),
            good: Color::Rgb(126, 211, 140),
            warn: Color::Rgb(247, 208, 96),
            bad: Color::Rgb(255, 118, 118),
            border: border::ROUNDED,
            console: false,
        }
    }

    pub fn console() -> Self {
        Self {
            bg: Color::Black,
            side: Color::Black,
            raised: Color::Blue,
            text: Color::White,
            dim: Color::Gray,
            accent: Color::Yellow,
            on_accent: Color::Black,
            good: Color::LightGreen,
            warn: Color::LightYellow,
            bad: Color::LightRed,
            border: border::PLAIN,
            console: true,
        }
    }

    /// Background of the text card that stands in for a cover.
    pub fn card(&self, title: &str) -> Color {
        let seed = art::seed(title);
        if self.console {
            const BACK: [Color; 5] =
                [Color::Blue, Color::Magenta, Color::Cyan, Color::Red, Color::Green];
            return BACK[seed as usize % BACK.len()];
        }
        let [r, g, b] = art::hsv(seed % 360, 0.5, 0.36);
        Color::Rgb(r, g, b)
    }

    /// Replace characters the console font cannot show.
    pub fn simplify(&self, buffer: &mut Buffer) {
        let plain: fn(char) -> char = match self.console {
            true => plain,
            // Windows Terminal takes missing signs from other fonts, the old console does not.
            false if cfg!(windows) && std::env::var_os("WT_SESSION").is_none() => in_consolas,
            false => return,
        };
        for cell in &mut buffer.content {
            if cell.symbol().is_ascii() {
                continue;
            }
            let mut chars = cell.symbol().chars();
            let c = chars.next().unwrap_or(' ');
            let plain = plain(c);
            if plain != c || chars.next().is_some() {
                cell.set_char(plain);
            }
        }
    }
}

/// The few signs that the font of the old Windows console does not have.
fn in_consolas(c: char) -> char {
    match c {
        '▟' | '▙' => '▄',
        '✓' => '√',
        '★' => '*',
        c => c,
    }
}

/// Closest character of code page 437, the font of the Linux console.
fn plain(c: char) -> char {
    const CP437: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥ƒáíóúñÑªº¿¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔\
                         ╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■☺☻♥♦♣♠•◘○◙♂♀♪♫☼►◄↕‼¶§▬↨↑↓→←∟↔▲▼";
    match c {
        c if c.is_ascii() || CP437.contains(c) => c,
        '▶' => '►',
        '●' | '✓' => '■',
        '★' => '*',
        '▾' => '▼',
        '…' => '.',
        '’' | '‘' | '´' => '\'',
        '“' | '”' | '„' => '"',
        '–' | '—' => '-',
        '×' => 'x',
        '™' | '®' | '©' | '\u{a0}' => ' ',
        'À' | 'Á' | 'Â' | 'Ã' => 'A',
        'È' | 'Ê' | 'Ë' => 'E',
        'Ó' | 'Ô' | 'Õ' | 'Ø' => 'O',
        'ã' | 'ą' => 'a',
        'ć' | 'č' => 'c',
        'ę' | 'ě' => 'e',
        'ł' => 'l',
        'õ' | 'ø' => 'o',
        'ś' | 'š' => 's',
        'ż' | 'ź' | 'ž' => 'z',
        _ => '?',
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_font() {
        let text: String = "Pokój – “Größe”… ▶ é".chars().map(plain).collect();
        assert_eq!(text, "Pokój - \"Größe\". ► é");
    }
}
