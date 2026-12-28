//! Runs games and their setup programs on Windows.
//!
//! Nothing has to run next to the game here, so this takes the place of the
//! supervisor. A job object keeps track of the processes a game starts.

use std::ffi::c_void;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use gog_core::{Error, Result};
use windows::Win32::Foundation::{
    ERROR_BAD_EXE_FORMAT, ERROR_ELEVATION_REQUIRED, HANDLE, WAIT_TIMEOUT,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Console::GetConsoleProcessList;
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicProcessIdList,
    QueryInformationJobObject,
};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, GetExitCodeProcess, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, PWSTR};

use crate::launch::Finished;
use crate::plan::{Plan, Step};
use crate::playtime::Counter;

/// For programs that have nothing to show.
pub const NO_WINDOW: u32 = CREATE_NO_WINDOW.0;
/// Time for the helpers of a program that has ended.
const GRACE: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(500);
/// Milliseconds between two looks at the clock.
const TICK: u32 = 5000;
/// Installers end with these if everything is in place: done, a newer version
/// is there already, done but Windows wants to restart (two of them).
const INSTALLED: [i32; 4] = [0, 1638, 1641, 3010];

/// Run the steps of `plan` one after the other and wait for the last one.
pub fn run(plan: &Plan) -> Result<Finished> {
    let log = plan.log.as_deref().and_then(new_log);
    let note = |text: String| {
        if let Some(mut f) = log.as_ref() {
            let _ = writeln!(f, "[gogtty] {text}");
        }
    };
    for step in &plan.setup {
        note(format!("setup: {}", step.label));
        match start(step, log.as_ref()).map(|p| p.wait(step, || {})) {
            Ok(code) if INSTALLED.contains(&code) => {
                if let Some(marker) = &step.marker {
                    let _ = std::fs::write(marker, "");
                }
            }
            Ok(code) => note(format!("setup step ended with code {code}")),
            // Includes a "no" to the question of Windows.
            Err(e) => note(format!("setup step failed: {e}")),
        }
    }
    note(format!("start: {}", plan.main.label));
    let started = Instant::now();
    let process = start(&plan.main, log.as_ref()).map_err(|e| {
        note(format!("cannot start: {e}"));
        Error::other(format!("{} could not start: {e}", plan.main.label))
    })?;
    let uncounted = |e| note(format!("cannot count the time: {e}"));
    let record = plan.record.as_ref();
    let mut counter = record.and_then(|r| Counter::start(r).map_err(uncounted).ok());
    let code = process.wait(&plan.main, || {
        if let Some(Err(e)) = counter.as_mut().map(Counter::tick) {
            uncounted(e);
        }
    });
    if let Some(Err(e)) = counter.map(Counter::finish) {
        uncounted(e);
    }
    note(format!("ended with code {code}"));
    Ok(Finished { played: started.elapsed(), code: Some(code) })
}

fn new_log(path: &Path) -> Option<File> {
    std::fs::create_dir_all(path.parent()?).ok()?;
    let _ = std::fs::remove_file(path);
    // Programs write to the same file, so everyone appends.
    File::options().append(true).create(true).open(path).ok()
}

struct Process {
    handle: OwnedHandle,
    /// Holds the process and everything it starts. Closing it ends nothing.
    job: Option<Job>,
}

fn start(step: &Step, log: Option<&File>) -> std::io::Result<Process> {
    let (program, args) =
        step.argv.split_first().ok_or_else(|| std::io::Error::other("empty command"))?;
    if step.admin {
        return shell(step, "runas");
    }
    // A program made for a text window gets one, as from the start menu. The
    // shell cannot pass variables on, so with those it has to do without.
    if step.home.is_some() && step.env.is_empty() && is_console_program(Path::new(program)) {
        return shell(step, "open");
    }
    let mut cmd = Command::new(program);
    cmd.args(args).envs(&step.env).stdin(Stdio::null()).creation_flags(NO_WINDOW);
    if !step.line.is_empty() {
        cmd.raw_arg(&step.line);
    }
    if let Some(dir) = &step.cwd {
        cmd.current_dir(dir);
    }
    match log.and_then(|f| Some((f.try_clone().ok()?, f.try_clone().ok()?))) {
        Some((out, err)) => cmd.stdout(out).stderr(err),
        None => cmd.stdout(Stdio::null()).stderr(Stdio::null()),
    };
    match cmd.spawn() {
        Ok(child) => Ok(Process::new(child.into())),
        Err(e) if is(&e, ERROR_ELEVATION_REQUIRED.0) => shell(step, "runas"),
        // Not a program but, for instance, a manual.
        Err(e) if is(&e, ERROR_BAD_EXE_FORMAT.0) => shell(step, "open"),
        Err(e) => Err(e),
    }
}

fn is(e: &std::io::Error, code: u32) -> bool {
    e.raw_os_error() == Some(code as i32)
}

/// Start something the way the Explorer does. With the verb `runas`, Windows
/// asks the user whether it may change the system.
fn shell(step: &Step, verb: &str) -> std::io::Result<Process> {
    let (program, args) =
        step.argv.split_first().ok_or_else(|| std::io::Error::other("empty command"))?;
    let mut line: Vec<String> = args.iter().map(|a| quote(a)).collect();
    line.extend((!step.line.is_empty()).then(|| step.line.clone()));
    let (verb, file) = (HSTRING::from(verb), HSTRING::from(program.as_str()));
    let line = HSTRING::from(line.join(" "));
    let dir = step.cwd.as_ref().map(|d| HSTRING::from(d.as_path()));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(line.as_ptr()),
        lpDirectory: dir.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: all strings live until the end of the function. The shell wants
    // COM on its thread, and every success is paired with an end. The handle
    // belongs to us because of the mask.
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let result = ShellExecuteExW(&mut info);
        if com {
            CoUninitialize();
        }
        result.map_err(|e| std::io::Error::from_raw_os_error(e.code().0 & 0xFFFF))?;
        if info.hProcess.is_invalid() {
            return Err(std::io::Error::other("another program opened it"));
        }
        Ok(Process::new(OwnedHandle::from_raw_handle(info.hProcess.0)))
    }
}

/// Write an argument so that programs read it back unchanged.
fn quote(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_owned();
    }
    let mut out = String::from('"');
    let mut slashes = 0;
    for c in arg.chars() {
        // Backslashes only have a meaning in front of a quote.
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', slashes + 1));
                slashes = 0;
            }
            _ => slashes = 0,
        }
        out.push(c);
    }
    out.extend(std::iter::repeat_n('\\', slashes));
    out.push('"');
    out
}

/// Whether a program expects a text window: scripts, and programs that say so
/// in their header.
fn is_console_program(path: &Path) -> bool {
    let is = |e: &str| path.extension().is_some_and(|x| x.eq_ignore_ascii_case(e));
    if is("bat") || is("cmd") {
        return true;
    }
    let subsystem = || -> std::io::Result<u16> {
        let mut file = File::open(path)?;
        let mut at = [0; 4];
        file.seek(SeekFrom::Start(0x3C))?;
        file.read_exact(&mut at)?;
        let mut head = [0; 94];
        file.seek(SeekFrom::Start(u32::from_le_bytes(at).into()))?;
        file.read_exact(&mut head)?;
        Ok(if head.starts_with(b"PE\0\0") { u16::from_le_bytes([head[92], head[93]]) } else { 0 })
    };
    subsystem().is_ok_and(|s| s == 3)
}

impl Process {
    /// The process may start others before it is in the job. That is a matter
    /// of microseconds, and those would only not be waited for.
    fn new(handle: OwnedHandle) -> Self {
        // Fails for programs that run as administrator.
        let job = Job::new().filter(|j| j.add(&handle));
        Self { handle, job }
    }

    /// Wait for the end and return the exit code. Calls `tick` now and then.
    fn wait(&self, step: &Step, mut tick: impl FnMut()) -> i32 {
        let handle = HANDLE(self.handle.as_raw_handle());
        let mut code = 0;
        // SAFETY: the handle is open and may be waited for.
        unsafe {
            while WaitForSingleObject(handle, TICK) == WAIT_TIMEOUT {
                tick();
            }
            let _ = GetExitCodeProcess(handle, &mut code);
        }
        let Some(job) = &self.job else { return code as i32 };
        match step.home.as_ref().and_then(|h| h.canonicalize().ok()) {
            // Launchers leave the game behind. A web browser that the game has
            // opened is not part of it.
            Some(home) => {
                while job.programs().iter().any(|p| inside(p, &home)) {
                    tick();
                    std::thread::sleep(POLL);
                }
            }
            None => {
                let end = Instant::now() + GRACE;
                while !job.processes().is_empty() && Instant::now() < end {
                    std::thread::sleep(POLL / 5);
                }
            }
        }
        code as i32
    }
}

/// Both paths have to be canonical.
fn inside(program: &Path, home: &Path) -> bool {
    let lower = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
    lower(program).starts_with(lower(home))
}

struct Job(OwnedHandle);

impl Job {
    fn new() -> Option<Self> {
        // SAFETY: a new handle without a name that nobody else owns.
        unsafe {
            let job = CreateJobObjectW(None, PCWSTR::null()).ok()?;
            Some(Self(OwnedHandle::from_raw_handle(job.0)))
        }
    }

    fn handle(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }

    fn add(&self, process: &OwnedHandle) -> bool {
        // SAFETY: both handles are open.
        unsafe { AssignProcessToJobObject(self.handle(), HANDLE(process.as_raw_handle())).is_ok() }
    }

    fn processes(&self) -> Vec<u32> {
        // Two 32-bit numbers, then the ids. The second one says how many.
        let mut list = [0usize; 1024];
        let size = size_of_val(&list) as u32;
        let data = list.as_mut_ptr().cast::<c_void>();
        // SAFETY: the size belongs to the buffer. With more processes than fit,
        // the call fails but fills it.
        unsafe {
            let class = JobObjectBasicProcessIdList;
            let _ = QueryInformationJobObject(Some(self.handle()), class, data, size, None);
        }
        let count = list[0] >> 32;
        list[1..].iter().take(count).map(|id| *id as u32).collect()
    }

    /// Programs of all processes that are still running.
    fn programs(&self) -> Vec<PathBuf> {
        self.processes().into_iter().filter_map(program_of).collect()
    }
}

fn program_of(process: u32) -> Option<PathBuf> {
    let mut name = [0u16; 1024];
    let mut len = name.len() as u32;
    // SAFETY: the handle is closed by its owner, the length belongs to the buffer.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).ok()?;
        let handle = OwnedHandle::from_raw_handle(handle.0);
        let raw = HANDLE(handle.as_raw_handle());
        let name = PWSTR(name.as_mut_ptr());
        QueryFullProcessImageNameW(raw, PROCESS_NAME_WIN32, name, &mut len).ok()?;
    }
    PathBuf::from(String::from_utf16_lossy(&name[..len as usize])).canonicalize().ok()
}

/// Whether the terminal window closes together with gogtty, as after a double
/// click on the program.
pub fn owns_terminal() -> bool {
    // SAFETY: the list has room for two ids. More are only counted.
    unsafe { GetConsoleProcessList(&mut [0; 2]) == 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(argv: &[&str], line: &str) -> Step {
        let argv = argv.iter().map(|a| (*a).to_owned()).collect();
        Step { label: "Test".into(), argv, line: line.into(), ..Step::default() }
    }

    #[test]
    fn quoting() {
        assert_eq!(quote("-a"), "-a");
        assert_eq!(quote(""), r#""""#);
        assert_eq!(quote(r"C:\a b\"), r#""C:\a b\\""#);
        assert_eq!(quote(r#"say \"hi""#), r#""say \\\"hi\"""#);
    }

    #[test]
    fn steps_markers_and_codes() {
        let dir = tempfile::tempdir().unwrap();
        let path = |n: &str| dir.path().join(n);
        let mut good = step(&["cmd", "/c"], "exit 3010");
        good.marker = Some(path("good"));
        let mut bad = step(&["cmd", "/c"], "exit 1");
        bad.marker = Some(path("bad"));
        let mut main = step(&["cmd", "/c"], r#"echo "%WORD% two" & exit 7"#);
        main.env.insert("WORD".into(), "one".into());
        main.cwd = Some(dir.path().into());
        let plan =
            Plan { setup: vec![good, bad], main, log: Some(path("log")), ..Default::default() };
        assert_eq!(run(&plan).unwrap().code, Some(7));
        assert!(path("good").exists() && !path("bad").exists());
        let log = std::fs::read_to_string(path("log")).unwrap();
        assert!(log.contains(r#""one two""#), "{log}");
        assert!(log.contains("setup step ended with code 1") && log.contains("code 7"), "{log}");

        let plan = Plan { main: step(&["no-such-program"], ""), ..Plan::default() };
        assert!(run(&plan).unwrap_err().to_string().contains("Test could not start"));
    }

    /// A launcher that ends at once, and a game that goes on.
    #[test]
    fn waits_for_what_a_launcher_starts() {
        let dir = tempfile::tempdir().unwrap();
        let system = std::env::var("SystemRoot").unwrap();
        let game = dir.path().join("game.exe");
        std::fs::copy(Path::new(&system).join(r"System32\PING.EXE"), &game).unwrap();
        let line = format!(r#"start "" /b "{}" -n 4 127.0.0.1"#, game.display());
        let mut main = step(&["cmd", "/c"], &line);
        main.home = Some(dir.path().into());
        main.env.insert("A".into(), "B".into());
        let done = run(&Plan { main, ..Plan::default() }).unwrap();
        assert!(done.played > Duration::from_secs(2), "{done:?}");
    }

    #[test]
    fn kinds_of_programs() {
        let system = PathBuf::from(std::env::var("SystemRoot").unwrap()).join("System32");
        assert!(is_console_program(&system.join("cmd.exe")));
        assert!(!is_console_program(&system.join("msiexec.exe")));
        assert!(is_console_program(Path::new("a.BAT")) && !is_console_program(Path::new("a.pdf")));
        assert!(inside(Path::new(r"\\?\C:\Games\X\a.exe"), Path::new(r"\\?\c:\games\x")));
        assert!(!inside(Path::new(r"\\?\C:\Games\X2\a.exe"), Path::new(r"\\?\C:\Games\X")));
    }
}
