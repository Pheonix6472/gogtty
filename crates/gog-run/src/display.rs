//! Connected monitors, read from sysfs. Needed on a TTY, where no compositor
//! can be asked. gogtty does not look for them on Windows.

#[cfg(unix)]
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// Connector name as gamescope expects it, such as `DP-1`.
    pub name: String,
    /// The monitor's own resolution, which is the best it can show.
    pub width: u32,
    pub height: u32,
    /// Highest refresh rate at that resolution, 0 if unknown.
    pub refresh: u32,
    /// Refresh rate in use right now, 0 if unknown.
    pub current: u32,
    /// Everything the monitor offers, best first.
    pub sizes: Vec<(u32, u32)>,
    /// `vendor:device` of the GPU the monitor is plugged into.
    pub gpu: Option<String>,
    /// Device name such as `card1`.
    pub card: String,
}

impl Output {
    /// Frame rate that games are limited to by default, 0 if unknown. On a
    /// console gogtty picks the mode itself, a desktop has already done so.
    pub fn limit(&self, tty: bool, wanted: u32) -> u32 {
        match (tty, wanted) {
            (true, 0) => self.refresh,
            (true, n) => n,
            (false, _) if self.current > 0 => self.current,
            (false, _) => self.refresh,
        }
    }
}

#[cfg(windows)]
pub fn outputs() -> Vec<Output> {
    Vec::new()
}

#[cfg(unix)]
pub fn outputs() -> Vec<Output> {
    let mut found = read(Path::new("/sys/class/drm"));
    let cards: std::collections::BTreeSet<String> = found.iter().map(|o| o.card.clone()).collect();
    for card in cards {
        // sysfs has no refresh rates, the device itself does.
        if let Err(e) = rates(&card, &mut found) {
            tracing::debug!("{card}: {e}");
        }
    }
    found
}

#[cfg(unix)]
struct Card(std::fs::File);

#[cfg(unix)]
impl std::os::fd::AsFd for Card {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.0.as_fd()
    }
}

#[cfg(unix)]
impl drm::Device for Card {}
#[cfg(unix)]
impl drm::control::Device for Card {}

/// Fill in refresh rates. Only reads what the kernel already knows.
#[cfg(unix)]
fn rates(card: &str, outputs: &mut [Output]) -> std::io::Result<()> {
    use drm::control::{Device, ModeFlags};
    let path = Path::new("/dev/dri").join(card);
    let device = Card(std::fs::File::options().read(true).write(true).open(path)?);
    for handle in device.resource_handles()?.connectors() {
        let info = device.get_connector(*handle, false)?;
        let name = format!("{}-{}", info.interface().as_str(), info.interface_id());
        let Some(out) = outputs.iter_mut().find(|o| o.card == card && o.name == name) else {
            continue;
        };
        out.refresh = info
            .modes()
            .iter()
            .filter(|m| !m.flags().contains(ModeFlags::INTERLACE))
            .filter(|m| (u32::from(m.size().0), u32::from(m.size().1)) == (out.width, out.height))
            .map(drm::control::Mode::vrefresh)
            .max()
            .unwrap_or(0);
        let crtc = info
            .current_encoder()
            .and_then(|e| device.get_encoder(e).ok()?.crtc())
            .and_then(|c| device.get_crtc(c).ok()?.mode());
        out.current = crtc.map_or(0, |m| m.vrefresh());
    }
    Ok(())
}

#[cfg(unix)]
fn read(root: &Path) -> Vec<Output> {
    let text = |p: &Path| std::fs::read_to_string(p).unwrap_or_default().trim().to_owned();
    let mut found: Vec<Output> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let (card, connector) = name.split_once('-')?;
            if text(&e.path().join("status")) != "connected" {
                return None;
            }
            // The first mode is the preferred one.
            let modes = text(&e.path().join("modes"));
            let mut sizes: Vec<(u32, u32)> = Vec::new();
            for line in modes.lines().filter(|l| !l.ends_with('i')) {
                let size = line.split_once('x')?;
                let size = (size.0.parse().ok()?, size.1.parse().ok()?);
                if !sizes.contains(&size) {
                    sizes.push(size);
                }
            }
            let (width, height) = *sizes.first()?;
            sizes.sort_by_key(|(w, h)| std::cmp::Reverse((w * h, *w)));
            let id = |f: &str| {
                let v = text(&root.join(card).join("device").join(f));
                v.strip_prefix("0x").map(str::to_owned)
            };
            Some(Output {
                name: connector.to_owned(),
                width,
                height,
                refresh: 0,
                current: 0,
                sizes,
                card: card.to_owned(),
                gpu: id("vendor").zip(id("device")).map(|(v, d)| format!("{v}:{d}")),
            })
        })
        .collect();
    // Largest first, so the default is the main monitor.
    found.sort_by_key(|o| (std::cmp::Reverse(o.width * o.height), o.name.clone()));
    found
}

/// The configured output if it is connected, otherwise the largest one.
pub fn choose(outputs: &[Output], preferred: &str) -> Option<Output> {
    outputs.iter().find(|o| o.name == preferred).or(outputs.first()).cloned()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn picks_connected_monitors() {
        let dir = tempfile::tempdir().unwrap();
        let add = |name: &str, status: &str, modes: &str| {
            let d = dir.path().join(name);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("status"), status).unwrap();
            std::fs::write(d.join("modes"), modes).unwrap();
        };
        add("card1-HDMI-A-1", "connected\n", "1920x1080\n1920x1080i\n1280x720\n1920x1080\n");
        add("card1-DP-1", "connected\n", "2560x1440\n");
        add("card0-DP-4", "disconnected\n", "");
        add("card0-Writeback-1", "unknown\n", "");
        let dev = dir.path().join("card1/device");
        std::fs::create_dir_all(&dev).unwrap();
        std::fs::write(dev.join("vendor"), "0x10de\n").unwrap();
        std::fs::write(dev.join("device"), "0x2f04\n").unwrap();

        let all = read(dir.path());
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].name, "DP-1");
        assert_eq!(all[0].gpu.as_deref(), Some("10de:2f04"));
        assert_eq!(choose(&all, "HDMI-A-1").unwrap().width, 1920);
        assert_eq!(all[1].sizes, [(1920, 1080), (1280, 720)]);
        assert_eq!(choose(&all, "gone").unwrap().name, "DP-1");
    }
}
