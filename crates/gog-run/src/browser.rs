//! Opens GOG's pages in `gogtty-browser`.

use std::path::{Path, PathBuf};

use gog_core::paths::Paths;
use gog_core::{Error, Result};

use crate::launch::Runner;
use crate::plan::{Plan, Step};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// Ends by itself after the login and yields a one-time code.
    Login,
    Checkout,
}

/// The browser program, next to gogtty or in `PATH`.
pub fn program(gogtty: &Path) -> Option<PathBuf> {
    let beside = gogtty.with_file_name("gogtty-browser");
    if beside.is_file() { Some(beside) } else { crate::session::which("gogtty-browser") }
}

/// Show `url` until the user closes the window. Returns the login code, if any.
pub async fn show(runner: &Runner<'_>, url: &str, purpose: Purpose) -> Result<Option<String>> {
    if !url.starts_with("https://") {
        return Err(Error::other("Only secure pages can be opened"));
    }
    let program = program(&runner.gogtty)
        .ok_or_else(|| Error::other("gogtty-browser is missing. Run the install script again"))?;
    let result = runner.paths.runtime.join(format!("login-{}", std::process::id()));
    let _ = std::fs::remove_file(&result);
    let mut argv = vec![
        program.display().to_string(),
        "--data".into(),
        runner.paths.browser().display().to_string(),
    ];
    if purpose == Purpose::Login {
        argv.extend(["--login".into(), result.display().to_string()]);
    }
    argv.push(url.to_owned());
    let label = "GOG page".to_owned();
    let main = Step { label, argv, ..Step::default() };
    let log = Some(runner.paths.cache.join("logs/browser.log"));
    let finished = runner.run(Plan { main, log, ..Plan::default() }).await?;
    let code = std::fs::read_to_string(&result).ok().filter(|c| !c.is_empty());
    let _ = std::fs::remove_file(&result);
    if code.is_none() && !matches!(finished.code, Some(0)) {
        return Err(Error::other("The browser window ended unexpectedly. See browser.log"));
    }
    Ok(code)
}

/// Forget cookies and other data of the browser.
pub fn clear(paths: &Paths) {
    let _ = std::fs::remove_dir_all(paths.browser());
}
