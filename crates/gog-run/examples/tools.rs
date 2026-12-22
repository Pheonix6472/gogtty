//! Installs the runtimes into a directory. Usage: tools DIR
use std::sync::{Arc, atomic::Ordering::Relaxed};

use gog_run::runtimes::{Runtimes, Tool, ToolProgress};

#[tokio::main]
async fn main() {
    let dir = std::env::args().nth(1).expect("directory");
    let tools = Runtimes::new(dir.into(), gog_core::http::client().unwrap());
    for tool in [Tool::Umu, Tool::Comet, Tool::Proton] {
        let progress = Arc::new(ToolProgress::default());
        let result = tools.install(tool, progress.clone()).await;
        println!("{tool:?}: {result:?} {} bytes", progress.done.load(Relaxed));
        println!("  {:?} {:?}", tools.program(tool), tools.version(tool));
    }
}
