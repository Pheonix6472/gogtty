//! First-launch steps of a Windows game: registry keys, folders and runtimes.
//!
//! Port of Heroic's `storeManagers/gog/setup.ts` (GPL-3).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gog_core::manifest::{Manifest, language_name, v2::Redist};
use gog_core::models::Installed;
use gog_core::paths::Paths;

use crate::plan::Step;

/// How to run a Windows program: umu, Proton and the prefix.
#[derive(Debug, Clone)]
pub struct Proton {
    pub umu: PathBuf,
    pub env: BTreeMap<String, String>,
}

impl Proton {
    pub fn new(umu: PathBuf, proton: &Path, prefix: &Path, game_id: &str) -> Self {
        let text = |p: &Path| p.display().to_string();
        let env = BTreeMap::from([
            ("PROTONPATH".into(), text(proton)),
            ("WINEPREFIX".into(), text(prefix)),
            // Selects the fixes known for the game in umu's database.
            ("GAMEID".into(), format!("umu-{game_id}")),
            ("STORE".into(), "gog".into()),
            // Wine would otherwise put launchers into the user's menu.
            ("WINEDLLOVERRIDES".into(), "winemenubuilder.exe=d".into()),
        ]);
        Self { umu, env }
    }

    pub fn step(&self, label: &str, argv: Vec<String>, setup: bool) -> Step {
        let mut env = self.env.clone();
        let verb = if setup { "run" } else { "waitforexitandrun" };
        env.insert("PROTON_VERB".into(), verb.into());
        if setup {
            // Keep installers from asking questions about missing components.
            env.insert("UMU_RUNTIME_UPDATE".into(), "0".into());
        }
        let mut full = vec![self.umu.display().to_string()];
        full.extend(argv);
        Step { label: label.into(), argv: full, env, ..Step::default() }
    }
}

/// Path as Windows programs see it. Proton maps `Z:` to the root directory.
pub fn windows_path(path: &Path) -> String {
    let path = path.display().to_string();
    if cfg!(windows) { path } else { format!("Z:{}", path.replace('/', "\\")) }
}

pub struct Context<'a> {
    pub game: &'a Installed,
    pub manifest: &'a Manifest,
    pub redist: &'a [Redist],
    pub paths: &'a Paths,
    /// `None` on Windows.
    pub proton: Option<&'a Proton>,
    pub dummy_service: Option<&'a Path>,
}

impl Context<'_> {
    fn step(&self, label: &str, argv: Vec<String>) -> Step {
        match self.proton {
            Some(proton) => proton.step(label, argv, true),
            None => Step { label: label.into(), argv, admin: true, ..Step::default() },
        }
    }

    /// Steps that have not been completed in this prefix yet.
    pub fn steps(&self) -> Vec<Step> {
        let done = self.paths.prefix(&self.game.game_id).join("gogtty-setup");
        // Every prefix needs its own runtimes, all games on Windows share them.
        let shared = if self.proton.is_some() {
            done.clone()
        } else {
            self.paths.redist().join("installed")
        };
        let _ = std::fs::create_dir_all(&done);
        let _ = std::fs::create_dir_all(&shared);
        let mut steps = Vec::new();
        let mut add = |dir: &Path, key: String, mut step: Step| {
            let marker = dir.join(key);
            if !marker.exists() {
                step.marker = Some(marker);
                step.cwd.get_or_insert_with(|| self.game.path.clone());
                steps.push(step);
            }
        };
        let build = &self.game.build_id;

        for (n, argv) in self.scripts().into_iter().enumerate() {
            add(&done, format!("script-{build}-{n}"), self.step("Game setup", argv));
        }
        for dep in self.redist.iter().filter(|r| {
            r.is_shared() && r.id != "ISI" && self.manifest.dependencies.contains(&r.id)
        }) {
            let exe = self.paths.redist().join(&dep.executable.path);
            let mut argv = vec![exe.display().to_string()];
            let mut line = String::new();
            if self.proton.is_some() {
                argv.extend(split_arguments(&dep.executable.arguments));
            } else {
                line.clone_from(&dep.executable.arguments);
            }
            if exe.extension().is_some_and(|e| e.eq_ignore_ascii_case("msi")) {
                argv = vec!["msiexec".into(), "/i".into(), windows_path(&exe), "/qb".into()];
                line.clear();
            }
            let step = Step { line, ..self.step(&dep.readable_name, argv) };
            add(&shared, format!("redist-{}", dep.id), step);
        }
        if let Some(service) = self.dummy_service {
            for (n, step) in self.galaxy_service(service).into_iter().enumerate() {
                add(&done, format!("galaxy-{n}"), step);
            }
        }
        steps
    }

    fn scripts(&self) -> Vec<Vec<String>> {
        let m = self.manifest;
        let support = self.paths.support(&self.game.game_id);
        let language = language_name(&m.language);
        let common = |product: &str, language: &str| {
            vec![
                "/VERYSILENT".to_owned(),
                format!("/DIR={}", windows_path(&self.game.path)),
                format!("/Language={language}"),
                format!("/LANG={language}"),
                format!("/ProductId={product}"),
                "/galaxyclient".into(),
                format!("/buildId={}", m.build_id),
                format!("/versionName={}", m.version),
                // GOG's own spelling, both are in use.
                "/nodesktopshorctut".into(),
                "/nodesktopshortcut".into(),
            ]
        };
        let mut all = Vec::new();
        if m.script_interpreter {
            let isi = self.paths.redist().join("__redist/ISI/scriptinterpreter.exe");
            for p in &m.products {
                let mut argv = vec![isi.display().to_string()];
                argv.extend(common(&p.id, language));
                argv.push(format!("/lang-code={}", m.language));
                argv.push(format!("/supportDir={}", windows_path(&support)));
                all.push(argv);
            }
            return all;
        }
        let lower = language.to_lowercase();
        let programs = m
            .products
            .iter()
            .map(|p| (&p.id, &p.temp_executable))
            .chain(m.support_commands.iter().map(|c| (&c.product, &c.executable)))
            .filter(|(_, exe)| !exe.is_empty());
        for (product, exe) in programs {
            let Ok(rel) = gog_core::util::safe_relative(exe) else { continue };
            let path = gog_core::util::resolve_case(&support.join(product), &rel);
            if path.is_file() {
                let mut argv = vec![path.display().to_string()];
                argv.extend(common(product, &lower));
                all.push(argv);
            }
        }
        all
    }

    /// Newer Galaxy SDKs look for a Windows service before talking to comet.
    fn galaxy_service(&self, service: &Path) -> Vec<Step> {
        const DIR: &str = "ProgramData/GOG.com/Galaxy/redists";
        let target = self.paths.prefix(&self.game.game_id).join("drive_c").join(DIR);
        let copy = Step {
            label: "Galaxy service".into(),
            argv: vec![
                "install".into(),
                "-Dm644".into(),
                service.display().to_string(),
                target.join("GalaxyCommunication.exe").display().to_string(),
            ],
            ..Step::default()
        };
        let words = |s: &[&str]| s.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
        let exe = r"C:\ProgramData\GOG.com\Galaxy\redists\GalaxyCommunication.exe";
        let create = words(&["sc", "create", "GalaxyCommunication", &format!("binpath={exe}")]);
        let reg = words(&[
            "reg",
            "add",
            r"HKLM\SOFTWARE\WOW6432Node\GOG.com\GalaxyClient\paths",
            "/v",
            "client",
            "/t",
            "REG_SZ",
            "/d",
            r"C:\Program Files\GOG Galaxy",
            "/f",
        ]);
        vec![copy, self.step("Galaxy service", create), self.step("Galaxy service", reg)]
    }
}

/// Redistributable arguments are written for `cmd`, where `""` inside quotes
/// stands for one quote.
fn split_arguments(line: &str) -> Vec<String> {
    let mut args = vec![];
    let mut current = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                current.push('"');
            }
            '"' => quoted = !quoted,
            ' ' if !quoted => {
                if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        args.push(current);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redist_arguments() {
        let msvc = r#"/q:a /c:"VCREDI~3.EXE /q:a /c:""msiexec /i vcredist.msi /qb"" ""#;
        assert_eq!(
            split_arguments(msvc),
            ["/q:a", r#"/c:VCREDI~3.EXE /q:a /c:"msiexec /i vcredist.msi /qb" "#]
        );
        assert_eq!(split_arguments("/install  /quiet"), ["/install", "/quiet"]);
    }

    #[cfg(unix)]
    #[test]
    fn paths_for_windows() {
        assert_eq!(windows_path(Path::new("/home/a b/x")), r"Z:\home\a b\x");
    }
}
