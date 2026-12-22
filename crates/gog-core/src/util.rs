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
            Component::Normal(c) => out.push(c),
            Component::CurDir => {}
            _ => return Err(Error::UnsafePath(raw.to_owned())),
        }
    }
    if out.as_os_str().is_empty() || raw.contains('\0') {
        return Err(Error::UnsafePath(raw.to_owned()));
    }
    Ok(out)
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
    use std::os::unix::ffi::OsStrExt;
    let existing = path.ancestors().find(|p| p.exists())?;
    let c = std::ffi::CString::new(existing.as_os_str().as_bytes()).ok()?;
    // SAFETY: `c` is a valid C string and `st` is written by the call.
    unsafe {
        let mut st: libc::statvfs = std::mem::zeroed();
        (libc::statvfs(c.as_ptr(), &mut st) == 0).then(|| st.f_bavail as u64 * st.f_frsize as u64)
    }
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

/// Reduce store HTML to plain paragraphs and bullet points.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        push_text(&mut out, &rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('>') else {
            rest = "";
            break;
        };
        let tag = after[..end].trim_start_matches('/').to_ascii_lowercase();
        let closing = after.starts_with('/');
        let name = tag.split([' ', '/']).next().unwrap_or("");
        match name {
            "br" => out.push('\n'),
            "p" | "div" | "ul" | "ol" | "h1" | "h2" | "h3" | "h4" | "h5" | "hr" => {
                out.push_str("\n\n");
            }
            "li" if !closing => out.push_str("\n* "),
            _ => {}
        }
        rest = &after[end + 1..];
        if !closing && (name == "script" || name == "style") {
            let close = format!("</{name}");
            rest = rest.find(&close).map_or("", |i| &rest[i..]);
        }
    }
    push_text(&mut out, rest);

    let mut text = String::new();
    let mut blank = 0;
    for line in out.lines().map(str::trim) {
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
    text
}

fn push_text(out: &mut String, raw: &str) {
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
    for c in decoded.chars() {
        let c = if c.is_whitespace() { ' ' } else { c };
        if c == ' ' && out.ends_with([' ', '\n']) {
            continue;
        }
        if !c.is_control() {
            out.push(c);
        }
    }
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
        assert_eq!(html_to_text(html), "Hello world & you\n\n* one\n* two!\n\na & b");
        assert_eq!(html_to_text("a\u{1b}[31mb"), "a[31mb");
    }

    #[test]
    fn sizes() {
        assert_eq!(human_size(999), "999 B");
        assert_eq!(human_size(95_363_792_896), "95.4 GB");
        assert_eq!(human_duration(3725), "1h 02m");
    }
}
