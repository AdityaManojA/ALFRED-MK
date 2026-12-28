//! The only module that starts processes. argv only, never a shell.
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::tool::Cancel;

/// How often a cancellable child is looked at.
const CANCEL_STEP: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, PartialEq)]
pub struct Cmd {
    pub argv: Vec<String>,
    pub timeout_s: f64, // default 10
    pub stdin: Vec<u8>,
    pub env: Vec<(String, String)>, // added to the inherited environment
    pub env_remove: Vec<String>,
    pub cwd: Option<std::path::PathBuf>,
}
impl Cmd {
    pub fn new<S: AsRef<OsStr>>(argv: impl IntoIterator<Item = S>) -> Self {
        let argv = argv.into_iter().map(|a| a.as_ref().to_string_lossy().into_owned()).collect();
        Self { argv, timeout_s: 10.0, stdin: vec![], env: vec![], env_remove: vec![], cwd: None }
    }
    pub fn timeout(mut self, s: f64) -> Self {
        self.timeout_s = s;
        self
    }
    pub fn stdin(mut self, b: impl Into<Vec<u8>>) -> Self {
        self.stdin = b.into();
        self
    }
    pub fn env(mut self, k: &str, v: &str) -> Self {
        self.env.push((k.into(), v.into()));
        self
    }
    pub fn env_remove(mut self, k: &str) -> Self {
        self.env_remove.push(k.into());
        self
    }
    pub fn cwd(mut self, p: impl Into<std::path::PathBuf>) -> Self {
        self.cwd = Some(p.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ProcResult {
    pub code: i32,
    pub out: Vec<u8>,
    pub err: String,
}
impl ProcResult {
    pub fn ok(&self) -> bool {
        self.code == 0
    }
    /// stdout as text (lossy UTF-8), not trimmed.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.out).into_owned()
    }
}

pub trait Proc: Send + Sync {
    /// Never fails: missing program (or empty argv) = 127, timeout = 124 with err "timeout"
    /// (the child's process group is killed), any other OS error = 126.
    fn run(&self, cmd: &Cmd) -> ProcResult;
    /// For a long child: it is killed as after a timeout once `cancel` is set.
    fn run_until(&self, cmd: &Cmd, cancel: &Cancel) -> ProcResult {
        let _ = cancel;
        self.run(cmd)
    }
    /// Detached, no pipes. The pid, or 0 on failure.
    fn spawn(&self, cmd: &Cmd) -> u32;
    /// Absolute path of a program, or None. Searches PATH plus /opt/homebrew/bin,
    /// /usr/local/bin and ~/.local/bin: an app started from Finder has a bare PATH.
    fn which(&self, name: &str) -> Option<String>;
    /// run + spawn calls since start (idle-budget test).
    fn launches(&self) -> u64;
}
impl dyn Proc {
    /// macOS: the script goes in on stdin and values as argv ("on run argv"), so no value is
    /// ever part of the script. Arrives at run() as ["osascript", "-", args...].
    pub fn osascript(&self, script: &str, args: &[&str], timeout_s: f64) -> ProcResult {
        let argv = ["osascript", "-"].into_iter().chain(args.iter().copied());
        self.run(&Cmd::new(argv).stdin(script).timeout(timeout_s))
    }
}
/// A quoted AppleScript string literal, for the few places that cannot use argv
/// (`tell application "X"`). Escapes \ and ", drops control characters.
pub fn as_quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars().filter(|c| !c.is_control()) {
        if matches!(c, '\\' | '"') {
            out.push('\\');
        }
        out.push(c);
    }
    out + "\""
}

/// Children get the same extended PATH that which() searches, so yt-dlp finds ffmpeg too.
pub struct RealProc {
    path: Vec<PathBuf>,
    launches: AtomicU64,
    /// Spawned children not yet reaped; looked at on the next launch.
    detached: Mutex<Vec<Child>>,
}
impl RealProc {
    pub fn new() -> Self {
        let mut path: Vec<PathBuf> =
            std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
        if cfg!(unix) {
            let local = std::env::home_dir().map(|h| h.join(".local/bin"));
            for dir in ["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from).into_iter().chain(local) {
                if !path.contains(&dir) {
                    path.push(dir);
                }
            }
        }
        Self { path, launches: AtomicU64::new(0), detached: Mutex::default() }
    }
    fn command(&self, cmd: &Cmd) -> std::io::Result<Command> {
        self.launches.fetch_add(1, Ordering::Relaxed);
        self.detached.lock().retain_mut(|c| matches!(c.try_wait(), Ok(None)));
        let (program, args) = cmd.argv.split_first().ok_or(std::io::ErrorKind::NotFound)?;
        let mut c = Command::new(program);
        c.args(args);
        if let Ok(path) = std::env::join_paths(&self.path) {
            c.env("PATH", path);
        }
        if std::env::var_os("LANG").is_none() {
            c.env("LANG", "en_US.UTF-8"); // an app started from the Dock has none
        }
        for k in &cmd.env_remove {
            c.env_remove(k);
        }
        c.envs(cmd.env.iter().map(|(k, v)| (k, v)));
        if let Some(dir) = &cmd.cwd {
            c.current_dir(dir);
        }
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut c, 0);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // CREATE_NO_WINDOW
        Ok(c)
    }
    fn finish(&self, cmd: &Cmd, cancel: Option<&Cancel>) -> ProcResult {
        let started = self.command(cmd).and_then(|mut c| {
            let input = if cmd.stdin.is_empty() { Stdio::null() } else { Stdio::piped() };
            c.stdin(input).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()
        });
        let mut child = match started {
            Ok(c) => c,
            Err(e) => return could_not_start(e),
        };
        let pid = child.id();
        let (out, err) = (drain(child.stdout.take()), drain(child.stderr.take()));
        if let Some(mut pipe) = child.stdin.take() {
            let bytes = cmd.stdin.clone();
            // A child may exit without reading its input.
            std::thread::spawn(move || drop(pipe.write_all(&bytes)));
        }
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let status = child.wait();
            let (out, err) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
            let _ = tx.send(match status {
                Ok(s) => {
                    ProcResult { code: exit_code(s), out, err: String::from_utf8_lossy(&err).into_owned() }
                }
                Err(e) => failed(126, e),
            });
        });
        let limit = Duration::try_from_secs_f64(cmd.timeout_s.max(0.0)).unwrap_or(Duration::MAX);
        let started = Instant::now();
        loop {
            let left = limit.saturating_sub(started.elapsed());
            let step = if cancel.is_some() { left.min(CANCEL_STEP) } else { left };
            if let Ok(done) = rx.recv_timeout(step) {
                return done;
            }
            if step == left || cancel.is_some_and(Cancel::is_set) {
                kill_tree(pid);
                return failed(124, "timeout");
            }
        }
    }
}
impl Default for RealProc {
    fn default() -> Self {
        Self::new()
    }
}
fn failed(code: i32, err: impl ToString) -> ProcResult {
    ProcResult { code, out: vec![], err: err.to_string() }
}
fn could_not_start(e: std::io::Error) -> ProcResult {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    if matches!(e.kind(), NotFound | NotADirectory) { failed(127, "not found") } else { failed(126, e) }
}
/// Reads a pipe to its end on a thread of its own: a full pipe would stop the child.
fn drain(pipe: Option<impl Read + Send + 'static>) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut all = vec![];
        if let Some(mut p) = pipe {
            let _ = p.read_to_end(&mut all); // what arrived before an error still counts
        }
        all
    })
}
fn exit_code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        return -signal;
    }
    status.code().unwrap_or(126)
}
fn kill_tree(pid: u32) {
    #[cfg(unix)]
    if let Ok(pid @ 2..) = i32::try_from(pid) {
        // SAFETY: killpg takes no pointers; the group was created for this child by process_group(0).
        unsafe { libc::killpg(pid, libc::SIGKILL) };
    }
    #[cfg(windows)]
    {
        let mut c = Command::new("taskkill");
        c.args(["/T", "/F", "/PID", &pid.to_string()]);
        std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // CREATE_NO_WINDOW
        let _ = c.output();
    }
}
impl Proc for RealProc {
    fn run(&self, cmd: &Cmd) -> ProcResult {
        self.finish(cmd, None)
    }
    fn run_until(&self, cmd: &Cmd, cancel: &Cancel) -> ProcResult {
        self.finish(cmd, Some(cancel))
    }
    fn spawn(&self, cmd: &Cmd) -> u32 {
        let started = self
            .command(cmd)
            .and_then(|mut c| c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn());
        match started {
            Ok(child) => {
                let pid = child.id();
                self.detached.lock().push(child);
                pid
            }
            Err(e) => {
                log::warn!("could not start {}: {e}", cmd.argv.first().map_or("nothing", String::as_str));
                0
            }
        }
    }
    fn which(&self, name: &str) -> Option<String> {
        let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat", ""] } else { &[""] };
        let dirs = if name.contains(['/', '\\']) { &[PathBuf::new()][..] } else { &self.path[..] };
        dirs.iter()
            .flat_map(|d| endings.iter().map(move |e| d.join(format!("{name}{e}"))))
            .find(|p| p.is_absolute() && runnable(p))
            .map(|p| p.to_string_lossy().into_owned())
    }
    fn launches(&self) -> u64 {
        self.launches.load(Ordering::Relaxed)
    }
}
fn runnable(path: &Path) -> bool {
    let Ok(meta) = path.metadata() else { return false };
    #[cfg(unix)]
    if std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111 == 0 {
        return false;
    }
    meta.is_file()
}

#[cfg(all(test, unix, feature = "testkit"))]
mod tests {
    use super::*;

    fn sh(script: &str) -> Cmd {
        Cmd::new(["/bin/sh", "-c", script])
    }

    #[test]
    fn runs_with_input_environment_and_folder() {
        let p = RealProc::new();
        let cmd = sh("cat; echo $A$HOME; pwd; echo bad >&2; exit 3");
        let r = p.run(&cmd.stdin("in ").env("A", "x").env_remove("HOME").cwd("/"));
        assert_eq!((r.code, r.text().as_str(), r.err.as_str()), (3, "in x\n/\n", "bad\n"));
        assert!(!r.ok() && p.launches() == 1);
        assert_eq!(p.run(&sh("kill -9 $$")).code, -9);
        assert!(p.run(&sh("exit 0").stdin(vec![b'x'; 1_000_000])).ok()); // never reads its input
        assert_eq!(p.run(&sh("head -c 1000000 /dev/zero")).out.len(), 1_000_000);
    }

    #[test]
    fn failures_are_codes() {
        let p = RealProc::new();
        assert_eq!(p.run(&Cmd::new(["alfred-no-such-program"])), failed(127, "not found"));
        assert_eq!(p.run(&Cmd::new([""; 0])).code, 127);
        assert_eq!(p.run(&Cmd::new(["/"])).code, 126);
        assert_eq!(p.spawn(&Cmd::new(["alfred-no-such-program"])), 0);
        assert_eq!(p.which("alfred-no-such-program"), None);
        assert_eq!(p.which("/etc/hosts"), None); // not a program
        assert_eq!(p.which("/bin/sh"), Some("/bin/sh".into()));
        assert!(p.which("sh").is_some_and(|s| s.ends_with("/sh")));
    }

    #[test]
    fn a_timeout_kills_the_whole_group() {
        let (p, dir) = (RealProc::new(), std::env::temp_dir());
        let mark = dir.join(format!("alfred-kill-{}", std::process::id()));
        let start = Instant::now();
        let script = format!("(sleep 0.4; touch '{}') & sleep 30", mark.display());
        assert_eq!(p.run(&sh(&script).timeout(0.05)), failed(124, "timeout"));
        assert!(start.elapsed().as_secs() < 5);
        assert!(!p.run(&sh(&format!("sleep 0.6; test -e '{}'", mark.display()))).ok());
    }

    #[test]
    fn a_cancelled_child_is_killed_and_an_uncancelled_one_ends_by_itself() {
        let (p, cancel) = (RealProc::new(), Cancel::default());
        assert_eq!(p.run_until(&sh("sleep 0.25; echo ok"), &cancel).text(), "ok\n");
        let (stop, start) = (cancel.clone(), Instant::now());
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            stop.set();
        });
        assert_eq!(p.run_until(&sh("sleep 30").timeout(60.0), &cancel).code, 124);
        assert!(start.elapsed().as_secs() < 5);
    }

    #[test]
    fn spawned_children_are_reaped_on_the_next_launch() {
        let p = RealProc::new();
        assert!(p.spawn(&sh("exit 0")) > 0);
        while !matches!(p.detached.lock()[0].try_wait(), Ok(Some(_))) {
            std::thread::yield_now();
        }
        p.run(&sh("exit 0"));
        assert!(p.detached.lock().is_empty() && p.launches() == 2);
    }

    #[test]
    fn applescript_values_travel_as_argv_or_quoted() {
        assert_eq!(as_quote("a\"b\\c\n\u{7}d"), r#""a\"b\\cd""#);
        let fake = crate::testkit::FakeProc::default();
        fake.on(&["osascript"], "front");
        let r = (&fake as &dyn Proc).osascript("on run argv", &["x; y"], 3.0);
        let cmd = fake.ran.lock()[0].clone();
        assert_eq!(
            (r.text().as_str(), cmd.argv),
            ("front", vec!["osascript".into(), "-".into(), "x; y".into()])
        );
        assert_eq!((cmd.stdin.as_slice(), cmd.timeout_s), (&b"on run argv"[..], 3.0));
    }
}
