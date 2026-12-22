//! Pictures on the Linux console. The console draws its text into the kernel's
//! framebuffer, and members of the `video` group can put pixels next to it.

use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileExt;

use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use crate::vt;

const FBIOGET_VSCREENINFO: libc::Ioctl = 0x4600;
const FBIOGET_FSCREENINFO: libc::Ioctl = 0x4602;
const FBIOGET_CON2FBMAP: libc::Ioctl = 0x460F;
const VISUAL_TRUECOLOR: u32 = 2;
const ACTIVE: &str = "/sys/class/tty/tty0/active";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Format {
    /// Bytes per pixel, 2 or 4.
    bytes: usize,
    /// Shift and width in bits for red, green and blue.
    channels: [(u32, u32); 3],
}

impl Format {
    fn new(bits: u32, channels: [(u32, u32); 3]) -> Option<Self> {
        let fits = |(shift, len): (u32, u32)| (1..=8).contains(&len) && shift + len <= bits;
        (matches!(bits, 16 | 32) && channels.into_iter().all(fits))
            .then_some(Self { bytes: bits as usize / 8, channels })
    }

    fn put(&self, rgb: [u8; 3], out: &mut Vec<u8>) {
        let mut v = 0u32;
        for (c, (shift, len)) in rgb.into_iter().zip(self.channels) {
            v |= (u32::from(c) >> (8 - len)) << shift;
        }
        out.extend_from_slice(&v.to_le_bytes()[..self.bytes]);
    }
}

pub struct Framebuffer {
    file: File,
    tty: String,
    pub width: u32,
    pub height: u32,
    stride: u64,
    format: Format,
    /// An ordinary file in tests.
    fake: bool,
}

fn ioctl<const N: usize>(file: &File, request: libc::Ioctl, data: &mut [u32; N]) -> Option<()> {
    // SAFETY: the callers pass buffers at least as large as the kernel's
    // structures: 160 bytes for the screen, 80 for the fixed data, 8 for the map.
    (unsafe { libc::ioctl(file.as_raw_fd(), request, data.as_mut_ptr()) } == 0).then_some(())
}

impl Framebuffer {
    /// The framebuffer behind the console `tty`. `None` if there is none, if
    /// it may not be written or if it has an unusual format.
    pub fn open(tty: &str) -> Option<Self> {
        #[cfg(debug_assertions)]
        if let Ok(path) = std::env::var("GOGTTY_TEST_FRAMEBUFFER") {
            let file = File::options().write(true).open(path).ok()?;
            let format = Format::new(32, [(16, 8), (8, 8), (0, 8)])?;
            let (width, height) = (960, 640);
            let stride = u64::from(width) * 4;
            return Some(Self { file, tty: tty.into(), width, height, stride, format, fake: true });
        }
        // Rotated consoles would need rotated pictures.
        let rotate = std::fs::read_to_string("/sys/class/graphics/fbcon/rotate").ok()?;
        if rotate.trim() != "0" {
            return None;
        }
        let open = |n: u32| File::options().read(true).write(true).open(format!("/dev/fb{n}")).ok();
        let mut file = open(0)?;
        let mut map = [tty.strip_prefix("tty")?.parse().ok()?, 0u32];
        ioctl(&file, FBIOGET_CON2FBMAP, &mut map)?;
        if map[1] != 0 {
            file = open(map[1])?;
        }
        let mut var = [0u32; 40];
        ioctl(&file, FBIOGET_VSCREENINFO, &mut var)?;
        let mut fix = [0u32; 20];
        ioctl(&file, FBIOGET_FSCREENINFO, &mut fix)?;
        // Offsets of the 64-bit layout: 16 bytes name, 8 bytes address, length,
        // type, type_aux, visual, three steps and the line length.
        if fix[9] != VISUAL_TRUECOLOR {
            return None;
        }
        let format =
            Format::new(var[6], [(var[8], var[9]), (var[11], var[12]), (var[14], var[15])])?;
        let (width, height, stride) = (var[0], var[1], u64::from(fix[12]));
        if width == 0 || height == 0 || stride < u64::from(width) * format.bytes as u64 {
            return None;
        }
        Some(Self { file, tty: tty.into(), width, height, stride, format, fake: false })
    }

    /// Whether our console is the one on the screen.
    pub fn visible(&self) -> bool {
        self.fake || vt::active().as_deref() == Some(&self.tty)
    }

    /// Where the visible part starts. The console may scroll by moving it.
    pub fn origin(&self) -> (u32, u32) {
        let mut var = [0u32; 40];
        if self.fake || ioctl(&self.file, FBIOGET_VSCREENINFO, &mut var).is_none() {
            return (0, 0);
        }
        (var[4], var[5])
    }

    /// Write one row of pixels. Everything outside the screen is left out.
    pub fn row(
        &self,
        origin: (u32, u32),
        x: u32,
        y: u32,
        pixels: impl Iterator<Item = [u8; 3]>,
        buffer: &mut Vec<u8>,
    ) -> std::io::Result<()> {
        if y >= self.height || x >= self.width {
            return Ok(());
        }
        buffer.clear();
        for rgb in pixels.take((self.width - x) as usize) {
            self.format.put(rgb, buffer);
        }
        let column = u64::from(x + origin.0) * self.format.bytes as u64;
        self.file.write_all_at(buffer, u64::from(y + origin.1) * self.stride + column)
    }
}

/// Reports every time the console `tty` comes back to the screen. The kernel
/// draws only the text again, not the pictures.
pub fn watch(tty: &str) -> UnboundedReceiver<()> {
    let (tx, rx) = unbounded_channel();
    let tty = tty.to_owned();
    std::thread::spawn(move || {
        let Ok(file) = File::open(ACTIVE) else { return };
        let mut name = [0u8; 32];
        let mut before = true;
        loop {
            let Ok(len) = file.read_at(&mut name, 0) else { return };
            let ours = String::from_utf8_lossy(&name[..len]).trim() == tty;
            if ours && !before {
                // The text is drawn around the time of the notification.
                std::thread::sleep(std::time::Duration::from_millis(80));
                if tx.send(()).is_err() {
                    return;
                }
            }
            before = ours;
            let mut poll = libc::pollfd {
                fd: file.as_raw_fd(),
                events: libc::POLLPRI | libc::POLLERR,
                revents: 0,
            };
            // SAFETY: one valid descriptor, waits until the console changes.
            if unsafe { libc::poll(&mut poll, 1, -1) } < 0 {
                return;
            }
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_formats() {
        let mut out = Vec::new();
        Format::new(32, [(16, 8), (8, 8), (0, 8)]).unwrap().put([1, 2, 3], &mut out);
        Format::new(16, [(11, 5), (5, 6), (0, 5)]).unwrap().put([255, 0, 255], &mut out);
        assert_eq!(out, [3, 2, 1, 0, 0x1f, 0xf8]);
        assert_eq!(Format::new(8, [(0, 3), (3, 3), (6, 2)]), None);
        assert_eq!(Format::new(32, [(20, 10), (10, 10), (0, 10)]), None);
    }
}
