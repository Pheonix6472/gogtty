//! Minimal kiosk browser for GOG's login and checkout pages.
//!
//! It shows pages and nothing else: no script is injected, no page content is
//! read and nothing about it is logged. It looks at the address, to show the
//! host and to notice the end of the login, and at whether www.gog.com has set
//! the cookie of a session. With `--session` it also hands the cookies of
//! www.gog.com over to gogtty.

#[cfg(unix)]
mod window;

fn main() {
    let args = std::env::args().skip(1);
    // gogtty contains this window itself on Windows, see `gog_run::webview`.
    #[cfg(windows)]
    std::process::exit(gog_run::webview::run(args));
    #[cfg(unix)]
    match gog_run::pages::Args::parse(args) {
        Some(args) => window::run(args),
        None => {
            eprintln!("{}", gog_run::pages::USAGE);
            std::process::exit(2);
        }
    }
}
