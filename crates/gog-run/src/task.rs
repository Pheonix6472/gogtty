//! Finds out how a game wants to be started.
//!
//! Selection of play tasks follows gogdl's `launch.py` (GPL-3).

use std::path::{Path, PathBuf};

use gog_core::models::{Installed, Platform};
use gog_core::util::{resolve_case, safe_relative};
use gog_core::{Error, Result};
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayTask {
    pub name: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    /// The arguments as GOG has written them.
    pub line: String,
    pub cwd: PathBuf,
    /// Folder of the game.
    pub home: PathBuf,
    pub primary: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Info {
    #[serde(default)]
    play_tasks: Vec<RawTask>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawTask {
    #[serde(default)]
    is_primary: bool,
    #[serde(default)]
    is_hidden: bool,
    #[serde(default, rename = "type")]
    kind: String,
    path: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
    working_dir: Option<String>,
    #[serde(default)]
    name: String,
}

/// All ways to start the game, the primary one first.
pub fn play_tasks(game: &Installed) -> Result<Vec<PlayTask>> {
    if game.platform == Platform::Linux {
        let program = game.path.join("start.sh");
        if !program.is_file() {
            return Err(Error::other("start.sh is missing. Verify the game files"));
        }
        return Ok(vec![PlayTask {
            name: game.title.clone(),
            program,
            args: Vec::new(),
            line: String::new(),
            cwd: game.path.clone(),
            home: game.path.clone(),
            primary: true,
        }]);
    }
    let file = resolve_case(&game.path, Path::new(&format!("goggame-{}.info", game.game_id)));
    let data = std::fs::read_to_string(&file)
        .map_err(|_| Error::other("The start information is missing. Verify the game files"))?;
    let info: Info = serde_json::from_str(data.trim_start_matches('\u{feff}'))?;
    let mut tasks: Vec<PlayTask> = info
        .play_tasks
        .into_iter()
        .filter(|t| (t.kind.is_empty() || t.kind == "FileTask") && (!t.is_hidden || t.is_primary))
        .filter_map(|t| {
            let program = resolve_case(&game.path, &safe_relative(t.path.as_deref()?).ok()?);
            let cwd = match t.working_dir.as_deref().filter(|d| !d.is_empty()) {
                Some(dir) => resolve_case(&game.path, &safe_relative(dir).ok()?),
                None => program.parent()?.to_path_buf(),
            };
            let line = t.arguments.unwrap_or_default();
            Some(PlayTask {
                name: if t.name.is_empty() { game.title.clone() } else { t.name },
                program,
                args: split_windows(&line),
                line,
                cwd,
                home: game.path.clone(),
                primary: t.is_primary,
            })
        })
        .collect();
    tasks.sort_by_key(|t| !t.primary);
    if tasks.is_empty() {
        return Err(Error::other("GOG does not say how to start this game"));
    }
    Ok(tasks)
}

/// Split a Windows command line. Backslashes are ordinary characters.
pub fn split_windows(line: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let (mut quoted, mut any) = (false, false);
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any || !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
                any = false;
            }
            c => current.push(c),
        }
    }
    if any || !current.is_empty() {
        args.push(current);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_arguments() {
        assert_eq!(
            split_windows(r#"-conf "..\my game.conf" -c exit """#),
            ["-conf", r"..\my game.conf", "-c", "exit", ""]
        );
        assert!(split_windows("  ").is_empty());
    }

    #[test]
    fn reads_goggame_info() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Bin")).unwrap();
        std::fs::write(dir.path().join("Bin/Game.exe"), "").unwrap();
        std::fs::write(
            dir.path().join("goggame-5.info"),
            r#"{"playTasks":[
                {"type":"URLTask","link":"http://x","name":"Manual"},
                {"type":"FileTask","path":"tools\\cfg.exe","name":"Setup"},
                {"isPrimary":true,"type":"FileTask","path":"bin\\game.exe","arguments":"-x",
                 "workingDir":"BIN"},
                {"type":"FileTask","path":"..\\..\\evil.exe","name":"Evil"}]}"#,
        )
        .unwrap();
        let game = Installed {
            game_id: "5".into(),
            title: "T".into(),
            platform: Platform::Windows,
            path: dir.path().into(),
            version: String::new(),
            build_id: String::new(),
            language: "en-US".into(),
            dlcs: vec![],
            size: 0,
            update_available: None,
        };
        let tasks = play_tasks(&game).unwrap();
        assert_eq!(tasks.len(), 2);
        let same = |a: &Path, b: &str| {
            assert_eq!(a.canonicalize().unwrap(), dir.path().join(b).canonicalize().unwrap());
        };
        same(&tasks[0].program, "Bin/Game.exe");
        same(&tasks[0].cwd, "Bin");
        assert_eq!((&*tasks[0].line, &*tasks[0].home), ("-x", dir.path()));
        assert_eq!(tasks[1].name, "Setup");
    }
}
