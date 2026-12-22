//! gamescope command lines.

use crate::display::Output;
use crate::session::Session;

#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Connector to use on a TTY. Empty picks the largest monitor.
    pub output: String,
    /// Zero means the highest rate of the monitor.
    pub refresh: u32,
    /// Resolution for the game, scaled to the monitor. `None` is the
    /// monitor's own.
    pub resolution: Option<(u32, u32)>,
    /// Mouse speed in percent, zero changes nothing.
    pub mouse: u32,
    /// Frame rate limit for games that cannot be limited otherwise. Zero is none.
    pub framerate: u32,
    pub adaptive_sync: bool,
    pub mangoapp: bool,
    /// Additional arguments from the settings.
    pub extra: Vec<String>,
}

/// Arguments up to and including `--`.
pub fn args(session: &Session, output: Option<&Output>, opts: &Options) -> Vec<String> {
    let mut a: Vec<String> = Vec::new();
    let mut push = |items: &[&str]| a.extend(items.iter().map(|s| (*s).to_owned()));
    let size = output.map(|o| (o.width.to_string(), o.height.to_string()));
    if session.is_tty() {
        push(&["--backend", "drm"]);
        if let Some(o) = output {
            push(&["-O", &o.name]);
            if let Some(gpu) = &o.gpu {
                push(&["--prefer-vk-device", gpu]);
            }
        }
        if opts.adaptive_sync {
            push(&["--adaptive-sync"]);
        }
    } else {
        push(&["-f"]);
    }
    if let Some((w, h)) = &size {
        push(&["-W", w, "-H", h]);
    }
    let game = opts.resolution.map(|(w, h)| (w.to_string(), h.to_string())).or(size);
    if let Some((w, h)) = &game {
        push(&["-w", w, "-h", h]);
    }
    // Without a rate gamescope takes the monitor's default, often 60 Hz.
    let known = output.map_or(0, |o| if session.is_tty() { o.refresh } else { o.current });
    let refresh = if opts.refresh > 0 { opts.refresh } else { known };
    if refresh > 0 {
        push(&["-r", &refresh.to_string()]);
    }
    if opts.framerate > 0 {
        push(&["--framerate-limit", &opts.framerate.to_string()]);
    }
    if opts.mouse > 0 && opts.mouse != 100 {
        push(&["-s", &format!("{:.2}", f64::from(opts.mouse) / 100.0)]);
    }
    if opts.mangoapp {
        push(&["--mangoapp"]);
    }
    push(&["--force-windows-fullscreen"]);
    a.extend(opts.extra.iter().cloned());
    a.push("--".into());
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tty_and_desktop() {
        let out = Output {
            name: "DP-1".into(),
            width: 2560,
            height: 1440,
            gpu: Some("10de:2f04".into()),
            card: "card1".into(),
            refresh: 165,
            current: 120,
            sizes: vec![(2560, 1440)],
        };
        let opts = Options::default();
        assert_eq!(
            args(&Session::Tty("tty3".into()), Some(&out), &opts).join(" "),
            "--backend drm -O DP-1 --prefer-vk-device 10de:2f04 -W 2560 -H 1440 -w 2560 -h 1440 \
             -r 165 --force-windows-fullscreen --"
        );
        let opts = Options {
            resolution: Some((1280, 720)),
            mouse: 150,
            framerate: 60,
            ..Options::default()
        };
        assert_eq!(
            args(&Session::Desktop, Some(&out), &opts).join(" "),
            "-f -W 2560 -H 1440 -w 1280 -h 720 -r 120 --framerate-limit 60 -s 1.50 \
             --force-windows-fullscreen --"
        );
        assert_eq!(
            args(&Session::Desktop, None, &Options::default()).join(" "),
            "-f --force-windows-fullscreen --"
        );
    }
}
