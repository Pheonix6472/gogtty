//! The window for GOG's pages on Windows, drawn by WebView2.
//!
//! Like `gogtty-browser` on Linux, it shows pages and nothing else: no script
//! is injected, no page content is read and nothing about it is logged. It
//! looks at the address, to show the host in the title and to notice the end of
//! the login, and at whether www.gog.com has set the cookie of a session. With
//! `--session` it also hands the cookies of www.gog.com over to gogtty.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    CoTaskMemPWSTR, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, DownloadStartingEventHandler,
    GetCookiesCompletedHandler, NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, PermissionRequestedEventHandler, ProcessFailedEventHandler,
    SourceChangedEventHandler, WindowCloseRequestedEventHandler,
};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, Interface, PCWSTR, PWSTR, Result, w};

use crate::browser::NO_WEBVIEW;
use crate::pages::{
    self, Args, LOOK, PATIENCE, Pair, SESSION, Then, USAGE, WEBSITE, address, host,
};

const CLASS: PCWSTR = w!("gogtty");
/// Size of the window on a monitor without scaling.
const SIZE: (i32, i32) = (1100, 850);

thread_local! {
    /// Windows calls `on_message` without a way to pass this on.
    static BROWSER: OnceCell<Rc<Browser>> = const { OnceCell::new() };
}

struct Browser {
    args: Args,
    /// Emptied when it is done.
    then: RefCell<Option<Then>>,
    /// The user has to sign in on the website itself.
    by_hand: Cell<bool>,
    looks: Cell<u32>,
    environment: RefCell<Option<ICoreWebView2Environment>>,
    /// The main window first, then pop-ups.
    pages: RefCell<Vec<Page>>,
}

#[derive(Clone)]
struct Page {
    window: HWND,
    controller: ICoreWebView2Controller,
    view: ICoreWebView2,
    loading: Rc<Cell<bool>>,
}

/// Show the page and return the exit code.
pub fn run(args: impl Iterator<Item = String>) -> i32 {
    let Some(args) = Args::parse(args) else {
        eprintln!("{USAGE}");
        return 2;
    };
    match show(args) {
        Ok(code) => code,
        Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => NO_WEBVIEW,
        Err(e) => {
            eprintln!("cannot open a window: {e}");
            1
        }
    }
}

fn show(args: Args) -> Result<i32> {
    let data = HSTRING::from(args.data.as_path());
    let then = RefCell::new(args.then.clone());
    let browser = Rc::new(Browser {
        args,
        then,
        by_hand: Cell::default(),
        looks: Cell::default(),
        environment: RefCell::default(),
        pages: RefCell::default(),
    });
    BROWSER.with(|b| b.set(browser.clone()).is_ok());
    // SAFETY: plain calls of the system on the only thread that has windows.
    // All pointers refer to values that outlive their call.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let instance = GetModuleHandleW(None)?.into();
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(on_message),
            hInstance: instance,
            // The icon of the program has the number 1.
            hIcon: LoadIconW(Some(instance), PCWSTR(1 as _)).unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: CLASS,
            ..Default::default()
        });
        let window = new_window(browser.args.title())?;
        // Programs of a terminal may end up behind it.
        for place in [HWND_TOPMOST, HWND_NOTOPMOST] {
            let _ = SetWindowPos(window, Some(place), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        }
        let _ = SetForegroundWindow(window);

        let b = browser.clone();
        let ready = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
            move |result, environment| {
                b.environment.replace(environment);
                match result {
                    Ok(()) => b.open(window, |b, page| b.begin(page)),
                    Err(e) => fail(&e),
                }
                Ok(())
            },
        ));
        CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &data, None, &ready)?;

        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        Ok(message.wParam.0 as i32)
    }
}

fn quit(code: i32) {
    // SAFETY: only ends the loop of this thread.
    unsafe { PostQuitMessage(code) };
}

fn fail(e: &windows::core::Error) {
    eprintln!("cannot show the page: {e}");
    quit(1);
}

/// A window in the middle of the main monitor.
fn new_window(title: &str) -> Result<HWND> {
    // SAFETY: the rectangle outlives the call, the class is registered.
    unsafe {
        let mut area = RECT::default();
        let flags = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0);
        SystemParametersInfoW(SPI_GETWORKAREA, 0, Some((&raw mut area).cast()), flags)?;
        let dpi = GetDpiForSystem() as i32;
        let (w, h) = (area.right - area.left, area.bottom - area.top);
        let (width, height) = ((SIZE.0 * dpi / 96).min(w), (SIZE.1 * dpi / 96).min(h));
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            &HSTRING::from(title),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            area.left + (w - width) / 2,
            area.top + (h - height) / 2,
            width,
            height,
            None,
            None,
            Some(GetModuleHandleW(None)?.into()),
            None,
        )
    }
}

/// Read a string that belongs to the caller afterwards.
fn text(read: impl FnOnce(*mut PWSTR) -> Result<()>) -> String {
    let mut raw = PWSTR::null();
    let done = read(&mut raw);
    // Frees it, too.
    let owned = CoTaskMemPWSTR::from(raw);
    if done.is_ok() { owned.to_string() } else { String::new() }
}

impl Page {
    fn uri(&self) -> String {
        // SAFETY: the pointer is valid for the call.
        text(|p| unsafe { self.view.Source(p) })
    }

    /// Fill the window.
    fn fit(&self) {
        let mut area = RECT::default();
        // SAFETY: the rectangle outlives the call.
        unsafe {
            if GetClientRect(self.window, &mut area).is_ok() {
                let _ = self.controller.SetBounds(area);
            }
        }
    }
}

impl Browser {
    /// Put a web view into `window` and pass it on.
    fn open(self: &Rc<Self>, window: HWND, then: impl FnOnce(&Rc<Self>, Page) + 'static) {
        let Some(environment) = self.environment.borrow().clone() else { return };
        let b = self.clone();
        let ready = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
            move |result, controller| {
                let page = result.and_then(|()| b.add(window, controller));
                match page {
                    Ok(page) => then(&b, page),
                    Err(e) => fail(&e),
                }
                Ok(())
            },
        ));
        // SAFETY: the window is open, or the handler gets an error.
        if let Err(e) = unsafe { environment.CreateCoreWebView2Controller(window, &ready) } {
            fail(&e);
        }
    }

    fn add(
        self: &Rc<Self>,
        window: HWND,
        controller: Option<ICoreWebView2Controller>,
    ) -> Result<Page> {
        let controller = controller.ok_or_else(windows::core::Error::empty)?;
        // SAFETY: a call on a live object of this thread.
        let view = unsafe { controller.CoreWebView2()? };
        let page = Page { window, controller, view, loading: Rc::new(Cell::new(true)) };
        harden(&page.view)?;
        self.follow(&page)?;
        self.pages.borrow_mut().push(page.clone());
        page.fit();
        Ok(page)
    }

    /// Load the first page.
    fn begin(self: &Rc<Self>, page: Page) {
        let url = HSTRING::from(self.args.url.as_str());
        // SAFETY: calls on live objects of this thread.
        unsafe {
            if self.then.borrow().is_some() {
                // Remove the session of an earlier window, it may have ended on
                // the server. The login service remembers the user and starts a
                // new one.
                if let Ok(cookies) = cookies(&page.view) {
                    let _ = cookies.DeleteCookies(&HSTRING::from(SESSION), &HSTRING::from(WEBSITE));
                }
                SetTimer(Some(page.window), 1, LOOK.as_millis() as u32, None);
            }
            let _ = page.controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
            if let Err(e) = page.view.Navigate(&url) {
                fail(&e);
            }
        }
    }

    /// React to what happens on a page.
    fn follow(self: &Rc<Self>, page: &Page) -> Result<()> {
        let view = &page.view;
        let mut token = 0;
        // SAFETY: the handlers run on this thread, and the token is not needed
        // again because they stay until the page is gone.
        unsafe {
            let (b, loading) = (self.clone(), page.loading.clone());
            let starting = NavigationStartingEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let uri = text(|p| args.Uri(p));
                loading.set(true);
                if pages::hand_over_login(&uri, b.args.login.as_deref()) {
                    quit(0);
                    return args.SetCancel(true);
                }
                if pages::allowed(&uri) { Ok(()) } else { args.SetCancel(true) }
            }));
            view.add_NavigationStarting(&starting, &mut token)?;

            let frame = NavigationStartingEventHandler::create(Box::new(|_, args| {
                let Some(args) = args else { return Ok(()) };
                let uri = text(|p| args.Uri(p));
                if pages::allowed(&uri) { Ok(()) } else { args.SetCancel(true) }
            }));
            view.add_FrameNavigationStarting(&frame, &mut token)?;

            let loading = page.loading.clone();
            let completed = NavigationCompletedEventHandler::create(Box::new(move |_, _| {
                loading.set(false);
                Ok(())
            }));
            view.add_NavigationCompleted(&completed, &mut token)?;

            let (b, window) = (self.clone(), page.window);
            let moved = SourceChangedEventHandler::create(Box::new(move |_, _| {
                b.show_address(window);
                Ok(())
            }));
            view.add_SourceChanged(&moved, &mut token)?;

            // Payment providers open pop-ups. They get a window of their own.
            let b = self.clone();
            let popup = NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                args.SetHandled(true)?;
                let deferral = args.GetDeferral()?;
                let window = new_window(b.args.title())?;
                b.open(window, move |_, page| {
                    let _ = args.SetNewWindow(&page.view);
                    let _ = deferral.Complete();
                });
                Ok(())
            }));
            view.add_NewWindowRequested(&popup, &mut token)?;

            let (b, window) = (self.clone(), page.window);
            let close = WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
                // The page after the sign-in may close itself before it is noticed.
                if b.then.borrow().is_none() || !b.is_main(window) {
                    let _ = PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                Ok(())
            }));
            view.add_WindowCloseRequested(&close, &mut token)?;

            let failed = ProcessFailedEventHandler::create(Box::new(|_, args| {
                let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                if let Some(args) = args
                    && args.ProcessFailedKind(&mut kind).is_ok()
                    && kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED
                {
                    eprintln!("WebView2 has ended");
                    quit(1);
                }
                Ok(())
            }));
            view.add_ProcessFailed(&failed, &mut token)
        }
    }

    fn page(&self, window: HWND) -> Option<Page> {
        self.pages.borrow().iter().find(|p| p.window == window).cloned()
    }

    fn main_page(&self) -> Option<Page> {
        self.pages.borrow().first().cloned()
    }

    fn is_main(&self, window: HWND) -> bool {
        self.main_page().is_some_and(|p| p.window == window)
    }

    /// The title is the one place that no page can write to.
    fn show_address(&self, window: HWND) {
        let Some(page) = self.page(window) else { return };
        let text = format!("{}   {}", address(&page.uri(), self.by_hand.get()), self.args.title());
        // SAFETY: the string outlives the call.
        let _ = unsafe { SetWindowTextW(window, &HSTRING::from(text)) };
    }

    /// Look for the session until it is there. Neither an address nor a loaded
    /// page proves that somebody is signed in, www.gog.com also has pages for
    /// errors, and it can sign visitors in without leaving a page.
    fn look(self: &Rc<Self>) {
        let Some(page) = self.main_page().filter(|_| self.then.borrow().is_some()) else { return };
        let b = self.clone();
        let found = GetCookiesCompletedHandler::create(Box::new(move |_, list| {
            let found = list.map(|l| pairs(&l)).unwrap_or_default();
            if found.iter().any(|(name, _)| name == SESSION) {
                b.signed_in(&found);
            } else {
                b.still_waiting();
            }
            Ok(())
        }));
        // SAFETY: calls on live objects of this thread.
        unsafe {
            if let Ok(cookies) = cookies(&page.view) {
                let _ = cookies.GetCookies(&HSTRING::from(WEBSITE), &found);
            }
        }
    }

    fn signed_in(&self, cookies: &[Pair]) {
        let next = self.then.take();
        match next {
            Some(Then::HandOver(file)) => {
                pages::hand_over(cookies, &file);
                quit(0);
            }
            Some(Then::Open(url)) => self.load(&url),
            None => {}
        }
    }

    /// Help if the way back from the login service ended on a page without a
    /// session, once.
    fn still_waiting(&self) {
        let arrived = self
            .main_page()
            .is_some_and(|p| !p.loading.get() && host(&p.uri()) == Some("www.gog.com"));
        if self.looks.get() > PATIENCE || !arrived {
            return;
        }
        self.looks.set(self.looks.get() + 1);
        if self.looks.get() <= PATIENCE {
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
        if let Some(page) = self.main_page() {
            // SAFETY: the string outlives the call.
            let _ = unsafe { page.view.Navigate(&HSTRING::from(url)) };
        }
    }

    /// The user or the page has closed a window.
    fn closed(&self, window: HWND) {
        let main = self.pages.borrow().is_empty() || self.is_main(window);
        if let Some(page) = self.page(window) {
            self.pages.borrow_mut().retain(|p| p.window != window);
            // SAFETY: a call on a live object of this thread.
            let _ = unsafe { page.controller.Close() };
        }
        if main {
            quit(0);
        }
    }
}

fn cookies(view: &ICoreWebView2) -> Result<ICoreWebView2CookieManager> {
    // SAFETY: a call on a live object of this thread.
    unsafe { view.cast::<ICoreWebView2_2>()?.CookieManager() }
}

fn pairs(list: &ICoreWebView2CookieList) -> Vec<Pair> {
    let mut count = 0;
    // SAFETY: calls on live objects of this thread, with valid pointers.
    unsafe {
        let _ = list.Count(&mut count);
        let all = (0..count).filter_map(|n| list.GetValueAtIndex(n).ok());
        all.map(|c| (text(|p| c.Name(p)), text(|p| c.Value(p)))).collect()
    }
}

fn harden(view: &ICoreWebView2) -> Result<()> {
    let mut token = 0;
    // SAFETY: calls on live objects of this thread. The handlers stay until the
    // page is gone.
    unsafe {
        let settings = view.Settings()?;
        settings.SetAreDevToolsEnabled(false)?;
        settings.SetAreDefaultContextMenusEnabled(false)?;
        settings.SetAreHostObjectsAllowed(false)?;
        settings.SetIsWebMessageEnabled(false)?;
        settings.SetIsStatusBarEnabled(false)?;
        // Nothing that is typed stays on the disk.
        let settings: ICoreWebView2Settings4 = settings.cast()?;
        settings.SetIsPasswordAutosaveEnabled(false)?;
        settings.SetIsGeneralAutofillEnabled(false)?;

        // No camera, microphone, location or notifications.
        let permission = PermissionRequestedEventHandler::create(Box::new(|_, args| {
            args.map_or(Ok(()), |a| a.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY))
        }));
        view.add_PermissionRequested(&permission, &mut token)?;

        let download = DownloadStartingEventHandler::create(Box::new(|_, args| {
            let Some(args) = args else { return Ok(()) };
            args.SetCancel(true)?;
            args.SetHandled(true)
        }));
        view.cast::<ICoreWebView2_4>()?.add_DownloadStarting(&download, &mut token)
    }
}

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let browser = BROWSER.with(|b| b.get().cloned());
    let page = browser.as_ref().and_then(|b| b.page(window));
    // SAFETY: the parameters are the ones Windows has passed, with their
    // documented meaning.
    unsafe {
        match (message, browser, page) {
            (WM_SIZE, _, Some(page)) => page.fit(),
            (WM_MOVE, _, Some(page)) => {
                let _ = page.controller.NotifyParentWindowPositionChanged();
            }
            (WM_SETFOCUS, _, Some(page)) => {
                let _ = page.controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
            }
            // The window has moved to a monitor with another scale.
            (WM_DPICHANGED, ..) => {
                let r = *(lparam.0 as *const RECT);
                let (width, height) = (r.right - r.left, r.bottom - r.top);
                let flags = SWP_NOZORDER | SWP_NOACTIVATE;
                let _ = SetWindowPos(window, None, r.left, r.top, width, height, flags);
            }
            (WM_TIMER, Some(browser), _) => browser.look(),
            (WM_DESTROY, Some(browser), _) => browser.closed(window),
            _ => return DefWindowProcW(window, message, wparam, lparam),
        }
    }
    LRESULT(0)
}
