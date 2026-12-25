//! Where gogtty is running.

#[cfg(unix)]
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Session {
    /// A Wayland or X11 session is available.
    Desktop,
    /// A virtual console such as `tty3`. gamescope drives the screen.
    Tty(String),
    /// Neither, for example over SSH. Programs with a window cannot start.
    Remote,
}

impl Session {
    #[cfg(windows)]
    pub fn detect() -> Self {
        // Windows opened from a remote shell would be invisible.
        if std::env::var_os("SSH_CONNECTION").is_some() { Self::Remote } else { Self::Desktop }
    }

    #[cfg(unix)]
    pub fn detect() -> Self {
        // Lets tests walk through the console path in a pseudo-terminal.
        #[cfg(debug_assertions)]
        if let Ok(tty) = std::env::var("GOGTTY_TEST_CONSOLE") {
            return Self::Tty(tty);
        }
        let set = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
        let tty = std::fs::read_link("/proc/self/fd/0").ok();
        Self::from_facts(set("WAYLAND_DISPLAY") || set("DISPLAY"), tty.as_deref())
    }

    #[cfg(unix)]
    fn from_facts(display: bool, stdin: Option<&Path>) -> Self {
        if display {
            return Self::Desktop;
        }
        let name = stdin.and_then(|p| p.strip_prefix("/dev").ok()).and_then(Path::to_str);
        match name {
            Some(n)
                if n.strip_prefix("tty")
                    .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit())) =>
            {
                Self::Tty(n.to_owned())
            }
            _ => Self::Remote,
        }
    }

    pub fn is_tty(&self) -> bool {
        matches!(self, Self::Tty(_))
    }

    pub fn label(&self) -> String {
        match self {
            Self::Desktop => "Desktop session".into(),
            Self::Tty(n) => format!("Console {n}, games run in gamescope"),
            Self::Remote => "No screen available".into(),
        }
    }
}

/// Find a program in `PATH`.
#[cfg(windows)]
pub fn which(name: &str) -> Option<std::path::PathBuf> {
    let endings: &[&str] =
        if name.contains('.') { &[""] } else { &[".com", ".exe", ".bat", ".cmd"] };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .flat_map(|d| endings.iter().map(move |e| d.join(format!("{name}{e}"))))
        .find(|p| p.is_file())
}

/// Find a program in `PATH`.
#[cfg(unix)]
pub fn which(name: &str) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(name))
        .find(|p| p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn programs_have_endings() {
        assert!(which("cmd").is_some_and(|p| p.ends_with("cmd.exe")));
        assert!(which("cmd.exe").is_some() && which("no-such-program").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn detection() {
        let tty = Some(Path::new("/dev/tty3"));
        assert_eq!(Session::from_facts(false, tty), Session::Tty("tty3".into()));
        assert_eq!(Session::from_facts(true, tty), Session::Desktop);
        assert_eq!(Session::from_facts(false, Some(Path::new("/dev/pts/1"))), Session::Remote);
        assert_eq!(Session::from_facts(false, Some(Path::new("/dev/tty"))), Session::Remote);
        assert_eq!(Session::from_facts(false, None), Session::Remote);
    }
}
