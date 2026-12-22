//! Hands a login from a phone over to gogtty.
//!
//! GOG always returns to a page of its own after the sign-in, and no other
//! page may read that address. So the phone gets a small page from gogtty that
//! leads to GOG and takes the address back. It is served only while the dialog
//! is open, only on the home network, only under a random path, and it never
//! gets to see a password.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, Form, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

/// The page disappears after this time, even if the dialog stays open.
pub const OPEN_FOR: Duration = Duration::from_secs(15 * 60);

/// A code from GOG, to be answered with the outcome.
pub type Code = (String, oneshot::Sender<bool>);

pub struct Phone {
    pub url: String,
    pub codes: mpsc::Receiver<Code>,
    stop: CancellationToken,
}

impl Drop for Phone {
    fn drop(&mut self) {
        // Answers that are on their way are still delivered.
        self.stop.cancel();
    }
}

#[derive(Clone)]
struct Shared {
    host: String,
    codes: mpsc::Sender<Code>,
}

/// Address of this computer in the home network: private, and on a real
/// network card instead of a VPN or a container bridge.
fn home_address() -> Option<Ipv4Addr> {
    #[cfg(debug_assertions)]
    if std::env::var_os("GOGTTY_TEST_SERVER").is_some() {
        return Some(Ipv4Addr::LOCALHOST);
    }
    let mut found = None;
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: the list comes from the system, is only read and freed once.
    // Addresses are checked for null and for their family before the cast.
    unsafe {
        if libc::getifaddrs(&mut list) != 0 {
            return None;
        }
        let mut next = list;
        while let Some(i) = next.as_ref() {
            next = i.ifa_next;
            let running = i.ifa_flags & libc::IFF_RUNNING as u32 != 0;
            if !running
                || i.ifa_addr.is_null()
                || i32::from((*i.ifa_addr).sa_family) != libc::AF_INET
            {
                continue;
            }
            let raw = i.ifa_addr.cast::<libc::sockaddr_in>().read_unaligned();
            let ip = Ipv4Addr::from(u32::from_be(raw.sin_addr.s_addr));
            let name = std::ffi::CStr::from_ptr(i.ifa_name).to_string_lossy();
            let card = std::path::Path::new("/sys/class/net").join(&*name).join("device");
            if ip.is_private() && card.exists() {
                found = Some(ip);
                break;
            }
        }
        libc::freeifaddrs(list);
    }
    found
}

/// Easy to type, and far too many to guess in the time the page exists.
fn random_path() -> std::io::Result<String> {
    use std::io::Read;
    const LETTERS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let mut bytes = [0u8; 12];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| char::from(LETTERS[usize::from(b % 32)])).collect())
}

/// Start the page. `Ok(None)` if this computer is in no home network.
pub async fn open() -> std::io::Result<Option<Phone>> {
    let Some(ip) = home_address() else { return Ok(None) };
    let listener = tokio::net::TcpListener::bind(SocketAddr::new(IpAddr::V4(ip), 0)).await?;
    let host = listener.local_addr()?.to_string();
    let path = random_path()?;
    let (tx, codes) = mpsc::channel(1);
    let app = axum::Router::new()
        .route(&format!("/{path}"), get(form).post(receive))
        .layer(DefaultBodyLimit::max(4096))
        .with_state(Shared { host: host.clone(), codes: tx });
    let stop = CancellationToken::new();
    let stopped = stop.clone().cancelled_owned();
    tokio::spawn(async move {
        let server = axum::serve(listener, app).with_graceful_shutdown(stopped);
        if let Err(e) = server.await {
            tracing::warn!("phone page: {e}");
        }
    });
    Ok(Some(Phone { url: format!("http://{host}/{path}"), codes, stop }))
}

/// Refuse requests that reached us under another name.
fn right_host(shared: &Shared, headers: &HeaderMap) -> bool {
    headers.get(header::HOST).is_some_and(|h| h.as_bytes() == shared.host.as_bytes())
}

async fn form(State(shared): State<Shared>, headers: HeaderMap) -> Response {
    if !right_host(&shared, &headers) {
        return StatusCode::NOT_FOUND.into_response();
    }
    page(StatusCode::OK, "", true)
}

#[derive(serde::Deserialize)]
struct Answer {
    address: String,
}

async fn receive(
    State(shared): State<Shared>,
    headers: HeaderMap,
    Form(answer): Form<Answer>,
) -> Response {
    if !right_host(&shared, &headers) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(code) = gog_core::auth::code_from_redirect(answer.address.trim()) else {
        let text = "This is not the address of the page after signing in. It starts with \
                    https://embed.gog.com/on_login_success";
        return page(StatusCode::BAD_REQUEST, text, true);
    };
    let (tx, rx) = oneshot::channel();
    if shared.codes.send((code, tx)).await.is_err() {
        return page(StatusCode::GONE, "gogtty no longer waits for a sign-in.", false);
    }
    match rx.await {
        Ok(true) => {
            page(StatusCode::OK, "Done. gogtty is signed in, you can close this page.", false)
        }
        _ => {
            let text = "GOG did not accept this sign-in. The address only works once and for a \
                        short time, please sign in again.";
            page(StatusCode::BAD_GATEWAY, text, true)
        }
    }
}

/// `message` is always one of our own texts, never something from a request.
fn page(status: StatusCode, message: &str, form: bool) -> Response {
    let message =
        if message.is_empty() { String::new() } else { format!("<p class=\"note\">{message}</p>") };
    let body = if form {
        FORM.replace("LOGIN", &gog_core::auth::LOGIN_URL.replace('&', "&amp;"))
    } else {
        String::new()
    };
    let html = PAGE.replace("MESSAGE", &message).replace("BODY", &body);
    let policy = "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; \
                  form-action 'self'; frame-ancestors 'none'; base-uri 'none'";
    let headers = [
        (header::CONTENT_SECURITY_POLICY, policy),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CACHE_CONTROL, "no-store"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ];
    (status, headers, Html(html)).into_response()
}

const PAGE: &str = r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>gogtty: sign in</title>
<style>
body{background:#12111c;color:#e8e6f2;font:18px/1.5 system-ui,sans-serif;margin:0 auto;max-width:32em;padding:1.5em}
h1{color:#ffb054;font-size:1.5em}
a.go,button{display:block;width:100%;box-sizing:border-box;background:#ffb054;color:#221608;border:0;border-radius:10px;padding:.9em;font:inherit;font-weight:bold;text-align:center;text-decoration:none}
textarea{width:100%;box-sizing:border-box;height:5em;background:#2c2842;color:inherit;border:2px solid #928dac;border-radius:10px;padding:.7em;font:inherit;margin-bottom:.7em}
li{margin:1.2em 0}
.note{background:#2c2842;border-left:4px solid #ffb054;padding:.8em}
</style></head><body><h1>gogtty</h1>MESSAGE BODY</body></html>"#;

const FORM: &str = r#"<ol>
<li><a class="go" href="LOGIN" target="_blank" rel="noopener noreferrer">Sign in to GOG</a></li>
<li>You end up on an empty page. Tap its address at the top and copy all of it.</li>
<li>Come back to this page and paste it here. It is sent by itself.
<form method="post"><textarea name="address" placeholder="Paste the address here" autocomplete="off" autocapitalize="off" spellcheck="false" required></textarea>
<button>Send</button></form></li>
</ol>
<script>
const f=document.forms[0],t=f.address;let sent=false;
t.addEventListener("input",()=>{if(!sent&&/^\s*https:\/\/embed\.gog\.com\/on_login_success\S*[?&]code=\S+\s*$/.test(t.value)){sent=true;f.requestSubmit()}});
window.addEventListener("pageshow",()=>{sent=false});
</script>"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_random() {
        let (a, b) = (random_path().unwrap(), random_path().unwrap());
        assert_eq!(a.len(), 12);
        assert_ne!(a, b);
    }

    #[test]
    fn page_is_complete() {
        assert!(FORM.contains("href=\"LOGIN\""));
        assert_eq!((PAGE.matches("MESSAGE").count(), PAGE.matches("BODY").count()), (1, 1));
    }
}
