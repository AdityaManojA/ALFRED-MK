//! The `log` facade is the API (log::info! etc). This installs the sink.
use std::backtrace::Backtrace;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, OnceLock, mpsc};
use std::time::Duration;

use parking_lot::Mutex;
use regex::Regex;

use crate::paths::Paths;
use crate::{AlfredError, Res};

pub type Secrets = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

const MAX_BYTES: u64 = 2_000_000;
const KEEP: usize = 3;

struct Target {
    file: PathBuf,
    secrets: Secrets,
    stderr: bool,
}
/// The one logger the `log` crate allows per process; setup() points it at a file.
struct Sink(Mutex<Option<Arc<Target>>>);
static SINK: OnceLock<Sink> = OnceLock::new();

impl log::Log for Sink {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Warn || m.target().starts_with("alfred")
    }
    fn log(&self, r: &log::Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let Some(to) = self.0.lock().clone() else { return };
        let level = &r.level().as_str()[..1];
        let line = format!("{} {level} {} {}", stamp(), r.target(), r.args());
        let line = redact(&line, &(to.secrets)()); // before the lock: secrets() reads the config
        let _one_at_a_time = self.0.lock();
        // A full disk must not take the app down, and there is nowhere left to report it.
        let _ = append(&to.file, &line);
        if to.stderr {
            let _ = writeln!(std::io::stderr(), "{line}");
        }
    }
    fn flush(&self) {}
}

fn stamp() -> impl std::fmt::Display {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S,%3f")
}
/// Appends one line, first moving a full file to .1 (then .2, .3).
fn append(file: &Path, line: &str) -> std::io::Result<()> {
    if file.metadata().is_ok_and(|m| m.len() + line.len() as u64 >= MAX_BYTES) {
        let numbered = |n: usize| match n {
            0 => file.to_owned(),
            n => PathBuf::from(format!("{}.{n}", file.display())),
        };
        for n in (0..KEEP).rev() {
            let _ = std::fs::rename(numbered(n), numbered(n + 1)); // a missing number is normal
        }
    }
    let mut f = std::fs::File::options().create(true).append(true).open(file)?;
    f.write_all(format!("{line}\n").as_bytes())
}

/// Idempotent. ~/.alfred/logs/alfred.log, rotated at 2 MB x 3; stderr too when debug or
/// ALFRED_DEBUG=1. Every line is redacted. Third-party crates log at Warn and above only.
pub fn setup(paths: &Paths, secrets: Secrets, debug: bool) -> Res<()> {
    let debug = debug || std::env::var("ALFRED_DEBUG").is_ok_and(|v| v == "1");
    let dir = std::fs::create_dir_all(paths.log_dir());
    let file = paths.log_dir().join("alfred.log");
    // Nowhere to write: stderr is better than silence.
    let target = Target { file, secrets, stderr: debug || dir.is_err() };
    let sink = SINK.get_or_init(|| Sink(Mutex::default()));
    *sink.0.lock() = Some(Arc::new(target));
    log::set_max_level(if debug { log::LevelFilter::Debug } else { log::LevelFilter::Info });
    let ours = log::set_logger(sink).is_ok() || std::ptr::addr_eq(log::logger(), sink);
    if ours { Ok(()) } else { Err(AlfredError::internal("another logger is installed")) }
}
/// Replaces each secret of 4+ characters, AIza[0-9A-Za-z_-]{20,} and sk-[A-Za-z0-9]{20,}
/// with "***".
pub fn redact(text: &str, secrets: &[String]) -> String {
    static SHAPES: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new("AIza[0-9A-Za-z_-]{20,}|sk-[A-Za-z0-9]{20,}").ok());
    let mut secrets: Vec<&String> = secrets.iter().filter(|s| s.chars().count() >= 4).collect();
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len())); // one secret may contain another
    let mut out = text.to_owned();
    for s in secrets {
        out = out.replace(s.as_str(), "***");
    }
    match SHAPES.as_ref() {
        Some(re) => re.replace_all(&out, "***").into_owned(),
        None => out,
    }
}
const REPORTER: &str = "crash-report";
/// std::panic hook: appends a redacted backtrace to paths.crash_log(), calls on_crash(summary).
/// Both happen on a thread of their own, because the panicking thread may hold any lock.
pub fn install_crash_hook(paths: &Paths, secrets: Secrets, on_crash: Arc<dyn Fn(&str) + Send + Sync>) {
    let file = paths.crash_log();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("?");
        if name == REPORTER {
            return; // on_crash itself panicked
        }
        let what = info.payload_as_str().unwrap_or("panic");
        let place = info.location().map(|l| format!(" ({}:{})", l.file(), l.line())).unwrap_or_default();
        let summary = match name {
            "main" => what.to_owned(),
            _ => format!("thread {name}: {what}"),
        };
        let trace = Backtrace::force_capture();
        let (file, secrets, on_crash) = (file.clone(), secrets.clone(), on_crash.clone());
        let (done, finished) = mpsc::channel::<()>();
        let report = move || {
            let secrets = secrets();
            let summary: String = redact(&summary, &secrets).chars().take(200).collect();
            let _ = std::fs::create_dir_all(file.parent().unwrap_or(Path::new("")));
            let entry = redact(&format!("{summary}{place}\n{trace}"), &secrets);
            let _ = append(&file, &format!("{} {entry}", stamp()));
            log::error!("crash: {summary}");
            on_crash(&summary);
            drop(done);
        };
        if std::thread::Builder::new().name(REPORTER.into()).spawn(report).is_ok() {
            let _ = finished.recv_timeout(Duration::from_secs(2)); // the process may be about to end
        }
    }));
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;

    #[test]
    fn redacts_the_longest_secret_first() {
        let secrets = ["alpha-secret-1", "alpha-secret-1-long", "abc"].map(String::from);
        let line = format!(
            "a=alpha-secret-1-long b=alpha-secret-1 abc AIza{} sk-{}",
            "x".repeat(30),
            "a1".repeat(12)
        );
        assert_eq!(redact(&line, &secrets), "a=*** b=*** abc *** ***");
    }

    #[test]
    fn rotates_and_keeps_three_old_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.log");
        for n in 0..5 {
            append(&file, &format!("start {n}")).unwrap();
            std::fs::File::options().write(true).open(&file).unwrap().set_len(MAX_BYTES).unwrap();
        }
        append(&file, "last").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "last\n");
        let first = std::fs::read_to_string(dir.path().join("a.log.3")).unwrap();
        assert!(first.starts_with("start 2\n"));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 4);
    }
}
