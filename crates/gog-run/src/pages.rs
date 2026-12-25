//! What the windows for GOG's pages have in common, on Linux and on Windows.

use std::path::{Path, PathBuf};
use std::time::Duration;

pub const USAGE: &str =
    "usage: gogtty-browser --data DIR [--login FILE] [--then URL] [--session FILE] https://…";

pub const WEBSITE: &str = "https://www.gog.com/";
/// Cookie of www.gog.com that only signed-in visitors have.
pub const SESSION: &str = "gog-al";
/// How often to look for it.
pub const LOOK: Duration = Duration::from_millis(400);
/// Looks at a finished page of www.gog.com before giving up on it, 4 seconds.
pub const PATIENCE: u32 = 10;

pub struct Args {
    pub data: PathBuf,
    pub login: Option<PathBuf>,
    /// What to do once the user is signed in on www.gog.com.
    pub then: Option<Then>,
    pub url: String,
}

#[derive(Clone)]
pub enum Then {
    Open(String),
    /// Write the cookies of www.gog.com to this file and end the program.
    HandOver(PathBuf),
}

impl Args {
    pub fn parse(mut args: impl Iterator<Item = String>) -> Option<Self> {
        let (mut data, mut login, mut then, mut url) = (None, None, None, None);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--data" => data = Some(args.next()?.into()),
                "--login" => login = Some(args.next()?.into()),
                "--then" => then = Some(Then::Open(args.next()?)),
                "--session" => then = Some(Then::HandOver(args.next()?.into())),
                _ => url = Some(arg),
            }
        }
        let url: String = url?;
        let secure = |u: &String| u.starts_with("https://");
        let next = match &then {
            Some(Then::Open(url)) => secure(url),
            _ => true,
        };
        (secure(&url) && next).then_some(())?;
        Some(Self { data: data?, login, then, url })
    }

    pub fn title(&self) -> &'static str {
        let signs_in = self.login.is_some() || matches!(self.then, Some(Then::HandOver(_)));
        if signs_in { "gogtty: sign in" } else { "gogtty: GOG store" }
    }
}

/// Host to display, for secure addresses only.
pub fn host(uri: &str) -> Option<&str> {
    let rest = uri.strip_prefix("https://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    Some(authority.rsplit('@').next().unwrap_or(authority))
}

fn is_gog(host: &str) -> bool {
    host == "gog.com" || host.ends_with(".gog.com")
}

/// Shows the user where they are typing. `by_hand` asks them to sign in there.
pub fn address(uri: &str, by_hand: bool) -> String {
    match host(uri) {
        Some(h @ "www.gog.com") if by_hand => format!("🔒 {h}  (please sign in on this page)"),
        Some(h) if is_gog(h) => format!("🔒 {h}"),
        Some(h) => format!("🔒 {h}  (not a GOG page, opened from there)"),
        None => "Loading…".into(),
    }
}

/// Whether a page may be opened at all.
pub fn allowed(uri: &str) -> bool {
    ["https://", "about:", "blob:", "data:"].iter().any(|s| uri.starts_with(s))
}

/// Give the code to gogtty if `uri` is the end of the login.
pub fn hand_over_login(uri: &str, file: Option<&Path>) -> bool {
    let Some((file, code)) = file.zip(gog_core::auth::code_from_redirect(uri)) else {
        return false;
    };
    if gog_core::paths::write_private(file, code.as_bytes()).is_err() {
        eprintln!("cannot hand the login over to gogtty");
    }
    true
}

/// Name and value of a cookie.
pub type Pair = (String, String);

/// Give the cookies to gogtty, as the value of a `Cookie` header.
pub fn hand_over(cookies: &[Pair], file: &Path) {
    let pairs: Vec<_> = cookies.iter().map(|(name, value)| format!("{name}={value}")).collect();
    if gog_core::paths::write_private(file, pairs.join("; ").as_bytes()).is_err() {
        eprintln!("cannot hand the session over to gogtty");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments() {
        let parse = |a: &[&str]| Args::parse(a.iter().map(|s| (*s).to_owned()));
        let args = parse(&["--data", "d", "--session", "f", "https://a"]).unwrap();
        assert!(args.url == "https://a" && args.title() == "gogtty: sign in");
        assert!(parse(&["--data", "d", "--then", "https://b", "https://a"]).is_some());
        for bad in [
            &["--data", "d", "http://a"][..],
            &["--data", "d", "--then", "http://b", "https://a"],
            &["--data", "d"],
            &["https://a"],
        ] {
            assert!(parse(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn addresses_show_the_real_host() {
        assert_eq!(address("https://login.gog.com/x", false), "🔒 login.gog.com");
        assert!(address("https://www.gog.com@evil.test/", false).starts_with("🔒 evil.test  (not"));
        assert!(address("https://notgog.com", false).contains("not a GOG page"));
        assert!(address("https://www.gog.com/", true).contains("please sign in"));
        assert!(allowed("https://a") && !allowed("http://a") && !allowed("file:///etc"));
    }
}
