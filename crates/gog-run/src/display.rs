//! Connected monitors, read from sysfs. Needed on a TTY, where no compositor
//! can be asked.

use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// Connector name as gamescope expects it, such as `DP-1`.
    pub name: String,
    pub width: u32,
    pub height: u32,
    /// `vendor:device` of the GPU the monitor is plugged into.
    pub gpu: Option<String>,
}

pub fn outputs() -> Vec<Output> {
    read(Path::new("/sys/class/drm"))
}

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
            let (w, h) = modes.lines().next()?.split_once('x')?;
            let id = |f: &str| {
                let v = text(&root.join(card).join("device").join(f));
                v.strip_prefix("0x").map(str::to_owned)
            };
            Some(Output {
                name: connector.to_owned(),
                width: w.parse().ok()?,
                height: h.trim_end_matches('i').parse().ok()?,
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

#[cfg(test)]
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
        add("card1-HDMI-A-1", "connected\n", "1920x1080\n1280x720\n");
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
        assert_eq!(choose(&all, "gone").unwrap().name, "DP-1");
    }
}
