//! The AppleScript runner and its error sentences.
use alfred_core::platform::Perm;
use alfred_core::proc::Proc;
use alfred_core::{AlfredError, Res, bail};

const APPS: [&str; 4] = ["Safari", "Google Chrome", "Brave Browser", "Microsoft Edge"];
const SAFARI_HINT: &str = "In Safari: Settings > Advanced > tick 'Show features for web developers', \
                           then Develop menu > 'Allow JavaScript from Apple Events'.";

/// The app name goes into scripts, so only names from the fixed table pass.
pub(crate) fn check_app(app: &str) -> Res<()> {
    if !APPS.contains(&app) {
        bail!("I can drive Safari, Chrome, Brave or Edge, not {app}.");
    }
    Ok(())
}

/// Runs `script` with `argv`; the trimmed output, or a sentence that says what to do.
pub(crate) fn osa(
    proc: &(dyn Proc + 'static),
    app: &str,
    script: &str,
    argv: &[&str],
    timeout: f64,
) -> Res<String> {
    let res = proc.osascript(script, argv, timeout);
    if res.ok() {
        return Ok(res.text().trim().to_owned());
    }
    let msg = match res.err.trim() {
        "" => "osascript failed",
        m => m,
    };
    let low = msg.to_lowercase();
    let has = |part: &str| low.contains(part);
    if has("javascript") && (has("apple events") || has("turned off") || has("allow")) {
        let hint = if app == "Safari" {
            SAFARI_HINT.to_owned()
        } else {
            format!("In {app}: View menu > Developer > 'Allow JavaScript from Apple Events'.")
        };
        return Err(AlfredError::needs_user(format!("JavaScript from Apple Events is off. {hint}")));
    }
    if has("-1743") || has("not authorized") {
        let which = if has("system events") { Perm::Apps } else { Perm::Browser };
        return Err(AlfredError::needs_user(format!(
            "macOS has not allowed me to control {app}. {}",
            which.fix()
        )));
    }
    if has("not allowed to send keystrokes") || has("assistive access") {
        return Err(AlfredError::needs_user(format!(
            "macOS has not given me Accessibility access, which key presses need. {}",
            Perm::Accessibility.fix()
        )));
    }
    if res.code == 124 {
        bail!("{app} did not answer in time.");
    }
    bail!("{msg}")
}

/// `body` inside a tell block for one of the known browsers.
pub(crate) fn tell(
    proc: &(dyn Proc + 'static),
    app: &str,
    body: &str,
    argv: &[&str],
    timeout: f64,
) -> Res<String> {
    check_app(app)?;
    let script = format!("on run argv\ntell application \"{app}\"\n{body}\nend tell\nend run");
    osa(proc, app, &script, argv, timeout)
}

/// A real key press through System Events, with the browser in front.
pub(crate) fn stroke(proc: &(dyn Proc + 'static), app: &str, stroke: &str, argv: &[&str]) -> Res<()> {
    check_app(app)?;
    let script = format!(
        "on run argv\ntell application \"{app}\" to activate\ndelay 0.2\n\
         tell application \"System Events\" to {stroke}\ndelay 0.3\nend run"
    );
    osa(proc, app, &script, argv, 15.0).map(drop)
}
