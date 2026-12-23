//! Minimal kiosk browser for GOG's login and checkout pages.
//!
//! It shows pages and nothing else: no script is injected, no page content is
//! read and nothing about it is logged. It looks at the address, to show the
//! host and to notice the end of the login, and at whether www.gog.com has set
//! the cookie of a session. With `--session` it also hands the cookies of
//! www.gog.com over to gogtty.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use webkit2gtk::{
    CookieManager, CookieManagerExt, CookiePersistentStorage, HardwareAccelerationPolicy,
    NavigationPolicyDecision, NavigationPolicyDecisionExt, PermissionRequestExt, PolicyDecisionExt,
    PolicyDecisionType, Settings, SettingsExt, TLSErrorsPolicy, URIRequestExt, WebContext,
    WebContextExt, WebView, WebViewExt, WebsiteDataManager, WebsiteDataManagerExt,
};

struct Args {
    data: PathBuf,
    login: Option<PathBuf>,
    /// What to do once the user is signed in on www.gog.com.
    then: Option<Then>,
    url: String,
}

#[derive(Clone)]
enum Then {
    Open(String),
    /// Write the cookies of www.gog.com to this file and end the program.
    HandOver(PathBuf),
}

const WEBSITE: &str = "https://www.gog.com/";
/// Cookie of www.gog.com that only signed-in visitors have.
const SESSION: &str = "gog-al";
/// How often to look for it.
const LOOK: Duration = Duration::from_millis(400);
/// Looks at a finished page of www.gog.com before giving up on it, 4 seconds.
const PATIENCE: u32 = 10;

fn parse_args() -> Option<Args> {
    let (mut data, mut login, mut then, mut url) = (None, None, None, None);
    let mut args = std::env::args().skip(1);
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
    Some(Args { data: data?, login, then, url })
}

/// Host to display, for secure addresses only.
fn host(uri: &str) -> Option<&str> {
    let rest = uri.strip_prefix("https://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    Some(authority.rsplit('@').next().unwrap_or(authority))
}

fn is_gog(host: &str) -> bool {
    host == "gog.com" || host.ends_with(".gog.com")
}

#[derive(Clone)]
struct Ui {
    window: gtk::Window,
    pages: gtk::Stack,
    address: gtk::Label,
    login: Option<PathBuf>,
    /// Emptied when it is done.
    then: Rc<RefCell<Option<Then>>>,
    /// The user has to sign in on the website itself.
    by_hand: Rc<Cell<bool>>,
}

const NEVER: Option<&gio::Cancellable> = None;

/// Name and value of a cookie.
type Pair = (String, String);

/// Look up the cookies www.gog.com would get.
fn website_cookies(manager: &CookieManager, then: impl FnOnce(Vec<Pair>) + 'static) {
    manager.cookies(WEBSITE, NEVER, move |found| {
        let mut found = found.unwrap_or_default();
        let pairs = found.iter_mut().filter_map(|c| Some((c.name()?.into(), c.value()?.into())));
        then(pairs.collect());
    });
}

/// Write the cookies as the value of a `Cookie` header, then end the program.
fn hand_over(cookies: &[Pair], file: &Path) {
    let pairs: Vec<_> = cookies.iter().map(|(name, value)| format!("{name}={value}")).collect();
    if gog_core::paths::write_private(file, pairs.join("; ").as_bytes()).is_err() {
        eprintln!("cannot hand the session over to gogtty");
    }
    gtk::main_quit();
}

/// Remove the session of an earlier window, it may have ended on the server.
/// The login service remembers the user and starts a new one.
fn forget_session(manager: &CookieManager, then: impl FnOnce() + 'static) {
    let m = manager.clone();
    manager.cookies(WEBSITE, NEVER, move |found| {
        let mut found = found.unwrap_or_default();
        match found.iter_mut().find_map(|c| c.name().is_some_and(|n| n == SESSION).then_some(c)) {
            Some(old) => m.delete_cookie(old, NEVER, move |_| then()),
            None => then(),
        }
    });
}

impl Ui {
    /// Look for the session until it is there. Neither an address nor a loaded
    /// page proves that somebody is signed in, www.gog.com also has pages for
    /// errors, and it can sign visitors in without leaving a page.
    fn wait_for_session(&self, manager: &CookieManager) {
        let (ui, manager) = (self.clone(), manager.clone());
        let looks = Rc::new(Cell::new(0));
        glib::timeout_add_local(LOOK, move || {
            if ui.then.borrow().is_none() {
                return glib::ControlFlow::Break;
            }
            let (ui, looks) = (ui.clone(), looks.clone());
            website_cookies(&manager, move |cookies| {
                if cookies.iter().any(|(name, _)| name == SESSION) {
                    ui.signed_in(&cookies);
                } else {
                    ui.still_waiting(&looks);
                }
            });
            glib::ControlFlow::Continue
        });
    }

    fn signed_in(&self, cookies: &[Pair]) {
        match self.then.borrow_mut().take() {
            Some(Then::HandOver(file)) => hand_over(cookies, &file),
            Some(Then::Open(url)) => self.load(&url),
            None => {}
        }
    }

    /// Help if the way back from the login service ended on a page without a
    /// session, once.
    fn still_waiting(&self, looks: &Cell<u32>) {
        let arrived = self.view().is_some_and(|v| {
            !v.is_loading() && host(&v.uri().unwrap_or_default()) == Some("www.gog.com")
        });
        if looks.get() > PATIENCE || !arrived {
            return;
        }
        looks.set(looks.get() + 1);
        if looks.get() <= PATIENCE {
            return;
        }
        let next = self.then.borrow().clone();
        match next {
            // The website has a button to sign in, and this keeps looking.
            Some(Then::HandOver(_)) => {
                self.by_hand.set(true);
                self.load(WEBSITE);
            }
            // GOG asks for the account there, too.
            Some(Then::Open(url)) => {
                self.then.take();
                self.load(&url);
            }
            None => {}
        }
    }

    fn load(&self, url: &str) {
        if let Some(view) = self.view() {
            view.load_uri(url);
        }
    }

    fn view(&self) -> Option<WebView> {
        self.pages.visible_child()?.downcast().ok()
    }

    fn show_address(&self) {
        let uri = self.view().and_then(|v| v.uri()).unwrap_or_default();
        let text = match host(&uri) {
            Some(h @ "www.gog.com") if self.by_hand.get() => {
                format!("🔒 {h}  (please sign in on this page)")
            }
            Some(h) if is_gog(h) => format!("🔒 {h}"),
            Some(h) => format!("🔒 {h}  (not a GOG page, opened from there)"),
            None => "Loading…".into(),
        };
        self.address.set_text(&text);
    }

    /// Close a pop-up, or the program if it is the only page.
    fn close_page(&self) {
        match self.view() {
            Some(view) if self.pages.children().len() > 1 => {
                self.pages.remove(&view);
                self.show_address();
            }
            _ => gtk::main_quit(),
        }
    }

    fn add(&self, view: &WebView) {
        harden(view);
        let ui = self.clone();
        view.connect_uri_notify(move |_| ui.show_address());
        let ui = self.clone();
        view.connect_decide_policy(move |_, decision, kind| ui.decide(decision, kind));
        // Payment providers open pop-ups. They become an extra page on top.
        let ui = self.clone();
        view.connect_create(move |parent, _| {
            let popup = WebView::with_related_view(parent);
            ui.add(&popup);
            ui.pages.set_visible_child(&popup);
            Some(popup.upcast())
        });
        let ui = self.clone();
        view.connect_close(move |_| {
            // The page after the sign-in may close itself before it is noticed.
            if ui.then.borrow().is_none() || ui.pages.children().len() > 1 {
                ui.close_page();
            }
        });
        self.pages.add(view);
        view.show();
    }

    fn decide(&self, decision: &webkit2gtk::PolicyDecision, kind: PolicyDecisionType) -> bool {
        if kind == PolicyDecisionType::Response {
            return false;
        }
        let uri = decision
            .downcast_ref::<NavigationPolicyDecision>()
            .and_then(|d| d.navigation_action())
            .and_then(|a| a.request())
            .and_then(|r| r.uri())
            .unwrap_or_default();
        if let Some(file) = &self.login
            && let Some(code) = gog_core::auth::code_from_redirect(&uri)
        {
            decision.ignore();
            if gog_core::paths::write_private(file, code.as_bytes()).is_err() {
                eprintln!("cannot hand the login over to gogtty");
            }
            gtk::main_quit();
            return true;
        }
        let allowed = ["https://", "about:", "blob:", "data:"].iter().any(|s| uri.starts_with(s));
        if !allowed {
            decision.ignore();
            return true;
        }
        false
    }
}

fn harden(view: &WebView) {
    if let Some(s) = WebViewExt::settings(view) {
        apply(&s);
    }
    // No camera, microphone, location or notifications.
    view.connect_permission_request(|_, request| {
        request.deny();
        true
    });
    view.connect_context_menu(|_, _, _, _| true);
}

fn apply(s: &Settings) {
    s.set_enable_developer_extras(false);
    s.set_enable_write_console_messages_to_stdout(false);
    s.set_javascript_can_open_windows_automatically(true);
    s.set_hardware_acceleration_policy(HardwareAccelerationPolicy::Never);
}

fn main() {
    let Some(args) = parse_args() else {
        eprintln!(
            "usage: gogtty-browser --data DIR [--login FILE] [--then URL] [--session FILE] https://…"
        );
        std::process::exit(2);
    };
    // SAFETY: no other thread exists yet. The DMABUF renderer shows black
    // windows on several NVIDIA drivers, software compositing is fast enough.
    unsafe { std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1") };
    if gtk::init().is_err() {
        eprintln!("no display available");
        std::process::exit(1);
    }

    let data = args.data.display().to_string();
    let cache = args.data.join("cache").display().to_string();
    let manager = WebsiteDataManager::builder()
        .base_data_directory(data.as_str())
        .base_cache_directory(cache.as_str())
        .build();
    manager.set_tls_errors_policy(TLSErrorsPolicy::Fail);
    let context = WebContext::builder().website_data_manager(&manager).build();
    context.set_sandbox_enabled(true);
    context.connect_download_started(|_, download| {
        use webkit2gtk::DownloadExt;
        download.cancel();
    });
    // Staying signed in on the website makes the checkout work later.
    let cookies = manager.cookie_manager();
    if let Some(cookies) = &cookies {
        let file = args.data.join("cookies.sqlite").display().to_string();
        cookies.set_persistent_storage(&file, CookiePersistentStorage::Sqlite);
    }

    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    let signs_in = args.login.is_some() || matches!(args.then, Some(Then::HandOver(_)));
    window.set_title(if signs_in { "gogtty: sign in" } else { "gogtty: GOG store" });
    window.set_default_size(1100, 850);

    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    bar.set_margin_start(8);
    bar.set_margin_end(8);
    bar.set_margin_top(6);
    bar.set_margin_bottom(6);
    let back = gtk::Button::with_label("◀ Back");
    let reload = gtk::Button::with_label("Reload");
    let close = gtk::Button::with_label("Return to gogtty (Super+Q)");
    let address = gtk::Label::new(Some("Loading…"));
    bar.pack_start(&back, false, false, 0);
    bar.pack_start(&reload, false, false, 0);
    bar.pack_start(&address, true, true, 0);
    bar.pack_end(&close, false, false, 0);

    let pages = gtk::Stack::new();
    let layout = gtk::Box::new(gtk::Orientation::Vertical, 0);
    layout.pack_start(&bar, false, false, 0);
    layout.pack_start(&pages, true, true, 0);
    window.add(&layout);

    let then = Rc::new(RefCell::new(args.then));
    let by_hand = Rc::new(Cell::new(false));
    let ui = Ui { window: window.clone(), pages, address, login: args.login, then, by_hand };
    let first = WebView::with_context(&context);
    ui.add(&first);
    let waits = ui.then.borrow().is_some();
    match cookies.filter(|_| waits) {
        Some(manager) => {
            let u = ui.clone();
            forget_session(&manager.clone(), move || {
                first.load_uri(&args.url);
                u.wait_for_session(&manager);
            });
        }
        None => first.load_uri(&args.url),
    }

    let u = ui.clone();
    back.connect_clicked(move |_| match u.view() {
        Some(v) if v.can_go_back() => v.go_back(),
        _ if u.pages.children().len() > 1 => u.close_page(),
        _ => {}
    });
    let u = ui.clone();
    reload.connect_clicked(move |_| {
        if let Some(v) = u.view() {
            v.reload();
        }
    });
    close.connect_clicked(|_| gtk::main_quit());
    window.connect_key_press_event(|_, key| {
        let state = key.state();
        let k = key.keyval();
        // Super arrives as Mod4 on X11.
        let quit = k == gdk::keys::constants::q
            && state.intersects(
                gdk::ModifierType::CONTROL_MASK
                    | gdk::ModifierType::SUPER_MASK
                    | gdk::ModifierType::MOD4_MASK,
            );
        if quit {
            gtk::main_quit();
        }
        if quit { gtk::glib::Propagation::Stop } else { gtk::glib::Propagation::Proceed }
    });
    window.connect_delete_event(|_, _| {
        gtk::main_quit();
        gtk::glib::Propagation::Stop
    });
    // Keep the context alive as long as the main loop runs.
    let _keep = Rc::new(RefCell::new(context));
    ui.window.show_all();
    gtk::main();
}
