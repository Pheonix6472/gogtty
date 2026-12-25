//! Runs comet, which answers the Galaxy SDK of Windows games.

use std::path::Path;
use std::process::Stdio;

use gog_core::Result;
use gog_core::auth::{CLIENT_ID, Token};
use gog_core::error::IoContext;
use gog_core::paths::{Paths, write_private};

use crate::launch::foreign;

pub struct Comet {
    child: tokio::process::Child,
}

/// Start comet for the signed-in user.
///
/// Command lines are visible to every user of the machine, so the tokens go
/// through a private file in the format of Heroic, which comet can import.
pub async fn start(program: &Path, token: &Token, user: &str, paths: &Paths) -> Result<Comet> {
    let config = paths.runtime.join("comet");
    let dir = config.join("heroic/gog_store");
    std::fs::create_dir_all(&dir).at(&dir)?;
    let auth = dir.join("auth.json");
    let content = serde_json::json!({ CLIENT_ID: token });
    write_private(&auth, &serde_json::to_vec(&content)?)?;

    let logs = paths.cache.join("logs");
    std::fs::create_dir_all(&logs).at(&logs)?;
    let log = std::fs::File::create(logs.join("comet.log")).at(&logs)?;
    let argv = foreign(vec![program.display().to_string()]);
    // The first name is comet's, not a typo here. The second one is for Windows.
    let folder = if cfg!(windows) { "APPDATA" } else { "XDG_CONFIG_PATH" };
    let mut command = tokio::process::Command::new(&argv[0]);
    #[cfg(windows)]
    command.creation_flags(crate::process::NO_WINDOW);
    let child = command
        .args(&argv[1..])
        .args(["--from-heroic", "--username", user])
        .env(folder, &config)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .kill_on_drop(true)
        .spawn()
        .at(program);
    // comet reads the file first thing and then opens its port.
    for _ in 0..30 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        if tokio::net::TcpStream::connect(("127.0.0.1", 9977)).await.is_ok() {
            break;
        }
    }
    let _ = std::fs::remove_file(&auth);
    Ok(Comet { child: child? })
}

impl Comet {
    #[cfg(windows)]
    pub async fn stop(mut self) {
        let _ = self.child.kill().await;
    }

    #[cfg(unix)]
    pub async fn stop(mut self) {
        if let Some(pid) = self.child.id() {
            // SAFETY: the pid belongs to our child, which has not been waited
            // for. SIGINT lets comet finish its requests.
            unsafe { libc::kill(pid as i32, libc::SIGINT) };
        }
        let wait = tokio::time::timeout(std::time::Duration::from_secs(5), self.child.wait());
        if wait.await.is_err() {
            let _ = self.child.kill().await;
        }
    }
}
