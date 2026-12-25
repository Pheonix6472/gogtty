use std::path::{Component, Path, PathBuf};

use crate::error::{Error, Result};

/// `12.3 GB`, decimal units like the GOG store uses.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    match unit {
        0 => format!("{bytes} B"),
        1 | 2 => format!("{value:.0} {}", UNITS[unit]),
        _ => format!("{value:.1} {}", UNITS[unit]),
    }
}

pub fn human_duration(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m {:02}s", secs / 60, secs % 60),
        _ => format!("{}h {:02}m", secs / 3600, secs % 3600 / 60),
    }
}

/// Turn a path from a manifest into a relative path that stays below its root.
pub fn safe_relative(raw: &str) -> Result<PathBuf> {
    let unified = raw.replace('\\', "/");
    let mut out = PathBuf::new();
    for comp in Path::new(unified.trim_start_matches('/')).components() {
        match comp {
            Component::Normal(c) if !cfg!(windows) || c.to_str().is_some_and(windows_name) => {
                out.push(c);
            }
            Component::CurDir => {}
            _ => return Err(Error::UnsafePath(raw.to_owned())),
        }
    }
    if out.as_os_str().is_empty() || raw.contains('\0') {
        return Err(Error::UnsafePath(raw.to_owned()));
    }
    Ok(out)
}

/// Whether Windows takes this for the name of one file. A colon leads to another
/// drive or a hidden stream, devices have names of their own, and dots and
/// spaces at the end are dropped.
fn windows_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let device = match stem.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" => true,
        s => s
            .strip_prefix("COM")
            .or(s.strip_prefix("LPT"))
            .is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit()),
    };
    !device
        && !name.ends_with(['.', ' '])
        && !name.contains(|c: char| c.is_control() || r#"<>:"|?*"#.contains(c))
}

/// Join `rel` to `root`, reusing existing entries that differ only in case.
///
/// Windows builds mix spellings of the same directory between files.
pub fn resolve_case(root: &Path, rel: &Path) -> PathBuf {
    let mut current = root.to_path_buf();
    for comp in rel.components() {
        let name = comp.as_os_str();
        let exact = current.join(name);
        if exact.symlink_metadata().is_ok() {
            current = exact;
            continue;
        }
        let wanted = name.to_string_lossy().to_lowercase();
        let found = std::fs::read_dir(&current).ok().and_then(|dir| {
            dir.flatten()
                .find(|e| e.file_name().to_string_lossy().to_lowercase() == wanted)
                .map(|e| e.path())
        });
        current = found.unwrap_or(exact);
    }
    current
}

/// Bytes available to the user on the file system that holds `path`.
pub fn free_space(path: &Path) -> Option<u64> {
    crate::system::free_space(path.ancestors().find(|p| p.exists())?)
}

pub fn hex(bytes: impl AsRef<[u8]>) -> String {
    use std::fmt::Write;
    bytes.as_ref().iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

pub fn md5_hex(data: &[u8]) -> String {
    use md5::{Digest, Md5};
    hex(Md5::digest(data))
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Marks around link text in [`RichText`]. They come from a private Unicode
/// range and are removed from remote text, so only `rich_text` produces them.
pub const LINK_START: char = '\u{E000}';
pub const LINK_END: char = '\u{E001}';

/// Paragraphs and bullet points. The n-th marked passage belongs to `links[n]`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RichText {
    pub text: String,
    pub links: Vec<String>,
}

impl RichText {
    /// The text without the marks of its links.
    pub fn plain(&self) -> String {
        self.text.replace([LINK_START, LINK_END], "")
    }
}

/// Reduce store HTML to text and links.
pub fn rich_text(html: &str) -> RichText {
    let mut out = Writer::default();
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        out.push(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('>') else {
            rest = "";
            break;
        };
        let raw = &after[..end];
        let closing = raw.starts_with('/');
        let tag = raw.trim_start_matches('/').to_ascii_lowercase();
        let name = tag.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
        match name {
            "br" => out.text.push('\n'),
            "p" | "div" | "ul" | "ol" | "h1" | "h2" | "h3" | "h4" | "h5" | "hr" => {
                out.text.push_str("\n\n");
            }
            "li" if !closing => out.text.push_str("\n* "),
            "a" => {
                out.close_link();
                if !closing {
                    out.waiting = href(raw).and_then(|h| absolute_link(&h));
                }
            }
            _ => {}
        }
        rest = &after[end + 1..];
        if !closing && (name == "script" || name == "style") {
            let close = format!("</{name}");
            rest = rest.find(&close).map_or("", |i| &rest[i..]);
        }
    }
    out.push(rest);
    out.close_link();

    let mut text = String::new();
    let mut blank = 0;
    for line in out.text.lines().map(str::trim) {
        if line.is_empty() || line == "*" {
            blank += 1;
            continue;
        }
        if !text.is_empty() {
            text.push_str(if blank > 0 { "\n\n" } else { "\n" });
        }
        blank = 0;
        text.push_str(line);
    }
    RichText { text, links: out.links }
}

#[derive(Default)]
struct Writer {
    text: String,
    links: Vec<String>,
    /// A link whose text has not started yet.
    waiting: Option<String>,
    open: bool,
}

impl Writer {
    fn push(&mut self, raw: &str) {
        for c in decode(raw).chars() {
            let c = if c.is_whitespace() { ' ' } else { c };
            if c == ' ' && self.text.ends_with([' ', '\n']) {
                continue;
            }
            if c.is_control() || matches!(c, LINK_START | LINK_END) {
                continue;
            }
            if c != ' '
                && let Some(url) = self.waiting.take()
            {
                self.text.push(LINK_START);
                self.links.push(url);
                self.open = true;
            }
            self.text.push(c);
        }
    }

    fn close_link(&mut self) {
        // A link around a picture gets a name of its own.
        if let Some(url) = &self.waiting {
            let label = link_label(url);
            self.push(&label);
        }
        if std::mem::take(&mut self.open) {
            let end = self.text.trim_end().len();
            self.text.insert(end, LINK_END);
        }
    }
}

/// The address in the inside of an `a` tag.
fn href(tag: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let at = lower
        .match_indices("href")
        .map(|(i, _)| i)
        .find(|i| lower[..*i].ends_with(|c: char| c.is_whitespace() || c == '"' || c == '\''))?;
    let value = tag[at + 4..].trim_start().strip_prefix('=')?.trim_start();
    let raw = match value.chars().next()? {
        q @ ('"' | '\'') => value[1..].split(q).next()?,
        _ => value.split_whitespace().next()?,
    };
    Some(decode(raw.trim()))
}

/// Complete secure address of a link on GOG's website.
pub(crate) fn absolute_link(href: &str) -> Option<String> {
    if href.is_empty() || href.starts_with('#') {
        return None;
    }
    let base = reqwest::Url::parse("https://www.gog.com/").ok()?;
    let mut url = base.join(href).ok()?;
    if url.scheme() == "http" {
        url.set_scheme("https").ok()?;
    }
    (url.scheme() == "https" && url.host_str().is_some()).then(|| url.to_string())
}

/// Slug of a game if the address is its page in the store.
pub fn game_slug(url: &str) -> Option<String> {
    let url = reqwest::Url::parse(url).ok()?;
    if url.scheme() != "https" || !matches!(url.host_str(), Some("gog.com" | "www.gog.com")) {
        return None;
    }
    let mut parts = url.path_segments()?.filter(|p| !p.is_empty());
    let mut first = parts.next()?;
    let language = first.len() == 2 || first.as_bytes().get(2) == Some(&b'-');
    if first != "game" && language {
        // A language such as `en` or `pt-BR`.
        first = parts.next()?;
    }
    let slug = parts.next().filter(|_| first == "game")?;
    let valid = slug.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b));
    valid.then(|| slug.to_owned())
}

fn link_label(url: &str) -> String {
    match game_slug(url) {
        Some(slug) => {
            let words = slug.split(['_', '-']).filter(|w| !w.is_empty());
            let words = words.map(|w| w[..1].to_uppercase() + &w[1..]).collect::<Vec<_>>();
            format!("Open {}", words.join(" "))
        }
        None => {
            let host = url.strip_prefix("https://").unwrap_or(url);
            format!("Open {}", host.split('/').next().unwrap_or(host))
        }
    }
}

fn decode(raw: &str) -> String {
    let mut decoded = String::new();
    let mut rest = raw;
    while let Some(i) = rest.find('&') {
        decoded.push_str(&rest[..i]);
        rest = &rest[i..];
        let entity = rest
            .find(';')
            .filter(|e| *e <= 10)
            .and_then(|e| decode_entity(&rest[1..e]).map(|c| (c, e + 1)));
        if let Some((c, len)) = entity {
            decoded.push(c);
            rest = &rest[len..];
        } else {
            decoded.push('&');
            rest = &rest[1..];
        }
    }
    decoded.push_str(rest);
    decoded
}

fn decode_entity(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" | "rsquo" | "lsquo" => '\'',
        "nbsp" => ' ',
        "ndash" => '–',
        "mdash" => '—',
        "hellip" => '…',
        "bull" => '•',
        "reg" => '®',
        "trade" => '™',
        "copy" => '©',
        _ => {
            let num = name.strip_prefix('#')?;
            let code = match num.strip_prefix(['x', 'X']) {
                Some(h) => u32::from_str_radix(h, 16).ok()?,
                None => num.parse().ok()?,
            };
            char::from_u32(code)?
        }
    })
}

/// Remove control characters so remote text cannot drive the terminal.
pub fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_cannot_escape() {
        assert_eq!(safe_relative("\\Data\\a.pak").unwrap(), Path::new("Data/a.pak"));
        assert_eq!(safe_relative("/x/./y").unwrap(), Path::new("x/y"));
        for bad in ["../x", "a/../../b", "a\\..\\b", "", "/", "a\0b"] {
            assert!(safe_relative(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn names_on_windows() {
        for good in ["a.pak", ".cfg", "Read me.txt", "console.txt", "com10", "LPT", "Größe"] {
            assert!(windows_name(good), "{good:?}");
        }
        for bad in ["C:x", "a:b", "nul", "Aux.txt", "com1 .log", "lpt9", "a.", "a ", "..", "a?"] {
            assert!(!windows_name(bad), "{bad:?}");
        }
        #[cfg(windows)]
        for bad in ["C:/x", "a/C:b", "a/nul", "a/.. /b"] {
            assert!(safe_relative(bad).is_err(), "{bad:?}");
        }
    }

    // Windows itself does not tell spellings apart.
    #[cfg(unix)]
    #[test]
    fn case_is_reused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Data/Maps")).unwrap();
        assert_eq!(
            resolve_case(dir.path(), Path::new("data/maps/New.bin")),
            dir.path().join("Data/Maps/New.bin")
        );
    }

    #[test]
    fn html_becomes_text() {
        let html = "<p>Hello&nbsp;<b>world</b> &amp; you</p><script>x<1</script>\
                    <ul><li>one</li><li>two&#33;</li></ul>a & b";
        assert_eq!(rich_text(html).text, "Hello world & you\n\n* one\n* two!\n\na & b");
        assert_eq!(rich_text("a\u{1b}[31mb\u{E000}").text, "a[31mb");
    }

    #[test]
    fn links_survive() {
        let html = "The demo is <a class=\"x\" HREF=\"/en/game/some_demo?a=1&amp;b=2\"> <b>here</b> \
                    </a>. <a href='http://example.com/x'><img src=\"y\"></a><a href=\"#top\">up</a>\
                    <a href=\"javascript:alert(1)\">js</a><a href=//www.gog.com/game/big_game></a>";
        let r = rich_text(html);
        assert_eq!(
            r.text.replace(LINK_START, "[").replace(LINK_END, "]"),
            "The demo is [here] . [Open example.com]upjs[Open Big Game]"
        );
        assert_eq!(
            r.links,
            [
                "https://www.gog.com/en/game/some_demo?a=1&b=2",
                "https://example.com/x",
                "https://www.gog.com/game/big_game"
            ]
        );
    }

    #[test]
    fn store_addresses() {
        let slug = |u: &str| game_slug(u);
        assert_eq!(slug("https://www.gog.com/game/a_b").as_deref(), Some("a_b"));
        assert_eq!(slug("https://www.gog.com/pt-BR/game/a_b#x").as_deref(), Some("a_b"));
        for bad in [
            "https://www.gog.com/en/games",
            "https://www.gog.com/forum/game/x",
            "https://gog.com.evil.test/game/x",
            "https://www.gog.com/en/game/a%20b",
        ] {
            assert_eq!(slug(bad), None, "{bad}");
        }
    }

    #[test]
    fn sizes() {
        assert_eq!(human_size(999), "999 B");
        assert_eq!(human_size(95_363_792_896), "95.4 GB");
        assert_eq!(human_duration(3725), "1h 02m");
    }
}
