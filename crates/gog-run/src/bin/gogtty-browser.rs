//! Minimal kiosk browser for GOG's login and checkout pages.
//!
//! It shows pages and nothing else: no script is injected, no page content is
//! read and nothing about it is logged. The only thing it looks at is the
//! address, to show the host and to notice the end of the login. With
//! `--session` it also hands the cookies of www.gog.com over to gogtty.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gtk::gdk;
use gtk::prelude::*;
use webkit2gtk::{
    CookieManager, CookieManagerExt, CookiePersistentStorage, HardwareAccelerationPolicy,
    LoadEvent, NavigationPolicyDecision, NavigationPolicyDecisionExt, PermissionRequestExt,
    PolicyDecisionExt, PolicyDecisionType, Settings, SettingsExt, TLSErrorsPolicy, URIRequestExt,
    WebContext, WebContextExt, WebView, WebViewExt, WebsiteDataManager, WebsiteDataManagerExt,
};

struct Args {
    data: PathBuf,
    login: Option<PathBuf>,
    /// Page to open as soon as the first one arrives on www.gog.com.
    then: Option<String>,
    /// File for the session of www.gog.com. Written instead of opening a page.
    session: Option<PathBuf>,
    url: String,
}

fn parse_args() -> Option<Args> {
    let (mut data, mut login, mut then, mut url) = (None, None, None, None);
    let mut session = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--data" => data = Some(args.next()?.into()),
            "--login" => login = Some(args.next()?.into()),
            "--then" => then = Some(args.next()?),
            "--session" => session = Some(args.next()?.into()),
            _ => url = Some(arg),
        }
    }
    let url: String = url?;
    let secure = |u: &String| u.starts_with("https://");
    (secure(&url) && then.as_ref().is_none_or(secure)).then_some(())?;
    Some(Args { data: data?, login, then, session, url })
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
    then: Rc<RefCell<Option<String>>>,
    session: Rc<RefCell<Option<PathBuf>>>,
    cookies: Option<CookieManager>,
}

/// Write the cookies the website would get, then end the program.
fn hand_over(cookies: &CookieManager, file: PathBuf) {
    let none = None::<&gtk::gio::Cancellable>;
    cookies.cookies("https://www.gog.com/", none, move |found| {
        let pairs = found.unwrap_or_default().into_iter().filter_map(|mut c| {
            let (name, value) = (c.name()?, c.value()?);
            Some(format!("{name}={value}"))
        });
        let header = pairs.collect::<Vec<_>>().join("; ");
        if gog_core::paths::write_private(&file, header.as_bytes()).is_err() {
            eprintln!("cannot hand the session over to gogtty");
        }
        gtk::main_quit();
    });
}

impl Ui {
    /// Do what waits for the end of the sign-in, if there is anything.
    fn go_on(&self, view: &WebView) -> bool {
        if let Some(cookies) = &self.cookies
            && let Some(file) = self.session.borrow_mut().take()
        {
            hand_over(cookies, file);
            return true;
        }
        let next = self.then.borrow_mut().take();
        if let Some(url) = &next {
            view.load_uri(url);
        }
        next.is_some()
    }

    fn view(&self) -> Option<WebView> {
        self.pages.visible_child()?.downcast().ok()
    }

    fn show_address(&self) {
        let uri = self.view().and_then(|v| v.uri()).unwrap_or_default();
        let text = match host(&uri) {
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
        view.connect_close(move |v| {
            if !ui.go_on(v) {
                ui.close_page();
            }
        });
        // The website sets its cookies on the page the sign-in returns to.
        let ui = self.clone();
        view.connect_load_changed(move |v, event| {
            let uri = v.uri().unwrap_or_default();
            if event == LoadEvent::Finished && host(&uri) == Some("www.gog.com") {
                ui.go_on(v);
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
    let signs_in = args.login.is_some() || args.session.is_some();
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
    let session = Rc::new(RefCell::new(args.session));
    let ui =
        Ui { window: window.clone(), pages, address, login: args.login, then, session, cookies };
    let first = WebView::with_context(&context);
    ui.add(&first);
    first.load_uri(&args.url);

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
