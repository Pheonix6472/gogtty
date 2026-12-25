//! Builds launch plans and runs them, inside gamescope where needed.

use std::path::{Path, PathBuf};
use std::time::Duration;
#[cfg(unix)]
use std::{process::Stdio, time::Instant};

#[cfg(unix)]
use gog_core::error::IoContext;
use gog_core::models::Platform;
use gog_core::paths::Paths;
use gog_core::{Error, Result};
use serde::{Deserialize, Serialize};

use crate::gamescope;
use crate::plan::{Plan, Step};
use crate::session::{Session, which};
use crate::setup::Proton;
use crate::task::{PlayTask, split_windows};
#[cfg(unix)]
use crate::{display, vt};

const NO_SCREEN: &str =
    "There is no screen to open a window on. Start gogtty on a console or a desktop";

/// Settings of one game.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GameOptions {
    /// Extra arguments for the game.
    pub arguments: String,
    /// `NAME=value` pairs separated by spaces.
    pub environment: String,
    /// Commands in front of the game, such as `gamemoderun`.
    pub wrapper: String,
    /// `None` follows the global setting.
    pub gamescope: Option<bool>,
    pub mangohud: bool,
    pub cloud_saves: Option<bool>,
    /// Frames per second. `None` is the monitor's maximum, zero no limit.
    pub fps: Option<u32>,
    /// `None` is the monitor's own resolution.
    pub resolution: Option<(u32, u32)>,
    /// Mouse speed in percent. `None` follows the general setting.
    pub mouse: Option<u32>,
}

/// Limit the frame rate from inside the game process, which hits every value
/// exactly. Returns false if that is not possible.
pub fn limit_frames(step: &mut Step, platform: Platform, fps: u32, mangohud: bool) -> bool {
    let value = fps.to_string();
    let mut set = |key: &str, value: &str| {
        // Values from the environment option win.
        step.env.entry(key.into()).or_insert_with(|| value.into());
    };
    match platform {
        // Nothing between the game and the graphics driver could do it.
        Platform::Windows if cfg!(windows) => false,
        // Read by DXVK (Direct3D 8 to 11) and VKD3D (Direct3D 12).
        Platform::Windows => {
            set("DXVK_FRAME_RATE", &value);
            set("VKD3D_FRAME_RATE", &value);
            true
        }
        Platform::Linux if mangohud => {
            set("MANGOHUD_CONFIG", &format!("read_cfg,no_display,fps_limit={value}"));
            step.argv.insert(0, "mangohud".into());
            true
        }
        Platform::Linux => false,
    }
}

/// Command line for a program that was built for ordinary distributions, such
/// as a native game. NixOS lacks the folders these expect, so the package for
/// it sets `GOGTTY_FHS` to a program that provides them.
pub fn foreign(argv: Vec<String>) -> Vec<String> {
    inside(std::env::var("GOGTTY_FHS").ok(), argv)
}

fn inside(runner: Option<String>, mut argv: Vec<String>) -> Vec<String> {
    if let Some(runner) = runner.filter(|r| !r.is_empty()) {
        argv.insert(0, runner);
    }
    argv
}

/// Split like a shell, without expanding anything. On Windows only double
/// quotes are special, paths contain backslashes there.
pub fn split_words(s: &str, what: &str) -> Result<Vec<String>> {
    if cfg!(windows) && s.matches('"').count().is_multiple_of(2) {
        return Ok(split_windows(s));
    }
    if cfg!(windows) {
        return Err(Error::other(format!("Unbalanced quotes in {what}")));
    }
    shell_words::split(s).map_err(|_| Error::other(format!("Unbalanced quotes in {what}")))
}

/// Command line for one play task.
pub fn game_step(
    task: &PlayTask,
    platform: Platform,
    options: &GameOptions,
    proton: Option<&Proton>,
) -> Result<Step> {
    let mut argv = vec![task.program.display().to_string()];
    let extra = split_words(&options.arguments, "the arguments")?;
    if !cfg!(windows) {
        argv.extend(task.args.iter().cloned().chain(extra));
    }
    let mut step = match platform {
        Platform::Windows if cfg!(windows) => {
            let line = format!("{} {}", task.line, options.arguments).trim().to_owned();
            let home = Some(task.home.clone());
            Step { label: task.name.clone(), argv, line, home, ..Step::default() }
        }
        Platform::Linux => {
            Step { label: task.name.clone(), argv, wait_for_children: true, ..Step::default() }
        }
        Platform::Windows => {
            let proton = proton.ok_or_else(|| Error::other("Proton is not installed yet"))?;
            proton.step(&task.name, argv, false)
        }
    };
    let mut wrapper = split_words(&options.wrapper, "the wrapper")?;
    if let Some(first) = wrapper.first_mut() {
        match which(first) {
            // Windows only finds programs by itself if they end in .exe.
            Some(found) if cfg!(windows) => *first = found.display().to_string(),
            None if !Path::new(first).is_file() => {
                return Err(Error::other(format!("The wrapper {first} is not installed")));
            }
            _ => {}
        }
    }
    wrapper.append(&mut step.argv);
    step.argv = wrapper;
    step.cwd = Some(task.cwd.clone());
    for pair in split_words(&options.environment, "the environment")? {
        let (key, value) = pair
            .split_once('=')
            .filter(|(k, _)| !k.is_empty())
            .ok_or_else(|| Error::other(format!("{pair} is not NAME=value")))?;
        step.env.insert(key.into(), value.into());
    }
    Ok(step)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finished {
    pub played: Duration,
    /// Exit code of the game, or `None` if it never started.
    pub code: Option<i32>,
}

pub struct Runner<'a> {
    /// The gogtty executable, which also contains the supervisor.
    pub gogtty: PathBuf,
    pub session: &'a Session,
    pub paths: &'a Paths,
    /// Used on a TTY always, on a desktop only if set in `use_gamescope`.
    pub gamescope: gamescope::Options,
    pub use_gamescope: bool,
}

impl Runner<'_> {
    /// Run `plan` and wait.
    #[cfg(windows)]
    pub async fn run(&self, plan: Plan) -> Result<Finished> {
        if *self.session == Session::Remote {
            return Err(Error::other(NO_SCREEN));
        }
        tracing::info!("starting {:?}", plan.main.argv);
        let (tell, done) = tokio::sync::oneshot::channel();
        // Not a thread of the runtime, that would wait for the game at the end.
        std::thread::spawn(move || {
            let _ = tell.send(crate::process::run(&plan));
        });
        done.await.unwrap_or_else(|_| Err(Error::other("The game could not start")))
    }

    /// Run `plan` and wait. On a TTY the caller must have released the terminal.
    #[cfg(unix)]
    pub async fn run(&self, mut plan: Plan) -> Result<Finished> {
        let in_gamescope = match self.session {
            Session::Remote => {
                return Err(Error::other(NO_SCREEN));
            }
            Session::Tty(_) => true,
            Session::Desktop => self.use_gamescope,
        };
        if in_gamescope && which("gamescope").is_none() {
            return Err(Error::other("gamescope is missing. Install it with your package manager"));
        }

        let unique = format!("{}-{}", std::process::id(), gog_core::util::now());
        let file = self.paths.runtime.join(format!("plan-{unique}.json"));
        let status = self.paths.runtime.join(format!("status-{unique}"));
        plan.in_gamescope = in_gamescope;
        plan.status = Some(status.clone());
        if let Session::Tty(tty) = self.session {
            plan.tty = Some(tty.clone());
        }
        let log = plan.log.clone();
        plan.save(&file)?;

        let mut argv = Vec::new();
        if in_gamescope {
            // The setting is about consoles, a desktop places windows itself.
            let wanted = if self.session.is_tty() { self.gamescope.output.as_str() } else { "" };
            let output = display::choose(&display::outputs(), wanted);
            argv.push("gamescope".to_owned());
            argv.extend(gamescope::args(self.session, output.as_ref(), &self.gamescope));
        }
        argv.extend([
            self.gogtty.display().to_string(),
            "session".into(),
            file.display().to_string(),
        ]);
        tracing::info!("starting {argv:?}");

        let (out, err) = match &log {
            Some(path) => {
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir).at(dir)?;
                }
                // The supervisor writes to the same file, so everyone appends.
                let _ = std::fs::remove_file(path);
                let f = std::fs::OpenOptions::new().create(true).append(true).open(path);
                let f = f.at(path)?;
                (Stdio::from(f.try_clone().at(path)?), Stdio::from(f))
            }
            None => (Stdio::null(), Stdio::null()),
        };
        let started = Instant::now();
        let mut child = tokio::process::Command::new(&argv[0])
            .args(&argv[1..])
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err)
            .spawn()
            .at(&argv[0])?;

        // Time spent on setup steps does not count as playtime.
        let mut game_started = None;
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        let exit = loop {
            tokio::select! {
                exit = child.wait() => break exit.at(&argv[0])?,
                _ = tick.tick(), if game_started.is_none() => {
                    if status.exists() {
                        game_started = Some(Instant::now());
                    }
                }
            }
        };
        if self.session.is_tty() {
            let _ = tokio::task::spawn_blocking(|| {
                vt::wait_for_release();
                vt::restore();
            })
            .await;
        }
        let result = std::fs::read_to_string(&status).ok();
        let _ = std::fs::remove_file(&status);
        let _ = std::fs::remove_file(&file);
        if result.is_none() && !exit.success() {
            let what = if in_gamescope { "gamescope" } else { "The game" };
            return Err(Error::other(format!("{what} could not start. See the log for details")));
        }
        Ok(Finished {
            played: game_started
                .or(result.as_ref().map(|_| started))
                .map_or(Duration::ZERO, |t| t.elapsed()),
            code: result.and_then(|r| r.parse().ok()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreign_programs() {
        let game = || vec!["mangohud".to_owned(), "/g/game".to_owned()];
        assert_eq!(inside(None, game()), game());
        assert_eq!(inside(Some(String::new()), game()), game());
        assert_eq!(inside(Some("/fhs".into()), game()), ["/fhs", "mangohud", "/g/game"]);
    }

    fn task() -> PlayTask {
        PlayTask {
            name: "G".into(),
            program: "/g/game.exe".into(),
            args: vec!["-a".into()],
            line: "-a".into(),
            cwd: "/g".into(),
            home: "/g".into(),
            primary: true,
        }
    }

    #[cfg(windows)]
    #[test]
    fn command_lines_stay_as_they_are() {
        let options = GameOptions {
            arguments: r#"-b "c d\""#.into(),
            environment: r#"A=1 B="C:\x y""#.into(),
            wrapper: "cmd /c".into(),
            ..GameOptions::default()
        };
        let step = game_step(&task(), Platform::Windows, &options, None).unwrap();
        assert!(step.argv[0].ends_with("cmd.exe"));
        assert_eq!(step.argv[1..], ["/c", "/g/game.exe"]);
        assert_eq!(step.line, r#"-a -b "c d\""#);
        assert_eq!(step.env["B"], r"C:\x y");
        assert_eq!(step.home, Some("/g".into()));
    }

    #[cfg(unix)]
    #[test]
    fn wrapper_arguments_and_environment() {
        let options = GameOptions {
            arguments: "-b 'c d'".into(),
            environment: "A=1 B='x y'".into(),
            wrapper: "env X=1".into(),
            ..GameOptions::default()
        };
        let step = game_step(&task(), Platform::Linux, &options, None).unwrap();
        assert_eq!(step.argv, ["env", "X=1", "/g/game.exe", "-a", "-b", "c d"]);
        assert_eq!(step.env["B"], "x y");
        assert!(step.wait_for_children);
    }

    #[cfg(unix)]
    #[test]
    fn frame_limits() {
        let options =
            GameOptions { environment: "VKD3D_FRAME_RATE=30".into(), ..Default::default() };
        let mut step = game_step(&task(), Platform::Linux, &options, None).unwrap();
        assert!(limit_frames(&mut step, Platform::Windows, 144, false));
        assert_eq!((&*step.env["DXVK_FRAME_RATE"], &*step.env["VKD3D_FRAME_RATE"]), ("144", "30"));
        assert!(!limit_frames(&mut step, Platform::Linux, 144, false));
        assert!(limit_frames(&mut step, Platform::Linux, 144, true));
        assert_eq!(step.argv[..2], ["mangohud", "/g/game.exe"]);
        assert!(step.env["MANGOHUD_CONFIG"].ends_with("fps_limit=144"));
    }

    #[test]
    fn mistakes_are_reported() {
        let run = |o| game_step(&task(), Platform::Linux, &o, None).unwrap_err().to_string();
        let o = GameOptions { arguments: "\"x".into(), ..Default::default() };
        assert!(run(o).contains("quotes"));
        let o = GameOptions { wrapper: "no-such-tool".into(), ..Default::default() };
        assert!(run(o).contains("no-such-tool"));
        let o = GameOptions { environment: "FOO".into(), ..Default::default() };
        assert!(run(o).contains("NAME=value"));
    }

    #[cfg(unix)]
    #[test]
    fn windows_games_go_through_umu() {
        let proton = Proton::new("/u/umu-run".into(), Path::new("/p"), Path::new("/pfx"), "5");
        let step =
            game_step(&task(), Platform::Windows, &GameOptions::default(), Some(&proton)).unwrap();
        assert_eq!(step.argv, ["/u/umu-run", "/g/game.exe", "-a"]);
        assert_eq!(step.env["GAMEID"], "umu-5");
        assert_eq!(step.env["PROTON_VERB"], "waitforexitandrun");
        assert!(game_step(&task(), Platform::Windows, &GameOptions::default(), None).is_err());
    }
}
