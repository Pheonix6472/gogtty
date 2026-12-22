//! gamescope command lines.

use crate::display::Output;
use crate::session::Session;

#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Connector to use on a TTY. Empty picks the largest monitor.
    pub output: String,
    /// Zero leaves the choice to gamescope.
    pub refresh: u32,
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
        push(&["-W", w, "-H", h, "-w", w, "-h", h]);
    }
    if opts.refresh > 0 {
        push(&["-r", &opts.refresh.to_string()]);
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
        };
        let opts = Options { refresh: 165, ..Options::default() };
        assert_eq!(
            args(&Session::Tty("tty3".into()), Some(&out), &opts).join(" "),
            "--backend drm -O DP-1 --prefer-vk-device 10de:2f04 -W 2560 -H 1440 -w 2560 -h 1440 \
             -r 165 --force-windows-fullscreen --"
        );
        assert_eq!(
            args(&Session::Desktop, None, &Options::default()).join(" "),
            "-f --force-windows-fullscreen --"
        );
    }
}
