//! gogtty: an unofficial GOG client for the terminal.

mod app;
mod art;
mod demo;
mod draw;
mod images;
mod input;
mod live;
mod msg;
mod phone;
mod pixels;
mod queue;
mod settings;
mod theme;

use std::io::{IsTerminal, stdout};
use std::process::ExitCode;
use std::time::Duration;

use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event as Input, EventStream,
};
use crossterm::terminal::{
    Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, SetTitle, disable_raw_mode,
    enable_raw_mode,
};
use crossterm::{cursor, execute};
use futures::StreamExt;
use gog_core::paths::Paths;
use gog_run::session::Session;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui_image::picker::Picker;
use tokio::sync::mpsc::unbounded_channel;

use app::App;
use art::Canvas;
use images::Images;
use theme::Theme;

const USAGE: &str = "\
gogtty, an unofficial GOG client for the terminal

Usage: gogtty [OPTION]

Everything is available inside the program, no option is needed.

  --demo        show invented games, without network and account
  --demo-setup  the same, starting with the first-run setup
  --version     print the version
  --help        print this text";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let demo = match args[..] {
        [] => None,
        ["--demo"] => Some(false),
        ["--demo-setup"] => Some(true),
        // Started by gogtty itself, inside gamescope.
        #[cfg(unix)]
        ["session", plan] => {
            return ExitCode::from(gog_run::supervisor::run(plan.as_ref()).clamp(0, 255) as u8);
        }
        // Started by gogtty itself, for the pages of GOG.
        #[cfg(windows)]
        ["browser", ..] => {
            let args = std::env::args().skip(2);
            return ExitCode::from(gog_run::webview::run(args).clamp(0, 255) as u8);
        }
        ["--version" | "-V"] => {
            println!("gogtty {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        ["--help" | "-h"] => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    if !stdout().is_terminal() || !std::io::stdin().is_terminal() {
        eprintln!("gogtty has to run in a terminal");
        return ExitCode::from(2);
    }
    let result = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())
        .and_then(|rt| {
            let result = rt.block_on(run(demo));
            // Do not wait for transfers that are being cut off.
            rt.shutdown_timeout(Duration::from_secs(1));
            result
        });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("gogtty: {e}");
            #[cfg(windows)]
            if gog_run::process::owns_terminal() {
                eprintln!("\nPress Enter to close this window.");
                let _ = std::io::stdin().read_line(&mut String::new());
            }
            ExitCode::FAILURE
        }
    }
}

fn enter() -> std::io::Result<()> {
    enable_raw_mode()?;
    execute!(stdout(), EnterAlternateScreen, EnableMouseCapture, SetTitle("gogtty"), cursor::Hide)?;
    // Pasted text arrives as ordinary keys on Windows.
    if cfg!(windows) { Ok(()) } else { execute!(stdout(), EnableBracketedPaste) }
}

fn leave() {
    let _ = execute!(
        stdout(),
        // On a console this also removes the pictures.
        Clear(ClearType::All),
        DisableMouseCapture,
        LeaveAlternateScreen,
        cursor::Show
    );
    if !cfg!(windows) {
        let _ = execute!(stdout(), DisableBracketedPaste);
    }
    let _ = disable_raw_mode();
}

/// Restores the terminal even if the program panics or returns early.
struct Guard;

impl Drop for Guard {
    fn drop(&mut self) {
        leave();
    }
}

fn start_log(paths: &Paths) -> std::io::Result<()> {
    let path = paths.log();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if path.metadata().is_ok_and(|m| m.len() > 2_000_000) {
        std::fs::rename(&path, path.with_extension("old"))?;
    }
    let file = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    let filter = tracing_subscriber::EnvFilter::try_from_env("GOGTTY_LOG")
        .unwrap_or_else(|_| "warn,gog_core=info,gog_run=info,gogtty=info".into());
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(std::sync::Mutex::new(file))
        .init();
    Ok(())
}

/// Completes when the system wants gogtty to end.
#[cfg(unix)]
fn asked_to_end() -> std::io::Result<impl Future<Output = ()>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate())?;
    let mut hup = signal(SignalKind::hangup())?;
    Ok(async move {
        tokio::select! {
            _ = term.recv() => {}
            _ = hup.recv() => {}
        }
    })
}

/// Completes when the terminal window closes or Windows shuts down.
#[cfg(windows)]
fn asked_to_end() -> std::io::Result<impl Future<Output = ()>> {
    use tokio::signal::windows::{ctrl_close, ctrl_logoff, ctrl_shutdown};
    let (mut close, mut logoff, mut shutdown) = (ctrl_close()?, ctrl_logoff()?, ctrl_shutdown()?);
    Ok(async move {
        tokio::select! {
            _ = close.recv() => {}
            _ = logoff.recv() => {}
            _ = shutdown.recv() => {}
        }
    })
}

async fn run(demo: Option<bool>) -> Result<(), String> {
    let session = Session::detect();
    let console = session.is_tty() || std::env::var("TERM").is_ok_and(|t| t == "linux");
    let (request_tx, request_rx) = unbounded_channel();
    let (event_tx, mut events) = unbounded_channel();

    let mut lock = None;
    let settings = if let Some(fresh) = demo {
        let backend = demo::Demo::new(event_tx, fresh);
        let settings = backend.settings();
        tokio::spawn(backend.run(request_rx));
        settings
    } else {
        let paths = Paths::from_env().map_err(|e| e.to_string())?;
        // Two instances would fight over downloads and the login token.
        lock = Some(single_instance(&paths)?);
        start_log(&paths).map_err(|e| format!("{}: {e}", paths.log().display()))?;
        let backend =
            live::Live::new(paths, session.clone(), event_tx).map_err(|e| e.to_string())?;
        let settings = backend.settings();
        tokio::spawn(backend.run(request_rx));
        settings
    };

    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        leave();
        hook(info);
    }));
    let guard = Guard;
    enter().map_err(|e| e.to_string())?;
    // Asks the terminal for its abilities, so it has to happen before anything
    // else reads from it.
    let mut painter = None;
    let canvas = if console {
        painter = open_painter(&session);
        painter.as_ref().map_or(Canvas::Blocks, |p| Canvas::Pixels(p.cell().0, p.cell().1))
    } else {
        Canvas::Terminal(Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks()))
    };
    let mut returned = match (&painter, &session) {
        (Some(_), Session::Tty(tty)) => Some(gog_run::framebuffer::watch(tty)),
        _ => None,
    };
    let theme = if console { Theme::console() } else { Theme::desktop() };

    let mut terminal = Terminal::new(CrosstermBackend::new(stdout())).map_err(|e| e.to_string())?;
    let mut app = App::new(request_tx, theme, Images::new(canvas), session.clone(), settings);
    let mut input = Some(EventStream::new());
    let mut pointer = Pointer::open(&session);
    let end = asked_to_end().map_err(|e| e.to_string())?;
    tokio::pin!(end);

    while !app.quit {
        pointer.speed(app.settings.mouse_ui);
        if input.is_some() {
            let frame = terminal
                .draw(|f| {
                    app.draw(f);
                    pointer.draw(f);
                })
                .map_err(|e| e.to_string())?;
            if let Some(p) = &mut painter {
                p.paint(frame.buffer, &app.pictures);
            }
        }
        let deadline = app.deadline();
        tokio::select! {
            event = events.recv() => match event {
                Some(event) => app.on_event(event),
                None => return Err("the backend stopped, see the log".into()),
            },
            key = async {
                match &mut input {
                    Some(i) => i.next().await,
                    None => std::future::pending().await,
                }
            } => match key {
                Some(Ok(key)) => {
                    if let (Input::Resize(w, h), Some(p)) = (&key, &mut painter) {
                        // Another font on the console.
                        app.images.canvas = if p.resize((*w, *h).into()) {
                            Canvas::Pixels(p.cell().0, p.cell().1)
                        } else {
                            Canvas::Blocks
                        };
                        app.images.clear();
                    }
                    handle(&mut app, &key);
                }
                Some(Err(e)) => return Err(e.to_string()),
                // The terminal is gone.
                None => break,
            },
            Some(()) = async {
                match &mut returned {
                    Some(r) => r.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                if let Some(p) = &mut painter {
                    p.forget();
                }
            }
            Some(mouse) = pointer.next(terminal.size().unwrap_or_default()) => {
                if input.is_some() {
                    app.on_mouse(&mouse);
                }
            }
            () = async {
                match deadline {
                    Some(d) => tokio::time::sleep_until(d.into()).await,
                    None => std::future::pending().await,
                }
            } => app.on_tick(),
            () = &mut end => break,
        }
        // Progress and covers come in bursts, one redraw is enough for them.
        while let Ok(event) = events.try_recv() {
            app.on_event(event);
        }
        app.tidy();
        if let Some(ack) = app.terminal.suspend.take() {
            input = None;
            pointer = Pointer::closed();
            leave();
            let _ = ack.send(());
        }
        if std::mem::take(&mut app.terminal.resume) {
            enter().map_err(|e| e.to_string())?;
            // `Terminal::clear` would ask for the cursor position, and the
            // answer can get lost right after a game.
            execute!(stdout(), Clear(ClearType::All)).map_err(|e| e.to_string())?;
            terminal = Terminal::new(CrosstermBackend::new(stdout())).map_err(|e| e.to_string())?;
            app.images.clear();
            if let Some(p) = &mut painter {
                p.forget();
            }
            input = Some(EventStream::new());
            pointer = Pointer::open(&session);
        }
    }
    drop(guard);
    drop(lock);
    Ok(())
}

fn handle(app: &mut App, input: &Input) {
    match input {
        Input::Key(k) => app.on_key(*k),
        Input::Mouse(m) => app.on_mouse(m),
        Input::Paste(text) => app.on_paste(text),
        _ => {}
    }
}

fn open_painter(session: &Session) -> Option<pixels::Painter> {
    let Session::Tty(tty) = session else { return None };
    let framebuffer = gog_run::framebuffer::Framebuffer::open(tty)?;
    let (width, height) = crossterm::terminal::size().ok()?;
    pixels::Painter::new(framebuffer, (width, height).into())
}

fn single_instance(paths: &Paths) -> Result<std::fs::File, String> {
    let mut open = std::fs::File::options();
    open.write(true).create(true).truncate(false);
    let file = open.open(paths.runtime.join("lock")).map_err(|e| e.to_string())?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => {
            Err("another gogtty is already running, maybe on another console".into())
        }
        Err(std::fs::TryLockError::Error(e)) => Err(e.to_string()),
    }
}

/// The mouse on the Linux console, where the terminal does not report it.
struct Pointer {
    mouse: Option<gog_run::mouse::Mouse>,
}

impl Pointer {
    fn open(session: &Session) -> Self {
        match session {
            Session::Tty(tty) => Self { mouse: gog_run::mouse::Mouse::open(tty) },
            _ => Self::closed(),
        }
    }

    fn closed() -> Self {
        Self { mouse: None }
    }

    fn speed(&mut self, percent: u32) {
        if let Some(m) = &mut self.mouse {
            m.speed = percent.clamp(1, 1000) as i32;
        }
    }

    async fn next(&mut self, size: ratatui::layout::Size) -> Option<crossterm::event::MouseEvent> {
        use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
        use gog_run::mouse::Change;
        let Some(mouse) = &mut self.mouse else { return std::future::pending().await };
        let change = mouse.next(size.width, size.height).await;
        let kind = match change {
            Change::Moved => MouseEventKind::Moved,
            Change::Left => MouseEventKind::Down(MouseButton::Left),
            Change::Right => MouseEventKind::Down(MouseButton::Right),
            Change::WheelUp => MouseEventKind::ScrollUp,
            Change::WheelDown => MouseEventKind::ScrollDown,
        };
        let (column, row) = mouse.cell();
        Some(MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE })
    }

    fn draw(&self, f: &mut ratatui::Frame) {
        let Some((x, y)) = self.mouse.as_ref().filter(|m| m.visible()).map(|m| m.cell()) else {
            return;
        };
        if let Some(cell) = f.buffer_mut().cell_mut((x, y)) {
            cell.set_bg(ratatui::style::Color::White).set_fg(ratatui::style::Color::Black);
        }
    }
}
