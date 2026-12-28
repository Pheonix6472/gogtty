//! Drives the real program in a pseudo-terminal and reads its screen back.

#[path = "../../gog-core/tests/mock/mod.rs"]
mod mock;

use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

const UP: &str = "\x1b[A";
const DOWN: &str = "\x1b[B";
const RIGHT: &str = "\x1b[C";
const LEFT: &str = "\x1b[D";
const ENTER: &str = "\r";
const ESC: &str = "\x1b";

fn cells(n: u16) -> std::num::NonZeroU16 {
    n.try_into().unwrap()
}

struct Screen {
    parser: vt100::Parser,
    /// Everything the program wrote, for checks of the clean-up at the end.
    raw: Vec<u8>,
}

struct Tui {
    screen: Arc<Mutex<Screen>>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    master: Box<dyn MasterPty + Send>,
}

impl Tui {
    fn start(args: &[&str], size: (u16, u16), env: &[(&str, &str)]) -> Self {
        Self::run(Path::new(env!("CARGO_BIN_EXE_gogtty")), args, size, env)
    }

    fn run(program: &Path, args: &[&str], size: (u16, u16), env: &[(&str, &str)]) -> Self {
        let (cols, rows) = size;
        let pair = native_pty_system()
            .openpty(PtySize { rows, cols, pixel_width: cols * 10, pixel_height: rows * 20 })
            .unwrap();
        let mut cmd = CommandBuilder::new(program);
        cmd.args(args);
        cmd.env("TERM", "xterm-256color");
        // Never touch the desktop this test runs on.
        for var in ["DISPLAY", "WAYLAND_DISPLAY", "KITTY_WINDOW_ID", "TERM_PROGRAM", "TMUX"] {
            cmd.env_remove(var);
        }
        for (k, v) in env {
            cmd.env(k, v);
        }
        let child = pair.slave.spawn_command(cmd).unwrap();
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().unwrap();
        let writer = pair.master.take_writer().unwrap();
        let screen = Arc::new(Mutex::new(Screen {
            parser: vt100::Parser::new(cells(rows), cells(cols), 0),
            raw: Vec::new(),
        }));
        let sink = screen.clone();
        std::thread::spawn(move || {
            let mut buf = [0; 8192];
            while let Ok(n @ 1..) = reader.read(&mut buf) {
                let mut s = sink.lock().unwrap();
                s.parser.process(&buf[..n]);
                s.raw.extend_from_slice(&buf[..n]);
            }
        });
        let mut tui = Self { screen, writer, child, master: pair.master };
        if cfg!(windows) {
            // The pseudo-terminal starts with a question for the cursor and
            // answers all others by itself.
            tui.until("a question", |_| {
                let screen = tui.screen.lock().unwrap();
                screen.raw.windows(4).any(|w| w == b"\x1b[6n")
            });
            tui.keys("\x1b[1;1R");
        } else if !env.contains(&("TERM", "linux")) {
            // Answer the question for terminal abilities like a plain terminal.
            std::thread::sleep(Duration::from_millis(200));
            tui.keys("\x1b[?62;c");
        }
        tui
    }

    fn text(&self) -> String {
        let screen = self.screen.lock().unwrap();
        let screen = screen.parser.screen();
        // Row by row, because Windows writes full rows without line breaks.
        let rows = screen.rows(0, screen.size().1.get());
        rows.collect::<Vec<_>>().join("\n")
    }

    fn keys(&mut self, keys: &str) {
        self.writer.write_all(keys.as_bytes()).unwrap();
        self.writer.flush().unwrap();
        std::thread::sleep(Duration::from_millis(40));
    }

    /// Windows passes pasted text on as ordinary keys.
    fn paste(&mut self, text: &str) {
        self.keys(&if cfg!(windows) { text.into() } else { format!("\x1b[200~{text}\x1b[201~") });
    }

    fn press(&mut self, keys: &[&str]) {
        for k in keys {
            self.keys(k);
        }
    }

    /// Wait until `check` accepts the screen.
    #[track_caller]
    fn until(&self, what: &str, check: impl Fn(&str) -> bool) {
        let end = Instant::now() + Duration::from_secs(12);
        while Instant::now() < end {
            if check(&self.text()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("waiting for {what:?}, the screen shows:\n{}", self.text());
    }

    #[track_caller]
    fn sees(&self, text: &str) {
        self.until(text, |s| s.contains(text));
    }

    #[track_caller]
    fn loses(&self, text: &str) {
        self.until(&format!("no {text}"), |s| !s.contains(text));
    }

    /// Column at which the first line with this text starts, without the sidebar.
    #[track_caller]
    fn column(&self, text: &str) -> usize {
        let screen = self.text();
        let line = screen.lines().find(|l| l.contains(text)).expect(text);
        line[..line.find(text).unwrap()].chars().count()
    }

    /// Left click on the first occurrence of `text`.
    fn click(&mut self, text: &str) {
        let screen = self.text();
        let (row, line) = screen.lines().enumerate().find(|(_, l)| l.contains(text)).unwrap();
        let col = line[..line.find(text).unwrap()].chars().count() + 1;
        self.keys(&format!("\x1b[<0;{};{}M\x1b[<0;{};{}m", col + 1, row + 1, col + 1, row + 1));
    }

    #[track_caller]
    fn exits(&mut self) {
        let end = Instant::now() + Duration::from_secs(6);
        while Instant::now() < end {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "{status:?}");
                // On Windows, the pseudo-terminal writes its own version of it.
                if cfg!(windows) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
                let screen = self.screen.lock().unwrap();
                let raw = String::from_utf8_lossy(&screen.raw);
                let tail = &raw[raw.rfind("\x1b[?1049l").expect("left the alternate screen")..];
                assert!(tail.contains("\x1b[?25h"), "cursor is visible again");
                assert!(raw.contains("\x1b[?1000l") && raw.contains("\x1b[?2004l"));
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("still running:\n{}", self.text());
    }
}

impl Drop for Tui {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

#[test]
fn keyboard_reaches_everything() {
    let mut t = Tui::start(&["--demo"], (120, 40), &[]);
    t.sees("Ashes of Meridian");
    // Grid to the toolbar and through a menu.
    t.press(&[UP, RIGHT, ENTER]);
    t.sees("Not installed");
    t.press(&[DOWN, ENTER]);
    t.sees("Library  5");
    // Back to all games, then through the sidebar.
    t.press(&[ENTER, UP, ENTER]);
    t.sees("Library  23");
    t.press(&[ESC]);
    std::thread::sleep(Duration::from_millis(100));
    t.press(&[DOWN]);
    t.sees("Below the Orchard");
    t.press(&[DOWN]);
    t.sees("Wishlist  3");
    t.press(&[DOWN]);
    t.sees("No downloads");
    t.press(&[DOWN]);
    t.sees("pixelwitch");
    t.press(&[DOWN]);
    t.sees("Install folder");
    // Change a setting: the menu starts at the current value.
    let (help, setting, close) = if cfg!(windows) {
        ("Looks for new builds", "Check for updates at start", "Alt+F4")
    } else {
        ("Suggest the native build", "Prefer Linux versions", "Super+Q")
    };
    t.press(&[RIGHT, DOWN, DOWN, DOWN]);
    t.sees(help);
    t.press(&[ENTER]);
    t.until("setting off", |s| s.lines().any(|l| l.contains(setting) && l.contains("Off")));
    assert_eq!(t.text().contains("gamescope"), !cfg!(windows));
    t.press(&["?"]);
    t.sees(close);
    t.press(&[ESC]);
    t.loses(close);
    t.press(&["q"]);
    t.sees("Quit gogtty?");
    t.press(&[ENTER]);
    t.exits();
}

#[test]
fn search_install_and_mouse() {
    let mut t = Tui::start(&["--demo"], (120, 40), &[]);
    t.sees("Ashes of Meridian");
    t.press(&["/", "m", "o", "s", "s"]);
    t.sees("Library  1");
    t.press(&[ENTER, ENTER]);
    t.sees("invented game");
    t.press(&[ENTER]);
    t.sees("Install Moss & Machine");
    t.sees("needs");
    t.press(&[ENTER]);
    t.sees("was added to the downloads");
    t.click("Downloads");
    t.sees("Installing");
    t.sees("MB/s");
    t.sees("Moss & Machine is ready");
    t.click("Library");
    t.sees("● Installed");
    t.click("Moss & Machine");
    t.sees("▶ Play");
    t.click("Achievements");
    t.sees("2 of 4");
    t.click("Options");
    t.sees("Wrapper");
    t.click("Arguments");
    t.sees("Added to the game's command line");
    t.press(&["-", "x", ENTER]);
    t.until("saved option", |s| s.lines().any(|l| l.contains("Arguments") && l.contains("-x")));
    t.click("Manage");
    t.click("Uninstall…");
    t.sees("Cancel");
    // The safe answer is selected.
    t.press(&[ENTER]);
    t.sees("▶ Play");
    // Ctrl+C always works.
    t.keys("\x03");
    t.exits();
}

#[test]
fn setup_assistant() {
    let mut t = Tui::start(&["--demo-setup"], (90, 30), &[]);
    t.sees("Welcome");
    t.press(&[ENTER]);
    t.sees("never sees your password");
    t.press(&[DOWN, ENTER]);
    t.sees("login.gog.com");
    t.press(&["n", "o", ENTER]);
    t.sees("not the address");
    t.press(&[ESC]);
    t.loses("login.gog.com");
    t.press(&[UP, ENTER]);
    t.sees("signed in as demo_player");
    t.press(&[ENTER]);
    t.sees("are free there");
    t.press(&[ENTER]);
    t.sees("missing");
    t.press(&[ENTER]);
    t.until("tools", |s| s.contains("Continue") && !s.contains("missing"));
    t.press(&[ENTER]);
    t.sees("Ready");
    t.press(&[ENTER]);
    t.sees("Library  23");
}

#[test]
fn login_code() {
    let mut t = Tui::start(&["--demo-setup"], (100, 50), &[]);
    t.sees("Welcome");
    t.press(&[ENTER, DOWN, ENTER]);
    t.sees("Scan the code");
    assert!(!t.text().contains("login.gog.com"));
    assert!(t.text().lines().filter(|l| l.contains('▀') && l.contains('▄')).count() > 20);
    t.keys("\x1bOQ");
    t.sees("login.gog.com");
    t.loses("Scan the code");
}

#[cfg(unix)]
#[test]
fn linux_console() {
    let mut t = Tui::start(&["--demo"], (100, 37), &[("TERM", "linux")]);
    t.sees("Ashes of Meridian");
    for _ in 0..5 {
        t.press(&[DOWN]);
    }
    t.press(&[ENTER]);
    t.sees("Achievements");
    t.press(&["2"]);
    t.sees("EUR ");
    t.press(&["5"]);
    t.sees("Plays Lanternfall");
    t.click("Marlow_77");
    t.sees("On GOG since");
    t.click("Chat");
    t.sees("The mirror room");
    t.press(&[ESC, "6"]);
    t.sees("Install folder");
    let screen = t.screen.lock().unwrap();
    let raw = String::from_utf8_lossy(&screen.raw);
    assert!(!raw.contains("\x1b_G"), "no graphics on the console");
    assert!(!raw.contains("38;2;") && !raw.contains("48;2;"), "only 16 colours");
    for bad in ['●', '…', '€', '▶', '╭', '’'] {
        assert!(!raw.contains(bad), "{bad} is not in the console font");
    }
}

#[test]
fn links_sorting_and_times() {
    let mut t = Tui::start(&["--demo"], (130, 50), &[]);
    t.sees("Ashes of Meridian");
    t.click("Sort: Title");
    t.click("Installed first");
    t.press(&[DOWN, ENTER]);
    t.sees("● Installed");
    t.sees("Main story");
    t.sees("100%");
    // Tabs, text, first link.
    t.press(&[DOWN, DOWN]);
    t.sees("A demo version of the next game is available here,");
    t.press(&[ENTER]);
    t.sees("Buy for");
    t.sees("Below the Orchard is an invented game");
    // Back to the page with the link, then the second one.
    t.press(&[ESC]);
    t.sees("▶ Play");
    t.press(&[DOWN, ENTER]);
    t.sees("does not open other pages");
    t.click("available here");
    t.sees("Buy for");
    t.press(&[ESC]);
    std::thread::sleep(Duration::from_millis(100));
    t.press(&[ESC]);
    t.sees("Sort: Installed first");
}

#[cfg(unix)]
#[test]
fn pictures_in_the_framebuffer() {
    let file = tempfile::NamedTempFile::new().unwrap();
    file.as_file().set_len(960 * 640 * 4).unwrap();
    let path = file.path().display().to_string();
    let env = [
        ("TERM", "linux"),
        ("GOGTTY_TEST_CONSOLE", "tty99"),
        ("GOGTTY_TEST_FRAMEBUFFER", path.as_str()),
    ];
    let mut t = Tui::start(&["--demo"], (120, 40), &env);
    t.sees("Ashes of Meridian");
    // Lit pixels in a cell of 8x16.
    let lit = |x: usize, y: usize| {
        let data = std::fs::read(file.path()).unwrap();
        let rows = y * 16..(y + 1) * 16;
        rows.flat_map(|r| (x * 8..(x + 1) * 8).map(move |c| (r * 960 + c) * 4))
            .filter(|i| data[*i..*i + 3] != [0, 0, 0])
            .count()
    };
    let column = 28;
    t.until("a cover", |_| lit(column, 8) == 128 && lit(60, 12) == 128);
    assert_eq!(lit(2, 8), 0, "the sidebar is left alone");
    // Text on top of a picture is not painted over.
    std::fs::write(file.path(), vec![0; 960 * 640 * 4]).unwrap();
    t.press(&["?"]);
    t.sees("move around");
    assert_eq!(lit(60, 12), 0);
    t.press(&[ESC]);
    t.loses("move around");
    t.until("pictures are back", |_| lit(60, 12) == 128);
    if let Ok(to) = std::env::var("KEEP_FRAMEBUFFER") {
        std::fs::copy(file.path(), to).unwrap();
    }
    t.keys("\x03");
    t.exits();
}

#[test]
fn window_sizes_and_signals() {
    let mut t = Tui::start(&["--demo"], (60, 18), &[]);
    t.sees("Library  23");
    t.press(&[ENTER]);
    t.sees("Play");
    for (cols, rows) in [(30, 8), (200, 60), (61, 19)] {
        t.master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).unwrap();
        t.screen.lock().unwrap().parser.screen_mut().set_size(cells(rows), cells(cols));
        if cols < 60 {
            t.sees("60 x 18");
        } else {
            t.sees("Play");
        }
        t.press(&["6", DOWN, UP, "1", ENTER]);
    }
    #[cfg(windows)]
    t.keys("\x03");
    // SAFETY: the process is our own child and still running.
    #[cfg(unix)]
    unsafe {
        libc::kill(t.child.process_id().unwrap() as i32, libc::SIGTERM)
    };
    t.exits();
}

/// Environment of a fresh user that talks to the stand-in server.
fn fresh_user(home: &Path, base: &str) -> Vec<(String, String)> {
    let p = |s: &str| home.join(s).display().to_string();
    for dir in ["run", "home"] {
        std::fs::create_dir_all(home.join(dir)).unwrap();
    }
    [
        ("HOME", p("home")),
        ("USERPROFILE", p("home")),
        ("LOCALAPPDATA", p("data")),
        ("XDG_DATA_HOME", p("data")),
        ("XDG_CACHE_HOME", p("cache")),
        ("XDG_RUNTIME_DIR", p("run")),
        ("GOGTTY_TEST_SERVER", base.to_owned()),
        // Makes this a desktop session. Nothing connects to it.
        ("DISPLAY", ":987".into()),
        ("LANG", "en_US.UTF-8".into()),
        ("LC_ALL", String::new()),
    ]
    .map(|(k, v)| (k.to_owned(), v))
    .to_vec()
}

#[cfg(unix)]
#[test]
fn whole_life_of_a_game() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = mock::Mock::new();
    let base = rt.block_on(server.clone().serve(0));
    let dir = tempfile::tempdir().unwrap();
    let env = fresh_user(dir.path(), &base);
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let start = || Tui::start(&[], (120, 40), &env);

    // First start: sign in with a pasted address, keep the folder, no tools.
    let mut t = start();
    t.sees("Welcome");
    t.press(&[ENTER, DOWN, ENTER]);
    t.sees("Scan the code with a phone");
    // By hand, without the page for phones.
    t.keys("\x1bOQ");
    t.sees("empty page");
    t.paste("https://embed.gog.com/on_login_success?origin=client&code=good-code");
    t.press(&[ENTER]);
    t.sees("signed in as");
    t.press(&[ENTER, ENTER]);
    t.sees("missing");
    t.press(&[DOWN, ENTER, ENTER]);
    t.sees("Mock Quest");
    t.sees("Mock Racer");

    // A second instance must not disturb the first.
    let mut second = start();
    second.sees("already running");
    assert!(!second.child.wait().unwrap().success());

    // Install and play the Linux game.
    t.click("Mock Racer");
    t.sees("↓ Install");
    t.press(&[ENTER]);
    t.sees("Install Mock Racer");
    t.sees("needs");
    t.press(&[ENTER]);
    t.sees("Mock Racer is ready");
    t.sees("▶ Play");
    t.press(&[ENTER]);
    t.sees("Mock Racer: running");
    t.loses("Mock Racer: running");
    t.sees("s played, last today");
    t.click("Manage");
    t.click("Show log");
    t.sees("mock racer started");
    t.press(&[ESC]);

    // Install the Windows game, damage it and repair it.
    t.press(&["1"]);
    t.click("Mock Quest");
    t.sees("↓ Install");
    t.press(&[ENTER]);
    t.sees("needs");
    t.press(&[ENTER]);
    t.sees("Mock Quest is ready");
    t.press(&[ENTER]);
    t.sees("Proton is missing");
    t.press(&[ESC]);
    let games = dir.path().join("home/Games/gogtty");
    let quest = std::fs::read_dir(&games)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.join("goggame-1001.info").exists())
        .expect("installed files");
    std::fs::write(quest.join("goggame-1001.info"), "damaged").unwrap();
    t.press(&["m"]);
    t.click("Verify");
    t.press(&["4"]);
    t.sees("Repaired 1 file");

    // A new build appears.
    server.0.lock().unwrap().build = 1;
    t.click("Check for updates");
    t.sees("1 game has an update");
    t.press(&["1"]);
    t.click("Mock Quest");
    t.sees("↑ Update");
    t.click("↑ Update");
    t.loses("↑ Update");
    t.press(&["4"]);
    t.sees("Updated");

    // The library is there after a restart, also without the server.
    t.keys("\x03");
    t.exits();
    let offline: Vec<(&str, &str)> = env
        .iter()
        .map(|(k, v)| (*k, if *k == "GOGTTY_TEST_SERVER" { "http://127.0.0.1:9" } else { *v }))
        .collect();
    let mut t = Tui::start(&[], (120, 40), &offline);
    t.sees("Mock Quest");
    t.sees("Cannot reach 127.0.0.1");
    t.click("Mock Racer");
    t.sees("▶ Play");
    t.press(&[ENTER]);
    t.sees("Mock Racer: running");
    t.loses("Mock Racer: running");

    // Uninstall, keeping files the game wrote.
    let racer = std::fs::read_dir(&games)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.join("start.sh").exists())
        .unwrap();
    std::fs::write(racer.join("save.dat"), "mine").unwrap();
    t.press(&["m"]);
    t.click("Uninstall…");
    t.click("Remove the game");
    t.sees("Uninstalled");
    t.sees("Not installed");
    assert!(!racer.join("start.sh").exists());
    assert_eq!(std::fs::read_to_string(racer.join("save.dat")).unwrap(), "mine");

    // Signing out removes the token.
    let token = dir.path().join("data/gogtty/auth.json");
    assert!(token.exists());
    t.press(&["6", ENTER]);
    t.sees("Sign out of GOG?");
    t.press(&[ENTER]);
    t.sees("Signed out");
    assert!(!token.exists());
    t.press(&[LEFT]);
    t.keys("\x03");
    t.exits();
}

/// Sign in and install the Linux game. Ends on its page.
#[cfg(unix)]
fn with_racer(env: &[(&str, &str)]) -> Tui {
    let mut t = Tui::start(&[], (120, 40), env);
    t.sees("Welcome");
    t.press(&[ENTER, DOWN, ENTER]);
    t.sees("Scan the code with a phone");
    phone_signs_in(&t.text());
    t.sees("signed in as");
    t.press(&[ENTER, ENTER, DOWN, ENTER, ENTER]);
    t.sees("Mock Racer");
    t.click("Mock Racer");
    t.sees("Install");
    t.press(&[ENTER]);
    t.sees("needs");
    t.press(&[ENTER]);
    t.sees("Mock Racer is ready");
    t
}

/// Friends see the game while it runs, unless the user does not want that.
#[cfg(unix)]
#[test]
fn friends_see_the_running_game() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = mock::Mock::new();
    let base = rt.block_on(server.clone().serve(0));
    let dir = tempfile::tempdir().unwrap();
    let mut env = fresh_user(dir.path(), &base);
    env.push(("MOCK_GAME".into(), "sleep 7".into()));
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let mut t = with_racer(&env);
    let status = || server.0.lock().unwrap().social.status.clone();
    let game = Some("1002".to_owned());
    assert!(status().is_empty());
    t.press(&[ENTER]);
    t.until("the online status", |_| status() == [game.clone()]);
    t.sees("Mock Racer: running");
    t.until("its end", |_| status() == [game.clone(), None]);
    t.loses("Mock Racer: running");

    t.press(&["6"]);
    t.click("Show what I play");
    t.until("the setting", |s| s.lines().any(|l| l.contains("Show what I") && l.contains("Off")));
    t.press(&["1"]);
    t.sees("Mock Racer");
    t.click("Mock Racer");
    t.sees("▶ Play");
    t.press(&[ENTER]);
    t.sees("Mock Racer: running");
    t.loses("Mock Racer: running");
    assert_eq!(status().len(), 2);
    t.keys("\x03");
    t.exits();
}

/// Time counts without a network, and after gogtty was closed. GOG hears about
/// it as soon as possible.
#[cfg(unix)]
#[test]
fn playtime_without_network() {
    use gog_core::{db::Db, util::now};
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = mock::Mock::new();
    let base = rt.block_on(server.clone().serve(0));
    let dir = tempfile::tempdir().unwrap();
    let mut env = fresh_user(dir.path(), &base);
    env.push(("MOCK_GAME".into(), "sleep 4".into()));
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let mut t = with_racer(&env);
    t.keys("\x03");
    t.exits();

    let mut offline = env.clone();
    offline.push(("GOGTTY_TEST_SERVER", "http://127.0.0.1:9"));
    // The shell keeps the terminal open after gogtty has ended.
    let line = format!("{}; echo closed; sleep 60", env!("CARGO_BIN_EXE_gogtty"));
    let mut t = Tui::run(Path::new("/bin/sh"), &["-c", &line], (120, 40), &offline);
    t.sees("Mock Racer");
    t.click("Mock Racer");
    t.sees("Not played yet");
    t.press(&[ENTER]);
    t.sees("Mock Racer: running");
    let db = Db::open(&dir.path().join("data/gogtty/library.db")).unwrap();
    t.until("the time to count", |_| !db.playtimes().unwrap().is_empty());
    t.keys("\x03");
    t.sees("closed");
    let ended = || db.ended_sessions("42", now()).unwrap();
    assert!(ended().is_empty(), "the game still runs");
    t.until("the end of the game", |_| !ended().is_empty());
    let session = ended().remove(0);
    assert!((3..10).contains(&session.seconds), "{session:?}");
    assert_eq!(db.playtimes().unwrap()["1002"].seconds, session.seconds);
    assert!(server.0.lock().unwrap().sessions.is_empty());

    // Nobody wants to wait an hour for this test.
    db.add_playtime("1002", Some("42"), Some(session.id), 3600, now()).unwrap();
    db.end_session(session.id).unwrap();
    let mut t = Tui::start(&[], (120, 40), &env);
    t.until("the report", |_| ended().is_empty());
    let body = serde_json::json!({"session_date": session.start, "time": 60});
    assert_eq!(server.0.lock().unwrap().sessions, [("1002".to_owned(), body)]);
    t.sees("Mock Racer");
    t.click("Mock Racer");
    t.sees("1h 00m played, last today");
    t.keys("\x03");
    t.exits();
}

/// The same on Windows, where games run without help.
#[cfg(windows)]
#[test]
fn whole_life_of_a_windows_game() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = mock::Mock::new();
    let base = rt.block_on(server.clone().serve(0));
    let dir = tempfile::tempdir().unwrap();
    let env = fresh_user(dir.path(), &base);
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let mut t = Tui::start(&[], (120, 40), &env);
    t.sees("Welcome");
    t.press(&[ENTER, DOWN, ENTER]);
    t.sees("Scan the code with a phone");
    phone_signs_in(&t.text());
    t.sees("signed in as");
    t.press(&[ENTER, ENTER]);
    t.sees("missing");
    t.sees("Continue without achievements");
    t.press(&[DOWN, ENTER, ENTER]);
    t.sees("Mock Quest");
    let mut second = Tui::start(&[], (120, 40), &env);
    second.sees("already running");
    // The window would close with gogtty, so it stays for reading.
    second.sees("Press Enter to close");
    second.press(&[ENTER]);
    assert!(!second.child.wait().unwrap().success());

    t.click("Mock Quest");
    t.sees("↓ Install");
    t.press(&[ENTER]);
    t.sees("needs");
    t.press(&[ENTER]);
    t.sees("Mock Quest is ready");
    t.sees("▶ Play");
    let games = dir.path().join("home/Games/gogtty");
    let mut folders = std::fs::read_dir(&games).unwrap().flatten().map(|e| e.path());
    let quest = folders.find(|p| p.join("goggame-1001.info").exists()).expect("installed files");

    // The file from the server is no program.
    t.press(&[ENTER]);
    t.sees("could not start");
    // This one ends at once, because it does not know the arguments.
    let system = std::env::var("SystemRoot").unwrap();
    let ping = Path::new(&system).join(r"System32\PING.EXE");
    std::fs::copy(ping, quest.join(r"bin\quest.exe")).unwrap();
    t.click("Options");
    t.click("Environment");
    t.press(&["A", "=", "B", ENTER]);
    t.click("Play");
    t.sees("Mock Quest ended after 0s with code 1");
    t.sees("last today");
    t.click("Manage");
    t.click("Show log");
    t.sees("[gogtty] ended with code 1");
    t.press(&[ESC]);

    t.press(&["m"]);
    t.click("Verify");
    t.press(&["4"]);
    t.sees("Repaired 1 file");
    server.0.lock().unwrap().build = 1;
    t.click("Check for updates");
    t.sees("1 game has an update");
    t.press(&["1"]);
    t.click("Mock Quest");
    t.sees("↑ Update");
    t.click("↑ Update");
    t.loses("↑ Update");
    t.press(&["4"]);
    t.sees("Updated");

    std::fs::write(quest.join("save.dat"), "mine").unwrap();
    t.press(&["1"]);
    t.click("Mock Quest");
    t.press(&["m"]);
    t.click("Uninstall…");
    t.click("Remove the game");
    t.sees("Uninstalled");
    assert!(!quest.join("goggame-1001.info").exists());
    assert_eq!(std::fs::read_to_string(quest.join("save.dat")).unwrap(), "mine");

    let token = dir.path().join("data/gogtty/auth.json");
    assert!(token.exists());
    t.press(&["6", ENTER]);
    t.sees("Sign out of GOG?");
    t.press(&[ENTER]);
    t.sees("Signed out");
    assert!(!token.exists());
    t.press(&[LEFT]);
    t.keys("\x03");
    t.exits();
}

#[test]
fn friends_and_their_profiles() {
    let mut t = Tui::start(&["--demo"], (120, 44), &[]);
    t.sees("Library  23");
    // One request and two unread messages.
    t.until("badge", |s| s.lines().any(|l| l.contains("Friends") && l.contains('3')));
    t.keys("5");
    t.sees("Friend requests");
    t.sees("Plays Lanternfall, Chapter 3");
    t.press(&[DOWN, DOWN, ENTER]);
    t.sees("On GOG since");
    t.sees("Friends since 17 February 2024");
    t.sees("Recently played");
    t.sees("Earned 4 achievements in");
    // The text is reached from the tabs, its first link opens a game.
    t.press(&[DOWN, ENTER]);
    t.until("a game", |s| s.contains("Buy for") || s.contains("Achievements"));
    t.keys(ESC);
    t.sees("Recently played");
    t.click("Games");
    t.sees("in your library");
    t.press(&[DOWN, DOWN, ENTER]);
    t.until("a game", |s| s.contains("Time to beat"));
    t.keys(ESC);
    t.sees("in your library");
    // Sorting, with a key and with the mouse.
    t.keys("s");
    t.sees("Sort by");
    t.press(&[DOWN, DOWN, DOWN, ENTER]);
    t.sees("Sort: Title");
    let titles = |t: &Tui| -> Vec<String> {
        let screen = t.text();
        let rows = screen.lines().filter(|l| l.contains(" ago"));
        rows.map(|l| l[l.len() / 5..].trim_start_matches([' ', '●', '▌']).to_owned()).collect()
    };
    let by_title = titles(&t);
    assert!(by_title.len() > 5 && by_title.is_sorted(), "{by_title:#?}");
    t.click("Sort: Title");
    t.sees("Sort by");
    t.press(&[DOWN, ENTER]);
    t.sees("Sort: In your library");
    let screen = t.text();
    let mine: Vec<bool> =
        screen.lines().filter(|l| l.contains(" ago")).map(|l| l.contains('●')).collect();
    assert!(mine[0] && !mine[mine.len() - 1] && mine.is_sorted_by(|a, b| a >= b), "{screen}");
    // To a friend of the friend and back.
    t.press(&[UP, RIGHT]);
    t.sees("friend of yours");
    t.press(&[DOWN, ENTER]);
    t.sees("pixelwitch   ● Offline");
    t.keys(ESC);
    t.sees("Marlow_77   ● Plays Lanternfall");
    // Somebody whose profile needs the website.
    t.click("RustyCompass");
    t.sees("More on gog.com");
    t.click("Games");
    t.sees("More on gog.com");
    t.click("Sign in on gog.com");
    t.sees("in your library");
    t.click("Profile");
    t.sees("Recently played");
    // Even the website does not show everything.
    t.click("← All friends");
    t.click("tea.and.dice");
    t.sees("On GOG since");
    t.click("Games");
    t.sees("hides their games");
}

#[test]
fn friend_requests() {
    let mut t = Tui::start(&["--demo"], (120, 44), &[]);
    t.sees("Library  23");
    t.keys("5");
    t.sees("Friend requests");
    t.press(&[ENTER]);
    t.sees("Accept request");
    t.sees("On GOG since");
    // The first button accepts.
    t.press(&[ENTER]);
    t.sees("You and NightHeron are friends now");
    t.sees("Remove friend…");
    t.press(&[ESC]);
    t.sees("Friends  5");
    t.loses("Friend requests");
    // The profile comes first, then the request.
    t.click("Add friend");
    t.sees("You see the profile before");
    t.press(&["a", " ", "b", ENTER]);
    t.sees("not a GOG user name");
    t.keys("\x15");
    t.paste("https://www.gog.com/u/MOONWHALE");
    t.press(&[ENTER]);
    t.sees("On GOG since");
    t.sees("moonwhale");
    t.press(&[ENTER]);
    t.sees("Request sent");
    t.press(&[ESC]);
    t.sees("Has not answered yet");
    t.click("old_kettle");
    t.click("Cancel request");
    t.sees("Request to old_kettle cancelled");
    t.sees("+ Add friend");
    t.press(&[ESC]);
    t.loses("old_kettle");
    t.click("Add friend");
    t.press(&["n", "o", "b", "o", "d", "y", ENTER]);
    t.sees("There is no GOG user called nobody");
    t.press(&[ESC]);
    t.sees("Waiting for an answer");
    // The safe answer is selected when removing somebody.
    t.click("SaltyCaptain");
    t.click("Remove friend…");
    t.sees("Remove SaltyCaptain?");
    t.press(&[ENTER]);
    t.loses("Remove SaltyCaptain?");
    t.click("Remove friend…");
    t.press(&[UP, ENTER]);
    t.sees("no longer your friend");
    t.sees("Add friend");
    t.press(&[ESC]);
    t.sees("Friends  4");
}

#[test]
fn chat_in_the_demo() {
    let mut t = Tui::start(&["--demo"], (100, 30), &[]);
    t.sees("Library  23");
    t.keys("5");
    t.sees("2 new");
    // Somebody with unread messages opens as a chat.
    t.press(&[DOWN, ENTER]);
    t.sees("It is lovely.");
    // Keys that are shortcuts elsewhere are text here.
    for key in ["q", "1", "?", "r", "/", " ", "ä"] {
        t.keys(key);
    }
    t.paste(if cfg!(windows) { "two lines" } else { "two\nlines" });
    t.sees("> q1?r/ ätwo lines");
    assert!(!t.text().contains("Quit gogtty?"));
    t.press(&[ENTER]);
    t.until("sent", |s| s.contains("  q1?r/ ätwo lines") && s.contains("Message to pixelwitch"));
    // The answer comes by itself. Elsewhere it is a note and a badge.
    t.sees("Ha, same here!");
    t.press(&["y", "o", ENTER, ESC]);
    std::thread::sleep(Duration::from_millis(100));
    t.press(&["1"]);
    t.sees("Library  23");
    t.sees("pixelwitch: Sounds good.");
    t.keys("5");
    t.sees(" new");
    t.press(&[ENTER]);
    t.sees("  yo");
    t.press(&[ESC, ESC]);
    t.loses(" new ");
}

/// What a phone does with the page behind the QR code.
fn phone_signs_in(screen: &str) {
    let url = screen.split_whitespace().find(|w| w.starts_with("http://")).expect("an address");
    let (host, path) = url["http://".len()..].split_once('/').unwrap();
    let send = |method: &str, host_name: &str, path: &str, body: &str| {
        let mut s = std::net::TcpStream::connect(host).unwrap();
        write!(
            s,
            "{method} /{path} HTTP/1.1\r\nHost: {host_name}\r\nConnection: close\r\n\
             Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut answer = String::new();
        s.read_to_string(&mut answer).unwrap();
        answer
    };
    let page = send("GET", host, path, "");
    assert!(page.starts_with("HTTP/1.1 200") && page.contains("https://login.gog.com/auth?"));
    assert!(send("GET", host, "", "").starts_with("HTTP/1.1 404"));
    assert!(send("GET", "evil.test", path, "").starts_with("HTTP/1.1 404"));
    let form = |code: &str| {
        format!("address=https%3A%2F%2Fembed.gog.com%2Fon_login_success%3Fcode%3D{code}%26a%3Db")
    };
    let wrong = send("POST", host, path, "address=https%3A%2F%2Fevil.test%2F%3Fcode%3D%3Cb%3E");
    assert!(wrong.starts_with("HTTP/1.1 400") && !wrong.contains("evil"), "{wrong}");
    assert!(send("POST", host, path, &form("bad-code")).contains("did not accept"));
    assert!(send("POST", host, path, &form("good-code")).contains("gogtty is signed in"));
    // The page is gone afterwards.
    std::thread::sleep(Duration::from_millis(300));
    assert!(std::net::TcpStream::connect(host).is_err());
}

/// The real backend against the stand-in server, with live news.
#[test]
fn chat_with_the_server() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = mock::Mock::new();
    let base = rt.block_on(server.clone().serve(0));
    let dir = tempfile::tempdir().unwrap();
    let env = fresh_user(dir.path(), &base);
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let mut t = Tui::start(&[], (120, 40), &env);
    t.sees("Welcome");
    t.press(&[ENTER, DOWN, ENTER]);
    t.sees("Scan the code with a phone");
    t.paste("https://embed.gog.com/on_login_success?origin=client&code=good-code");
    t.press(&[ENTER]);
    t.sees("signed in as");
    t.press(&[ENTER, ENTER]);
    t.sees("missing");
    t.press(&[DOWN, ENTER, ENTER]);
    t.sees("Mock Quest");
    let posts = || server.lock().social.posts;

    t.keys("5");
    t.sees("Eve");
    t.sees("Plays Mock Quest, Level 2");
    t.sees("1 new");
    t.click("Ada");
    t.sees("Old message 60");
    // The user on the right, the friend on the left.
    assert!(t.column("You ") > 100 && t.column("Old message 59") > 100, "{}", t.text());
    assert!(t.column("Ada  1") < 30 && t.column("Old message 60") < 30, "{}", t.text());
    t.until("marked as read", |_| server.lock().social.unread == 0);
    // Older messages arrive while scrolling up.
    for _ in 0..12 {
        t.keys("\x1b[5~");
    }
    t.until("the first message", |s| s.lines().any(|l| l.trim_end().ends_with("Old message 1")));
    t.press(&["H", "i", ENTER]);
    t.until("sent", |s| posts() == 1 && s.contains("  Hi"));
    server.ada_says("Hello from the other side");
    t.sees("Hello from the other side");
    t.until("read again", |_| server.lock().social.unread == 0);

    // Text that could not be sent goes back into the field.
    server.lock().social.broken = true;
    t.press(&["o", "h", ENTER]);
    t.sees("Not sent: ");
    t.sees("> oh");
    assert_eq!(posts(), 2, "never sent twice");

    // News while another page is open.
    t.press(&[ESC]);
    std::thread::sleep(Duration::from_millis(100));
    t.press(&["1"]);
    t.sees("Mock Racer");
    server.ada_says("Are you \u{1b}[31mthere?");
    t.sees("Ada: Are you [31mthere?");

    // A stranger, found by name. The request really reaches the server.
    t.keys("5");
    t.click("Add friend");
    t.press(&["b", "o", "b", ENTER]);
    t.sees("+ Add friend");
    t.press(&[ENTER]);
    t.sees("Friend request sent to Bob");
    assert_eq!(server.lock().social.sent, ["9"]);
    t.press(&[ESC]);
    t.click("Eve");
    t.click("Decline");
    t.sees("Request from Eve declined");
    assert!(server.lock().social.received.is_empty());
    t.press(&[ESC]);
    // Without the website, friends are strangers.
    t.click("zoe");
    t.sees("More on gog.com");
    t.sees("Sign in on gog.com");
    t.keys("\x03");
    t.exits();
}

/// Friends show more after signing in on the website. A script stands in for
/// the browser window.
#[cfg(unix)]
#[test]
fn profiles_with_the_website() {
    use std::os::unix::fs::PermissionsExt;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = mock::Mock::new();
    let base = rt.block_on(server.clone().serve(0));
    // The browser is looked for next to the program.
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let program = dir.path().join("gogtty");
    std::fs::hard_link(env!("CARGO_BIN_EXE_gogtty"), &program).unwrap();
    let browser = dir.path().join("gogtty-browser");
    let script = format!(
        "#!/bin/sh\nwhile [ \"$1\" != --session ]; do shift; done\nprintf '{}' > \"$2\"\n",
        mock::social::SESSION
    );
    std::fs::write(&browser, script).unwrap();
    std::fs::set_permissions(&browser, PermissionsExt::from_mode(0o755)).unwrap();
    let env = fresh_user(dir.path(), &base);
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let mut t = Tui::run(&program, &[], (120, 40), &env);
    t.sees("Welcome");
    t.press(&[ENTER, DOWN, ENTER]);
    t.sees("Scan the code with a phone");
    t.paste("https://embed.gog.com/on_login_success?origin=client&code=good-code");
    t.press(&[ENTER]);
    t.sees("signed in as");
    t.press(&[ENTER, ENTER]);
    t.sees("missing");
    t.press(&[DOWN, ENTER, ENTER]);
    t.sees("Mock Quest");
    t.keys("5");
    t.sees("Plays Mock Quest");
    t.click("My profile");
    t.sees("More on gog.com");
    t.click("Sign in on gog.com");
    t.sees("You see profiles like on gog.com now");
    t.sees("Recently played");
    t.press(&[ESC]);
    t.click("zoe");
    t.sees("Recently played");
    t.click("Games");
    t.sees("Another Quest");
    // The session ends on the server. The button is back.
    server.lock().social.logged_out = true;
    t.keys("r");
    t.sees("More on gog.com");
    t.click("Sign in on gog.com");
    t.sees("You are not signed in on gog.com");
    server.lock().social.logged_out = false;
    t.click("Sign in on gog.com");
    t.sees("Another Quest");
    let session = dir.path().join("data/gogtty/website-session");
    assert!(session.exists());
    // Signing out forgets it.
    t.keys("6");
    t.click("GOG account");
    t.sees("Sign out of GOG?");
    t.press(&[ENTER]);
    t.until("signed out", |_| !session.exists());
}

/// Without live news, an open chat asks for messages.
#[test]
fn chat_without_live_news() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = mock::Mock::new();
    server.lock().social.deaf = true;
    let base = rt.block_on(server.clone().serve(0));
    let dir = tempfile::tempdir().unwrap();
    let env = fresh_user(dir.path(), &base);
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let mut t = Tui::start(&[], (120, 40), &env);
    t.sees("Welcome");
    t.press(&[ENTER, DOWN, ENTER]);
    t.sees("Scan the code with a phone");
    t.paste("https://embed.gog.com/on_login_success?origin=client&code=good-code");
    t.press(&[ENTER]);
    t.sees("signed in as");
    t.press(&[ENTER, ENTER]);
    t.sees("missing");
    t.press(&[DOWN, ENTER, ENTER]);
    t.sees("Mock Quest");
    t.keys("5");
    t.sees("1 new");
    t.click("Ada");
    t.sees("Old message 60");
    t.press(&["H", "i", ENTER]);
    t.until("sent", |s| s.contains("  Hi") && !s.contains("sending"));
    server.ada_says("Nobody announced this");
    t.sees("Nobody announced this");
}

/// The console path with a stand-in for gamescope: the UI lets go of the
/// terminal, the game runs, the UI comes back.
#[cfg(unix)]
#[test]
fn console_round_trip() {
    use std::os::unix::fs::PermissionsExt;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let base = rt.block_on(mock::Mock::new().serve(0));
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let log = dir.path().join("gamescope.args");
    let script = format!(
        "#!/bin/sh\necho \"$@\" > {}\nwhile [ \"$1\" != -- ]; do shift; done\nshift\nexec \"$@\"\n",
        log.display()
    );
    std::fs::write(bin.join("gamescope"), script).unwrap();
    std::fs::set_permissions(bin.join("gamescope"), PermissionsExt::from_mode(0o755)).unwrap();

    let mut env = fresh_user(dir.path(), &base);
    env.retain(|(k, _)| k != "DISPLAY");
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    for (k, v) in [
        ("PATH", path.as_str()),
        ("TERM", "linux"),
        ("GOGTTY_TEST_CONSOLE", "tty99"),
        ("MOCK_GAME", "sleep 2"),
    ] {
        env.push((k.into(), v.into()));
    }
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let mut t = Tui::start(&[], (120, 40), &env);
    t.sees("Welcome");
    t.press(&[ENTER, DOWN, ENTER]);
    t.sees("Scan the code with a phone");
    phone_signs_in(&t.text());
    t.sees("signed in as");
    t.press(&[ENTER, ENTER, DOWN, ENTER, ENTER]);
    t.sees("Console tty99");
    t.click("Mock Racer");
    t.sees("Install");
    t.press(&[ENTER]);
    t.sees("needs");
    t.press(&[ENTER]);
    t.sees("Mock Racer is ready");
    let on_alternate = |t: &Tui| t.screen.lock().unwrap().parser.screen().alternate_screen();
    assert!(on_alternate(&t));
    t.press(&[ENTER]);
    t.until("terminal released", |_| !on_alternate(&t));
    // Keys typed into the game must not reach the UI.
    t.press(&["q", "4"]);
    t.until("terminal taken back", |_| on_alternate(&t));
    t.sees("s played, last today");
    assert!(!t.text().contains("Quit gogtty?"));
    let args = std::fs::read_to_string(&log).unwrap();
    assert!(args.starts_with("--backend drm"), "{args}");
    assert!(!args.contains(" -s "), "{args}");
    // Values of a single game reach gamescope.
    std::fs::remove_file(&log).unwrap();
    t.click("Options");
    t.click("Mouse speed");
    t.sees("Use general setting (100%)");
    t.press(&[DOWN, DOWN, ENTER]);
    t.until("mouse", |s| s.lines().any(|l| l.contains("Mouse speed") && l.contains("50%")));
    t.click("Frame rate limit");
    t.press(&[DOWN, DOWN, ENTER]);
    t.until("rate", |s| s.lines().any(|l| l.contains("Frame rate limit") && l.contains("30")));
    t.click("Play");
    t.until("terminal released", |_| !on_alternate(&t));
    t.until("terminal taken back", |_| on_alternate(&t));
    let args = std::fs::read_to_string(&log).unwrap();
    assert!(args.contains(" -s 0.50 "), "{args}");
    std::thread::sleep(Duration::from_millis(500));
    t.press(&[ESC]);
    t.sees("Library  2");
    t.keys("\x03");
    t.exits();
}
