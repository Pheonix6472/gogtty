//! Pictures: scaling and encoding for the terminal, and generated artwork for
//! the demo mode.

use image::{DynamicImage, Rgb, RgbImage, imageops::FilterType};
use ratatui::layout::Size;
use ratatui_image::Resize;
use ratatui_image::picker::Picker;
use ratatui_image::protocol::Protocol;

/// Decode a picture and fill `width` x `height` cells with it.
pub async fn encode(picker: Picker, data: Vec<u8>, width: u16, height: u16) -> Option<Protocol> {
    let work = move || {
        let mut reader =
            image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format().ok()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(8000);
        limits.max_image_height = Some(8000);
        reader.limits(limits);
        fit(&picker, &reader.decode().ok()?, width, height)
    };
    tokio::task::spawn_blocking(work).await.ok().flatten()
}

pub fn fit(picker: &Picker, image: &DynamicImage, width: u16, height: u16) -> Option<Protocol> {
    let font = picker.font_size();
    let (w, h) = (
        u32::from(width) * u32::from(font.width.max(1)),
        u32::from(height) * u32::from(font.height.max(1)),
    );
    let filled = image.resize_to_fill(w.max(1), h.max(1), FilterType::Triangle);
    picker.new_protocol(filled, Size::new(width, height), Resize::Fit(None)).ok()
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
        let picker = Picker::halfblocks();
        let img = landscape("Test", 60, 80);
        assert_eq!(fit(&picker, &img, 10, 6).unwrap().size(), Size::new(10, 6));
    }
}
