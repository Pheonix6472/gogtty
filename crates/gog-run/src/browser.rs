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
    /// Signs in on the website first. That needs no input while the browser
    /// still knows the login from gogtty's own sign-in.
    Checkout,
    /// Signs in on the website like `Checkout`, then ends by itself and yields
    /// the session, as the value of a `Cookie` header.
    Website,
    /// Any page a description links to.
    Page,
}

/// Where www.gog.com sends its own visitors for signing in. The login service
/// remembers the account, the website itself forgets it with every window.
pub const WEBSITE_LOGIN: &str = "https://login.gog.com/auth?client_id=46755278331571209\
&redirect_uri=https%3A%2F%2Fwww.gog.com%2Fon_login_success%3FreturnTo%3D%2F\
&response_type=code&layout=default";

/// The browser program, next to gogtty or in `PATH`.
pub fn program(gogtty: &Path) -> Option<PathBuf> {
    let beside = gogtty.with_file_name("gogtty-browser");
    if beside.is_file() { Some(beside) } else { crate::session::which("gogtty-browser") }
}

/// Show `url` until the user closes the window. Returns the login code or the
/// session, if that is the purpose and the user signed in.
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
    if purpose == Purpose::Website {
        argv.extend(["--session".into(), result.display().to_string()]);
    }
    if purpose == Purpose::Checkout {
        argv.extend(["--then".into(), url.to_owned(), WEBSITE_LOGIN.to_owned()]);
    } else {
        argv.push(url.to_owned());
    }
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
