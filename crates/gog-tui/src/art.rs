//! Pictures: scaling and encoding for the terminal, and generated artwork for
//! the demo mode.

use image::{DynamicImage, Rgb, RgbImage, imageops::FilterType};
use ratatui::layout::Size;
use ratatui_image::Resize;
use ratatui_image::picker::Picker;
use ratatui_image::protocol::Protocol;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ratatui::style::Color;

/// How pictures get onto the screen.
#[derive(Clone)]
pub enum Canvas {
    /// Kitty graphics and similar, handled by the terminal.
    Terminal(Picker),
    /// Straight into the framebuffer of a console, with this many pixels per cell.
    Pixels(u16, u16),
    /// Block characters in the 16 colours of a console.
    Blocks,
}

impl Canvas {
    /// Pixels per cell.
    pub fn cell(&self) -> (u16, u16) {
        match self {
            Self::Terminal(p) => (p.font_size().width.max(1), p.font_size().height.max(1)),
            Self::Pixels(w, h) => (*w, *h),
            Self::Blocks => (8, 16),
        }
    }
}

/// A picture made for a canvas and a size in cells.
pub enum Picture {
    Terminal(Box<Protocol>),
    Pixels(Arc<Pixels>),
    /// Character, foreground and background, row by row.
    Blocks(Vec<(char, Color, Color)>),
}

pub struct Pixels {
    /// Tells pictures apart without comparing them.
    pub id: u64,
    pub image: RgbImage,
}

/// Decode a picture and fill `width` x `height` cells with it.
pub async fn encode(canvas: Canvas, data: Vec<u8>, width: u16, height: u16) -> Option<Picture> {
    let work = move || {
        let mut reader =
            image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format().ok()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(8000);
        limits.max_image_height = Some(8000);
        reader.limits(limits);
        fit(&canvas, &reader.decode().ok()?, width, height)
    };
    tokio::task::spawn_blocking(work).await.ok().flatten()
}

pub fn fit(canvas: &Canvas, image: &DynamicImage, width: u16, height: u16) -> Option<Picture> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let fill = |cell: (u16, u16)| {
        let size = |cells: u16, pixels: u16| (u32::from(cells) * u32::from(pixels)).max(1);
        image.resize_to_fill(size(width, cell.0), size(height, cell.1), FilterType::Triangle)
    };
    Some(match canvas {
        Canvas::Terminal(picker) => {
            let size = Size::new(width, height);
            let protocol = picker.new_protocol(fill(canvas.cell()), size, Resize::Fit(None));
            Picture::Terminal(Box::new(protocol.ok()?))
        }
        Canvas::Pixels(..) => Picture::Pixels(Arc::new(Pixels {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            image: fill(canvas.cell()).into_rgb8(),
        })),
        // Cells are twice as high as wide, so every sample is a square.
        Canvas::Blocks => {
            let small = image
                .resize_to_fill(
                    u32::from(width.max(1)) * 2,
                    u32::from(height.max(1)) * 4,
                    FilterType::Triangle,
                )
                .into_rgb8();
            Picture::Blocks(blocks(&small))
        }
    })
}

/// The console's colours. Only the first eight work as a background.
const VGA: [(Color, [i32; 3]); 16] = [
    (Color::Black, [0, 0, 0]),
    (Color::Red, [170, 0, 0]),
    (Color::Green, [0, 170, 0]),
    (Color::Yellow, [170, 85, 0]),
    (Color::Blue, [0, 0, 170]),
    (Color::Magenta, [170, 0, 170]),
    (Color::Cyan, [0, 170, 170]),
    (Color::Gray, [170, 170, 170]),
    (Color::DarkGray, [85, 85, 85]),
    (Color::LightRed, [255, 85, 85]),
    (Color::LightGreen, [85, 255, 85]),
    (Color::LightYellow, [255, 255, 85]),
    (Color::LightBlue, [85, 85, 255]),
    (Color::LightMagenta, [255, 85, 255]),
    (Color::LightCyan, [85, 255, 255]),
    (Color::White, [255, 255, 255]),
];

/// Characters every console font has, with the share of the foreground colour
/// in the upper and the lower half, in quarters.
const SHAPES: [(char, i32, i32); 6] =
    [('█', 4, 4), ('▓', 3, 3), ('▒', 2, 2), ('░', 1, 1), ('▀', 4, 0), ('▄', 0, 4)];

/// The closest character and colours for every 2x4 pixels.
fn blocks(image: &RgbImage) -> Vec<(char, Color, Color)> {
    let mut cells = Vec::new();
    for y in (0..image.height()).step_by(4) {
        for x in (0..image.width()).step_by(2) {
            let half = |from: u32| {
                let mut sum = [0i32; 3];
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let p = image.get_pixel(x + dx, y + from + dy).0;
                    for (s, c) in sum.iter_mut().zip(p) {
                        *s += i32::from(c);
                    }
                }
                sum.map(|s| s / 4)
            };
            let halves = [half(0), half(2)];
            let mut best = (i32::MAX, (' ', Color::Black, Color::Black));
            for (fg, front) in VGA {
                for (bg, back) in &VGA[..8] {
                    let gap: i32 = (0..3).map(|i| (front[i] - back[i]).pow(2)).sum();
                    for (c, upper, lower) in SHAPES {
                        let mut error = 0;
                        for (target, share) in halves.iter().zip([upper, lower]) {
                            for i in 0..3 {
                                let mixed = (front[i] * share + back[i] * (4 - share)) / 4;
                                error += (target[i] - mixed).pow(2);
                            }
                            // Dots of very different colours look like noise.
                            error += gap * share * (4 - share) / 60;
                        }
                        if error < best.0 {
                            best = (error, (c, fg, *bg));
                        }
                    }
                }
            }
            cells.push(best.1);
        }
    }
    cells
}

pub fn seed(text: &str) -> u32 {
    text.bytes().fold(2_166_136_261, |h, b| (h ^ u32::from(b)).wrapping_mul(16_777_619))
}

/// Colour from hue (0-359), saturation and value (0-1).
pub fn hsv(hue: u32, s: f32, v: f32) -> [u8; 3] {
    let f = |n: f32| {
        let k = (n + hue as f32 / 60.0) % 6.0;
        ((v - v * s * k.min(4.0 - k).clamp(0.0, 1.0)) * 255.0) as u8
    };
    [f(5.0), f(3.0), f(1.0)]
}

/// An invented landscape, different for every title.
pub fn landscape(title: &str, w: u32, h: u32) -> DynamicImage {
    let seed = seed(title);
    let hue = seed % 360;
    let top = hsv((hue + 30) % 360, 0.75, 0.25);
    let horizon = hsv(hue, 0.6, 0.95);
    let (sun_x, sun_y) = ((w / 5 + seed / 7 % (w * 3 / 5)) as f32, h as f32 * 0.38);
    let sun_r = w as f32 * (0.10 + (seed / 11 % 8) as f32 / 100.0);
    let phase = (seed / 13 % 628) as f32 / 100.0;
    let mix = |a: [u8; 3], b: [u8; 3], t: f32| {
        std::array::from_fn::<u8, 3, _>(|i| (a[i] as f32 * (1.0 - t) + b[i] as f32 * t) as u8)
    };
    let ridge = |x: f32, layer: f32| {
        let x = x / w as f32 * (4.0 + layer * 2.0) + phase * (layer + 1.0);
        let wave = x.sin() * 0.5 + (x * 2.3).sin() * 0.3 + (x * 5.1).sin() * 0.12;
        h as f32 * (0.52 + layer * 0.14 - wave * 0.07)
    };
    let img = RgbImage::from_fn(w, h, |x, y| {
        let (fx, fy) = (x as f32, y as f32);
        let mut c = mix(top, horizon, (fy / (h as f32 * 0.6)).min(1.0));
        let d = ((fx - sun_x).powi(2) + (fy - sun_y).powi(2)).sqrt();
        if d < sun_r {
            c = mix(horizon, [255, 250, 230], 0.8);
        } else if d < sun_r * 2.5 {
            c = mix([255, 240, 210], c, ((d - sun_r) / (sun_r * 1.5)).min(1.0) * 0.6 + 0.4);
        }
        for layer in 0..3 {
            if fy > ridge(fx, layer as f32) {
                c = hsv((hue + 200 + layer * 12) % 360, 0.55, 0.42 - layer as f32 * 0.13);
            }
        }
        Rgb(c)
    });
    DynamicImage::ImageRgb8(img)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours() {
        assert_eq!(hsv(0, 1.0, 1.0), [255, 0, 0]);
        assert_eq!(hsv(120, 1.0, 1.0), [0, 255, 0]);
        assert_eq!(hsv(240, 1.0, 1.0), [0, 0, 255]);
    }

    #[test]
    fn fills_the_cells() {
        let img = landscape("Test", 60, 80);
        let Some(Picture::Terminal(p)) = fit(&Canvas::Terminal(Picker::halfblocks()), &img, 10, 6)
        else {
            panic!()
        };
        assert_eq!(p.size(), Size::new(10, 6));
        let Some(Picture::Pixels(p)) = fit(&Canvas::Pixels(8, 16), &img, 10, 6) else { panic!() };
        assert_eq!(p.image.dimensions(), (80, 96));
    }

    #[test]
    fn blocks_use_the_console_palette() {
        let img = RgbImage::from_fn(4, 4, |x, y| {
            Rgb(if x < 2 {
                [170, 0, 0]
            } else if y < 2 {
                [255; 3]
            } else {
                [0, 0, 170]
            })
        });
        let cells = blocks(&img);
        assert_eq!(cells.len(), 2);
        assert_eq!((cells[0].0, cells[0].1), ('█', Color::Red));
        assert_eq!(cells[1], ('▀', Color::White, Color::Blue));
    }
}
