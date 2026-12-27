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
    chat: PathBuf,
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
    let mut options = std::fs::File::options();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600); // they hold what the user said and did
    let mut f = options.create(true).append(true).open(file)?;
    f.write_all(format!("{line}\n").as_bytes())
}

/// Idempotent. ~/.alfred/logs/alfred.log, rotated at 2 MB x 3; stderr too when debug or
/// ALFRED_DEBUG=1. Every line is redacted. Third-party crates log at Warn and above only.
pub fn setup(paths: &Paths, secrets: Secrets, debug: bool) -> Res<()> {
    let debug = debug || std::env::var("ALFRED_DEBUG").is_ok_and(|v| v == "1");
    let dir = std::fs::create_dir_all(paths.log_dir());
    let file = paths.log_dir().join("alfred.log");
    #[cfg(unix)] // a log from before it was private
    let _ = std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o600));
    // Nowhere to write: stderr is better than silence.
    let target =
        Target { chat: paths.log_dir().join("chat.log"), file, secrets, stderr: debug || dir.is_err() };
    let sink = SINK.get_or_init(|| Sink(Mutex::default()));
    *sink.0.lock() = Some(Arc::new(target));
    log::set_max_level(if debug { log::LevelFilter::Debug } else { log::LevelFilter::Info });
    let ours = log::set_logger(sink).is_ok() || std::ptr::addr_eq(log::logger(), sink);
    if ours { Ok(()) } else { Err(AlfredError::internal("another logger is installed")) }
}
/// One line of the conversation log, ~/.alfred/logs/chat.log: `who` is a speaker or "tool <name>".
/// Rotated and redacted like alfred.log, never on stderr. Nothing before setup().
pub fn chat(who: &str, text: &str) {
    let Some(sink) = SINK.get() else { return };
    let Some(to) = sink.0.lock().clone() else { return };
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let line = hide_passwords(&redact(&format!("{} {who}: {text}", stamp()), &(to.secrets)()));
    let _one_at_a_time = sink.0.lock();
    let _ = append(&to.chat, &line);
}
/// "my password is x" -> "my password is ***", for text that says what the user said.
/// shortcut: hides one word after "password", hide the rest of the sentence if people dictate phrases
pub fn hide_passwords(text: &str) -> String {
    static SAID: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r#"(?i)\b(pass(?:word|code|phrase)["'\s:=]+(?:(?:is|as)\b["'\s:=]+)?)([^\s"']+)"#).ok()
    });
    let Some(re) = SAID.as_ref() else { return text.to_owned() };
    let hide = |c: &regex::Captures| match c[2].to_lowercase().starts_with("field") {
        true => c[0].to_owned(),
        false => format!("{}***", &c[1]),
    };
    re.replace_all(text, hide).into_owned()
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
/// Text that looks like a password, a code or a card number: not for the memory, the model or a search
/// result. A phone number with its country code counts too; that is the safe side.
pub fn looks_private(text: &str) -> bool {
    const WORD: &str = r"\b(?:pass(?:word|code|phrase)|pin|otp|cvv|(?:one time|security|verification|login) code|(?:api|secret|access|private) ?key|access ?token|(?:seed|recovery) phrase|(?:account|routing) number|iban)\b";
    /// As settings files write it, also at the end of a longer name: DB_PASSWORD=, "clientSecret":, <password>
    const SETTING: &str = r#"(?:passwords?|passwd|pwd|secret|token)["'\s]*[=:>]"#;
    /// What may follow "password" without being one.
    const PLAIN: &str = " again and or but for field manager reset protected please in on of now today because \
                         when so that which it i ";
    static SHAPES: LazyLock<Option<[Regex; 4]>> = LazyLock::new(|| {
        let after =
            r#"["'\s]*(?:number\s+)?(?:(?:for|to|of|on)\s+(?:\S+\s+){1,4}?)?(?:\d|(?:is|was)\b|[=:])"#;
        Some([
            Regex::new(r"\*\*\*|(?:\d[ -]?){12,19}").ok()?,
            Regex::new(&format!(
                r"(?i){WORD}{after}|{WORD}['’]s\s+\S|{SETTING}|\b(?:is|was) (?:my|the|your|his|her) (?:\w+ ){{0,2}}{WORD}"
            ))
            .ok()?,
            Regex::new(&format!("(?i){WORD}")).ok()?,
            Regex::new(r"(?i)\bpass(?:word|code|phrase)\s+(\S+)").ok()?,
        ])
    });
    let Some([number, said, word, next]) = SHAPES.as_ref() else { return true };
    let text = &text.replace(['_', '-'], " "); // wifi_password, api-key
    let bare = |c: regex::Captures| {
        let after = c[1].trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
        !after.is_empty() && !PLAIN.contains(&format!(" {after} "))
    };
    let digits = text.chars().filter(char::is_ascii_digit).count();
    number.is_match(text)
        || said.is_match(text)
        || (digits >= 4 && word.is_match(text))
        || next.captures_iter(text).any(bare)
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
    fn spoken_passwords_are_hidden() {
        for (said, want) in [
            ("My password is hunter2, go", "My password is *** go"),
            (r#"{"goal":"log in with password hunter2"}"#, r#"{"goal":"log in with password ***"}"#),
            (r#"{"password":"hunter2"}"#, r#"{"password":"***"}"#),
            ("Passcode: 1234", "Passcode: ***"),
            ("That is a password field. Please", "That is a password field. Please"),
            ("Type the password.", "Type the password."),
        ] {
            assert_eq!(hide_passwords(said), want);
        }
    }

    #[test]
    fn private_text_is_recognised() {
        for text in [
            "the OTP is 48 21 90",
            "my password for the bank is hunter2",
            "hunter2 is my wifi password",
            "PIN: 4471",
            "4471, that was the pin",
            "card 4111 1111 1111 1111",
            "the key is ***",
            "my security code is seven",
            "DB_PASSWORD=hunter2",
            "wifi_password: hunter2",
            "api_key = abcdef98xyz",
            "client_secret: abcdef",
            "access_token: abcdef",
            r#""clientSecret": "abcdef""#,
            r#""apiKey": "abcdef""#,
            "<password>hunter2</password>",
            "pwd=hunter2",
            "passwords: hunter2, hunter3",
            "password hunter2",
            "my wifi password's sunshine",
            "my wifi password’s sunshine",
            "change the password to sunshine",
            "the password sunshine",
            "my bank account number is 1234567890",
            "IBAN DE89 3704 0044",
            "routing number 021000021",
        ] {
            assert!(looks_private(text), "{text}");
        }
        for text in [
            "I forgot my password again",
            "pin that note to the top",
            "call me on Friday at 5",
            "my sister Mira moved to Pune on 2026-03-10",
            "the lease costs 1,200 a month",
            "he has a passport",
            "my password manager is slow",
            "I opened an account in 2024",
            "the secret of good tea",
        ] {
            assert!(!looks_private(text), "{text}");
        }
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
