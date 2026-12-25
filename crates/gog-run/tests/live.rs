//! Runs a real Windows program from GOG's CDN through the whole chain:
//! download, first-launch setup, umu, Proton, supervisor and gamescope.
//!
//! GOGTTY_TEST_DIR=/some/dir cargo test -p gog-run --test live -- --ignored
//!
//! The directory keeps Proton and the prefix between runs. No window opens,
//! gamescope draws to its headless backend.

use std::path::PathBuf;
use std::sync::Arc;

use gog_core::api::Api;
use gog_core::download::{Job, Mode, Progress};
use gog_core::endpoints::Endpoints;
use gog_core::links::LinkProvider;
use gog_core::manifest::{Manifest, v2};
use gog_core::models::{Installed, Platform};
use gog_core::paths::Paths;
use gog_run::launch::{GameOptions, Runner, game_step};
use gog_run::plan::Plan;
use gog_run::runtimes::{Runtimes, Tool};
use gog_run::session::Session;
use gog_run::setup::{Context, Proton};
use gog_run::{gamescope, task};

/// A new prefix for every run.
fn id() -> String {
    std::process::id().to_string()
}

async fn fetch(api: &Api, dep: &v2::Redist, root: PathBuf) {
    let target = Manifest {
        game_id: dep.id.clone(),
        platform: Platform::Windows,
        generation: 2,
        build_id: dep.manifest.clone(),
        version: String::new(),
        language: "en-US".into(),
        install_dir: String::new(),
        products: vec![],
        dependencies: vec![],
        script_interpreter: false,
        support_commands: vec![],
        client_id: None,
        client_secret: None,
        v1_timestamp: None,
        entries: v2::redist_entries(api, dep).await.unwrap(),
        dirs: vec![],
    };
    let job = Job {
        http: api.http.clone(),
        links: LinkProvider::new(api.clone(), &target),
        target: &target,
        installed: None,
        support: root.join("support"),
        root,
        mode: Mode::Sync,
        connections: 8,
        progress: Arc::new(Progress::default()),
        cancel: Default::default(),
    };
    job.run().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "network, Proton"]
async fn windows_program() {
    let id = id();
    let root = PathBuf::from(std::env::var("GOGTTY_TEST_DIR").expect("GOGTTY_TEST_DIR"));
    let paths = Paths::under(&root).unwrap();
    let api = Api::new(&paths, Endpoints::default()).unwrap();
    let tools = Runtimes::new(paths.runtimes(), api.http.clone());
    for tool in Tool::ALL {
        println!("{}: {}", tool.label(), tools.install(*tool, Arc::default()).await.unwrap());
    }

    let list = v2::redist_list(&api).await.unwrap();
    let find = |id: &str| list.iter().find(|d| d.id == id).unwrap();
    let dir = root.join("games/dosbox");
    fetch(&api, find("DOSBox074_2"), dir.clone()).await;
    fetch(&api, find("MSVC2017_x64"), paths.redist()).await;

    let mut open = vec![dir.clone()];
    let mut exe = None;
    while let Some(d) = open.pop() {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            if e.path().is_dir() {
                open.push(e.path());
            } else if e.file_name().eq_ignore_ascii_case("dosbox.exe") {
                exe = Some(e.path().strip_prefix(&dir).unwrap().to_path_buf());
            }
        }
    }
    let exe = exe.expect("dosbox.exe").display().to_string().replace('/', "\\");
    let info = serde_json::json!({"playTasks": [{
        "isPrimary": true, "type": "FileTask", "name": "DOSBox", "path": exe,
        "arguments": r#"-noconsole -c "echo ok > c:\out.txt" -c exit"#
    }]});
    std::fs::write(dir.join(format!("goggame-{id}.info")), info.to_string()).unwrap();

    let game = Installed {
        game_id: id.clone(),
        title: "DOSBox".into(),
        platform: Platform::Windows,
        path: dir,
        version: "1".into(),
        build_id: "1".into(),
        language: "en-US".into(),
        dlcs: vec![],
        size: 0,
        update_available: None,
    };
    let manifest: Manifest = serde_json::from_value(serde_json::json!({
        "game_id": id, "platform": "windows", "generation": 2, "build_id": "1", "version": "1",
        "language": "en-US", "install_dir": "dosbox", "products": [],
        "dependencies": ["MSVC2017_x64"], "script_interpreter": false, "support_commands": [],
        "client_id": null, "client_secret": null, "v1_timestamp": null, "entries": [], "dirs": []
    }))
    .unwrap();

    let prefix = paths.prefix(&id);
    // Cloud saves arrive before Proton has created the prefix.
    let save = prefix.join("drive_c/users/steamuser/Documents/My Game/save.dat");
    std::fs::create_dir_all(save.parent().unwrap()).unwrap();
    std::fs::write(&save, "early").unwrap();
    let proton =
        Proton::new(tools.program(Tool::Umu).unwrap(), &tools.dir(Tool::Proton), &prefix, &id);
    let service = tools.dummy_service();
    let context = Context {
        game: &game,
        manifest: &manifest,
        redist: &list,
        paths: &paths,
        proton: Some(&proton),
        dummy_service: service.as_deref(),
    };
    let task = task::play_tasks(&game).unwrap().remove(0);
    let gogtty = PathBuf::from(env!("CARGO_BIN_EXE_gogtty-browser"))
        .with_file_name("examples")
        .join("supervise");
    let runner = Runner {
        gogtty,
        session: &Session::Desktop,
        paths: &paths,
        gamescope: gamescope::Options {
            extra: vec!["--backend".into(), "headless".into()],
            ..Default::default()
        },
        use_gamescope: true,
    };
    let steps = context.steps();
    println!("{} setup steps", steps.len());
    let plan = Plan {
        setup: steps,
        main: game_step(&task, Platform::Windows, &GameOptions::default(), Some(&proton)).unwrap(),
        log: Some(paths.game_log(&id)),
        ..Plan::default()
    };
    let done = runner.run(plan).await.unwrap();
    println!("{done:?}");
    assert_eq!(done.code, Some(0));
    assert!(done.played.as_secs() < 60);
    assert_eq!(context.steps().len(), 0, "setup runs once");
    assert_eq!(std::fs::read_to_string(&save).unwrap(), "early");
    let system = prefix.join("drive_c/windows/system32");
    assert!(system.join("vcruntime140.dll").exists());
    assert!(
        prefix.join("drive_c/ProgramData/GOG.com/Galaxy/redists/GalaxyCommunication.exe").exists()
    );
}
