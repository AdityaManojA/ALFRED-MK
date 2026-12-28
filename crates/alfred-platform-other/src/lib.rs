//! Windows and Linux Platforms, argv only, compiled and tested on every OS.
mod keys;
mod linux;
mod scripts;
mod windows;

use std::sync::Arc;

use alfred_core::platform::Platform;
use alfred_core::{AlfredError, Core, Res};
pub use linux::Desk;

pub fn windows(core: &Arc<Core>) -> Arc<dyn Platform> {
    Arc::new(windows::Windows { core: core.clone() })
}
pub fn linux(core: &Arc<Core>) -> Arc<dyn Platform> {
    linux_on(core, Desk::now(core))
}
/// For the tests: any session, whatever this machine has.
pub fn linux_on(core: &Arc<Core>, desk: Desk) -> Arc<dyn Platform> {
    Arc::new(linux::Linux::new(core, desk))
}

/// A real scheme and no spaces or double quotes: a bare path or file: URL would run as a program.
fn web_address(url: &str) -> Res<&str> {
    let url = url.trim();
    let scheme = regex::Regex::new(r#"^[A-Za-z][A-Za-z0-9+.-]+:[^\s"]+$"#);
    let ok = scheme.is_ok_and(|r| r.is_match(url))
        && !url.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("file:"));
    if ok { Ok(url) } else { Err(AlfredError::user("That is not a web address.")) }
}

/// An app name that cannot be read as an option or a path to some file on disk.
fn app_name(name: &str) -> Res<&str> {
    let name = name.trim();
    if name.is_empty() || name.starts_with('-') || name.contains(['/', '\\', ':']) {
        return Err(AlfredError::user("I did not catch which app to open."));
    }
    // These are programs too: "open reboot" would skip the power actions' confirmation.
    let stem = name.to_lowercase();
    if ["shutdown", "reboot", "poweroff", "halt", "logoff"].contains(&stem.trim_end_matches(".exe")) {
        return Err(AlfredError::user("I will not open that as an app."));
    }
    Ok(name)
}

fn not_installed(program: &str) -> AlfredError {
    AlfredError::user(format!("That needs {program}, which is not installed."))
}

/// Puts the old clipboard back.
type Restore = Box<dyn FnOnce() -> Res<()> + Send>;
/// Clipboard paste into the focused app; `restore` runs half a second later, after the app has read the
/// clipboard.
fn paste(p: &dyn Platform, core: &Arc<Core>, text: &str, restore: Option<Restore>) -> Res<()> {
    p.clipboard_set(text)?;
    let pressed = p.hotkey(&["mod", "v"]);
    if let Some(restore) = restore {
        let workers = core.workers.clone();
        let restore = move || drop(restore()); // nobody is left to tell
        core.timers.after(0.5, Box::new(move || workers.spawn("clipboard-restore", Box::new(restore))));
    }
    pressed
}
