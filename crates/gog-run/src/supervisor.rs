//! Runs next to the game and ends it on Super+Q.
//!
//! Inside gamescope no window manager closes windows. Alt+F4 is no option: on a
//! console the kernel switches to tty4 with it. The supervisor grabs Super+Q as a
//! key on gamescope's Xwayland server. If a game takes the keyboard for itself,
//! the evdev watcher still sees the key, provided the user may read
//! `/dev/input`.

use std::collections::HashMap;
use std::fs::File;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConnectionExt, EventMask, GrabMode, MapState, ModMask, Window,
};
use x11rb::rust_connection::RustConnection;

use crate::plan::{Plan, Step};
use crate::playtime::Counter;
use crate::vt;

const POLL: Duration = Duration::from_millis(50);
/// Time a game gets to save and quit after being asked nicely.
const GRACE: Duration = Duration::from_secs(10);
const XK_Q: u32 = 0x71;

/// Entry point of `gogtty session PLAN`. Returns the exit code.
pub fn run(plan_file: &Path) -> i32 {
    let plan = match Plan::load(plan_file) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("gogtty session: {e}");
            return 2;
        }
    };
    let _ = std::fs::remove_file(plan_file);
    // SAFETY: no memory is involved. Orphaned game processes become children
    // of the supervisor, so it can wait for them and end them.
    unsafe {
        libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0);
    }
    let log = plan.log.as_deref().and_then(open_log);
    let (tx, rx) = channel();
    if let Some(tty) = &plan.tty {
        watch_keyboards(tty.clone(), &tx);
    }
    let mut keys = Keys { x11: plan.in_gamescope.then(X11::connect).flatten(), rx, _tx: tx };

    for step in &plan.setup {
        note(log.as_ref(), &format!("setup: {}", step.label));
        match run_step(step, log.as_ref(), &mut keys, None) {
            Ended::Exited(0) => {
                if let Some(marker) = &step.marker {
                    let _ = std::fs::write(marker, "");
                }
            }
            Ended::Exited(code) => {
                note(log.as_ref(), &format!("setup step ended with code {code}"));
            }
            Ended::Closed => {
                note(log.as_ref(), "closed by the user during setup");
                return 0;
            }
            Ended::NotStarted(e) => note(log.as_ref(), &format!("setup step failed: {e}")),
        }
    }

    note(log.as_ref(), &format!("start: {}", plan.main.label));
    let code = match run_step(&plan.main, log.as_ref(), &mut keys, Some(&plan)) {
        Ended::Exited(code) => code,
        Ended::Closed => 0,
        Ended::NotStarted(e) => {
            note(log.as_ref(), &format!("cannot start: {e}"));
            127
        }
    };
    note(log.as_ref(), &format!("ended with code {code}"));
    if let Some(status) = &plan.status {
        let _ = std::fs::write(status, code.to_string());
    }
    code
}

fn open_log(path: &Path) -> Option<File> {
    std::fs::create_dir_all(path.parent()?).ok()?;
    File::options().append(true).create(true).open(path).ok()
}

fn note(log: Option<&File>, text: &str) {
    use std::io::Write;
    if let Some(mut f) = log {
        let _ = writeln!(f, "[gogtty] {text}");
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Ended {
    Exited(i32),
    /// The user pressed Super+Q.
    Closed,
    NotStarted(String),
}

/// `game` is the plan if the step is its main one.
fn run_step(step: &Step, log: Option<&File>, keys: &mut Keys, game: Option<&Plan>) -> Ended {
    let Some((program, args)) = step.argv.split_first() else {
        return Ended::NotStarted("empty command".into());
    };
    let mut cmd = Command::new(program);
    cmd.args(args).envs(&step.env).stdin(Stdio::null());
    if let Some(dir) = &step.cwd {
        cmd.current_dir(dir);
    }
    if let Some((out, err)) = log.and_then(|f| Some((f.try_clone().ok()?, f.try_clone().ok()?))) {
        cmd.stdout(out).stderr(err);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Ended::NotStarted(e.to_string()),
    };
    if let Some(path) = game.and_then(|g| g.status.as_ref()) {
        let _ = std::fs::write(path, "running");
    }
    let uncounted = |e| note(log, &format!("cannot count the time: {e}"));
    let record = game.and_then(|g| g.record.as_ref());
    let mut counter = record.and_then(|r| Counter::start(r).map_err(uncounted).ok());

    let mut code = None;
    let mut exited: Option<Instant> = None;
    // When the user asked to close, and whether SIGTERM was already sent.
    let mut closing: Option<Instant> = None;
    let mut terminated: Option<Instant> = None;
    loop {
        if code.is_none() {
            code = exit_code(&mut child);
        }
        reap(child.id() as i32);
        if let Some(c) = code {
            // A wineserver needs a moment to write the registry. Anything that
            // stays longer is a helper nobody ends.
            let since = exited.get_or_insert_with(Instant::now).elapsed();
            let gone = children().is_empty();
            if gone || (!step.wait_for_children && since > GRACE) {
                kill_tree();
                if let Some(Err(e)) = counter.map(Counter::finish) {
                    uncounted(e);
                }
                return if closing.is_some() { Ended::Closed } else { Ended::Exited(c) };
            }
        }
        if let Some(Err(e)) = counter.as_mut().map(Counter::tick) {
            uncounted(e);
        }
        if keys.pressed() {
            let first = closing.is_none();
            closing.get_or_insert_with(Instant::now);
            note(log, "Super+Q");
            let asked = first && keys.x11.as_ref().is_some_and(X11::close_focused);
            if !asked && terminated.is_none() {
                signal_all(libc::SIGTERM);
                terminated = Some(Instant::now());
            }
        }
        if terminated.is_none() && closing.is_some_and(|t| t.elapsed() > GRACE) {
            note(log, "the game did not close, sending SIGTERM");
            signal_all(libc::SIGTERM);
            terminated = Some(Instant::now());
        }
        if terminated.is_some_and(|t| t.elapsed() > Duration::from_secs(3)) {
            kill_tree();
        }
        std::thread::sleep(POLL);
    }
}

fn exit_code(child: &mut Child) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    match child.try_wait() {
        Ok(Some(s)) => Some(s.code().unwrap_or_else(|| 128 + s.signal().unwrap_or(0))),
        Ok(None) => None,
        // Already collected by `reap`.
        Err(_) => Some(0),
    }
}

/// Collect zombies that were adopted from the game. The status of our own
/// child is left for `Child` to read.
fn reap(own: i32) {
    for pid in children().into_iter().filter(|p| *p != own && state(*p) == Some('Z')) {
        if parent_is_us(pid) {
            // SAFETY: WNOHANG on a known zombie does not block.
            unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) };
        }
    }
}

/// Fields of `/proc/PID/stat` after the command name: state, parent, ...
fn stat(pid: i32) -> Option<(char, i32)> {
    let raw = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let mut fields = raw[raw.rfind(')')? + 1..].split_whitespace();
    Some((fields.next()?.chars().next()?, fields.next()?.parse().ok()?))
}

fn state(pid: i32) -> Option<char> {
    stat(pid).map(|s| s.0)
}

fn parent_is_us(pid: i32) -> bool {
    stat(pid).is_some_and(|s| s.1 == std::process::id() as i32)
}

/// All living descendants of the supervisor.
fn children() -> Vec<i32> {
    let mut by_parent: HashMap<i32, Vec<i32>> = HashMap::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else {
            continue;
        };
        if let Some((_, parent)) = stat(pid) {
            by_parent.entry(parent).or_default().push(pid);
        }
    }
    let mut found = Vec::new();
    let mut open = vec![std::process::id() as i32];
    while let Some(pid) = open.pop() {
        for child in by_parent.remove(&pid).unwrap_or_default() {
            found.push(child);
            open.push(child);
        }
    }
    found
}

fn signal_all(signal: libc::c_int) {
    for pid in children() {
        // SAFETY: the pid was a descendant a moment ago.
        unsafe { libc::kill(pid, signal) };
    }
}

fn kill_tree() {
    // Processes may fork while being killed, so look more than once.
    for _ in 0..5 {
        if children().iter().all(|p| state(*p).is_none_or(|s| s == 'Z')) {
            break;
        }
        signal_all(libc::SIGKILL);
        std::thread::sleep(Duration::from_millis(20));
    }
}

// ---- keyboard ----------------------------------------------------------

struct Keys {
    x11: Option<X11>,
    rx: Receiver<()>,
    _tx: Sender<()>,
}

impl Keys {
    fn pressed(&mut self) -> bool {
        // Both sources report one key press, count it once.
        let mut hit = self.x11.as_ref().is_some_and(X11::super_q);
        while self.rx.try_recv().is_ok() {
            hit = true;
        }
        if hit {
            std::thread::sleep(Duration::from_millis(80));
            while self.rx.try_recv().is_ok() {}
            if let Some(x) = &self.x11 {
                x.super_q();
            }
        }
        hit
    }
}

struct X11 {
    conn: RustConnection,
    root: Window,
    protocols: u32,
    delete: u32,
}

impl X11 {
    fn connect() -> Option<Self> {
        let (conn, screen) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots[screen].root;
        let atom = |name: &[u8]| Some(conn.intern_atom(false, name).ok()?.reply().ok()?.atom);
        let (protocols, delete) = (atom(b"WM_PROTOCOLS")?, atom(b"WM_DELETE_WINDOW")?);
        let min = conn.setup().min_keycode;
        let map = conn
            .get_keyboard_mapping(min, conn.setup().max_keycode - min + 1)
            .ok()?
            .reply()
            .ok()?;
        let per = usize::from(map.keysyms_per_keycode).max(1);
        let code = min + map.keysyms.chunks(per).position(|c| c.contains(&XK_Q))? as u8;
        // Num Lock and Caps Lock must not get in the way.
        for extra in [ModMask::default(), ModMask::LOCK, ModMask::M2, ModMask::LOCK | ModMask::M2] {
            conn.grab_key(false, root, ModMask::M4 | extra, code, GrabMode::ASYNC, GrabMode::ASYNC)
                .ok()?;
        }
        conn.flush().ok()?;
        Some(Self { conn, root, protocols, delete })
    }

    fn super_q(&self) -> bool {
        let mut hit = false;
        while let Ok(Some(event)) = self.conn.poll_for_event() {
            hit |= matches!(event, Event::KeyPress(_));
        }
        hit
    }

    /// Ask the focused window to close, or all visible ones if none has the
    /// focus. False if there is nothing to ask.
    fn close_focused(&self) -> bool {
        self.try_close().unwrap_or(false)
    }

    fn try_close(&self) -> Option<bool> {
        let mut window = self.conn.get_input_focus().ok()?.reply().ok()?.focus;
        // The focus may be on a child of the actual window.
        while window > 1 && window != self.root {
            if self.ask(window)? {
                return Some(true);
            }
            window = self.conn.query_tree(window).ok()?.reply().ok()?.parent;
        }
        let mut asked = false;
        for window in self.conn.query_tree(self.root).ok()?.reply().ok()?.children {
            let visible = self
                .conn
                .get_window_attributes(window)
                .ok()?
                .reply()
                .is_ok_and(|a| a.map_state == MapState::VIEWABLE);
            asked |= visible && self.ask(window).unwrap_or(false);
        }
        Some(asked)
    }

    /// Send the close request if the window understands it.
    fn ask(&self, window: Window) -> Option<bool> {
        let list = self
            .conn
            .get_property(false, window, self.protocols, AtomEnum::ATOM, 0, 32)
            .ok()?
            .reply()
            .ok()?;
        if !list.value32().is_some_and(|mut v| v.any(|a| a == self.delete)) {
            return Some(false);
        }
        let data = [self.delete, x11rb::CURRENT_TIME, 0, 0, 0];
        let msg = ClientMessageEvent::new(32, window, self.protocols, data);
        self.conn.send_event(false, window, EventMask::NO_EVENT, msg).ok()?;
        self.conn.flush().ok()?;
        Some(true)
    }
}

/// Report Super+Q from any keyboard while `tty` is the visible console.
fn watch_keyboards(tty: String, tx: &Sender<()>) {
    use evdev::{EventSummary, KeyCode};
    for (_, mut device) in evdev::enumerate() {
        if !device.supported_keys().is_some_and(|k| k.contains(KeyCode::KEY_Q)) {
            continue;
        }
        let (tx, tty) = (tx.clone(), tty.clone());
        std::thread::spawn(move || {
            let (mut left, mut right) = (false, false);
            while let Ok(events) = device.fetch_events() {
                for event in events {
                    let EventSummary::Key(_, key, value) = event.destructure() else { continue };
                    match key {
                        KeyCode::KEY_LEFTMETA => left = value != 0,
                        KeyCode::KEY_RIGHTMETA => right = value != 0,
                        // Keys on other consoles are not for us.
                        KeyCode::KEY_Q
                            if value == 1
                                && (left || right)
                                && vt::active().as_deref() == Some(tty.as_str())
                                && tx.send(()).is_err() =>
                        {
                            return;
                        }
                        _ => {}
                    }
                }
            }
        });
    }
}
