//! The supervisor on its own, for tests without the TUI.
//! Usage: supervise session PLAN
#[cfg(unix)]
fn main() {
    let plan = std::env::args().nth(2).expect("plan");
    std::process::exit(gog_run::supervisor::run(plan.as_ref()));
}

#[cfg(windows)]
fn main() {}
