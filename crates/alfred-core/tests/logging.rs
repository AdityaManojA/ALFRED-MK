//! The logger and the panic hook are per process, so they get a test binary of their own.
#![cfg(feature = "testkit")]
use std::sync::Arc;

use alfred_core::logging::{Secrets, chat, install_crash_hook, setup};
use alfred_core::testkit::TestBed;
use parking_lot::Mutex;

#[test]
fn log_file_and_crash_log_are_redacted() {
    let bed = TestBed::new();
    bed.core.config.set("gemini_api_key", "super-secret-value".into()).unwrap();
    let config = bed.core.config.clone();
    let secrets: Secrets = Arc::new(move || config.secret_values());
    setup(&bed.core.paths, secrets.clone(), false).unwrap();
    setup(&bed.core.paths, secrets.clone(), false).unwrap();
    log::info!(target: "alfred_money", "tool.done name=weather key=super-secret-value");
    log::debug!(target: "alfred_money", "too detailed");
    log::info!(target: "reqwest", "third-party chatter");
    log::warn!(target: "reqwest", "third-party trouble");
    let text = std::fs::read_to_string(bed.core.paths.log_dir().join("alfred.log")).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert!(lines[0].ends_with(" I alfred_money tool.done name=weather key=***"));
    assert!(lines[1].ends_with(" W reqwest third-party trouble"));

    chat("User", "open my\nmail super-secret-value");
    chat("Alfred", "Done.");
    let file = bed.core.paths.log_dir().join("chat.log");
    let text = std::fs::read_to_string(&file).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[0].ends_with(" User: open my mail ***") && lines[1].ends_with(" Alfred: Done."), "{text}");
    #[cfg(unix)]
    for name in ["chat.log", "alfred.log"] {
        use std::os::unix::fs::PermissionsExt;
        let mode = file.with_file_name(name).metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{name}");
    }

    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = seen.clone();
    install_crash_hook(
        &bed.core.paths,
        secrets,
        Arc::new(move |s| {
            log.lock().push(s.to_owned());
            assert!(!s.contains("bad callback"));
        }),
    );
    let run = |f: fn()| std::thread::Builder::new().name("tool-1".into()).spawn(f).unwrap().join();
    assert!(run(|| panic!("it broke super-secret-value")).is_err());
    assert!(run(|| panic!("bad callback")).is_err()); // a panicking on_crash is contained
    assert!(run(|| panic!("again")).is_err());
    let _ = std::panic::take_hook();
    assert_eq!(
        *seen.lock(),
        ["it broke ***", "bad callback", "again"].map(|s| format!("thread tool-1: {s}"))
    );
    let text = std::fs::read_to_string(bed.core.paths.crash_log()).unwrap();
    assert!(text.contains("thread tool-1: it broke *** (") && !text.contains("super-secret-value"));
}
