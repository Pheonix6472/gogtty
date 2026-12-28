//! Everything that starts another program.

pub mod browser;
pub mod comet;
pub mod display;
#[cfg(unix)]
pub mod framebuffer;
pub mod gamescope;
pub mod launch;
#[cfg(unix)]
pub mod mouse;
#[cfg(windows)]
mod no_console;
pub mod pages;
pub mod plan;
pub mod playtime;
#[cfg(windows)]
pub mod process;
pub mod runtimes;
pub mod session;
pub mod setup;
#[cfg(unix)]
pub mod supervisor;
pub mod task;
#[cfg(unix)]
pub mod vt;
#[cfg(windows)]
pub mod webview;

#[cfg(windows)]
pub use no_console::{framebuffer, mouse};
