//! Open, quit, focus and stop apps.
use std::path::Path;

use alfred_core::proc::Cmd;
use alfred_core::tool::Cancel;
use alfred_core::{Res, bail};

use crate::MacPlatform;

/// Argv: pid, window title. AXMain is not settable everywhere; AXRaise is what must work.
const RAISE: &str = r#"on run argv
    set wanted to item 2 of argv
    tell application "System Events"
        set p to first process whose unix id is ((item 1 of argv) as integer)
        set w to first window of p whose name is wanted
        try
            set value of attribute "AXMain" of w to true
        end try
        perform action "AXRaise" of w
    end tell
end run"#;

/// Spoken name -> the name `open -a` knows. Exact match only: "code" must not catch "Xcode".
fn alias(spoken: &str) -> Option<&'static str> {
    Some(match spoken.trim().to_lowercase().as_str() {
        "zoom" => "zoom.us",
        "vscode" | "code" | "vs code" => "Visual Studio Code",
        "settings" | "system preferences" => "System Settings",
        "task manager" => "Activity Monitor",
        "chrome" => "Google Chrome",
        "edge" => "Microsoft Edge",
        "brave" => "Brave Browser",
        "teams" => "Microsoft Teams",
        "word" => "Microsoft Word",
        "excel" => "Microsoft Excel",
        "powerpoint" => "Microsoft PowerPoint",
        "file explorer" | "explorer" => "Finder",
        "notepad" => "TextEdit",
        "cmd" | "powershell" => "Terminal",
        _ => return None,
    })
}

/// "/Applications/Notes.app" -> "Notes"
pub(crate) fn stem(path: &str) -> String {
    Path::new(path).file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

/// `open` runs a bare path or a file: URL as a document (a .command file executes), so only a
/// real scheme passes. One letter is a drive, not a scheme.
fn is_web_address(url: &str) -> bool {
    let Some((scheme, _)) = url.split_once(':') else { return false };
    scheme.len() > 1
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
        && !scheme.eq_ignore_ascii_case("file")
}

impl MacPlatform {
    pub(crate) fn open_app(&self, name: &str) -> Res<String> {
        let want = alias(name).unwrap_or(name.trim());
        // A dash would be read as an option, a slash as a path to any bundle on disk.
        if want.is_empty() || want.starts_with('-') || want.contains('/') {
            bail!("I did not catch which app to open.");
        }
        if self.proc().run(&Cmd::new(["open", "-a", want])).ok() {
            return Ok(want.to_owned());
        }
        let found = self.proc().run(&Cmd::new(["mdfind", "-name", want]).timeout(5.0)).text();
        let best = found
            .lines()
            .filter(|p| p.ends_with(".app") && stem(p).to_lowercase().contains(&want.to_lowercase()))
            .min_by_key(|p| (stem(p).chars().count(), p.chars().count()));
        match best {
            Some(app) if self.proc().run(&Cmd::new(["open", app])).ok() => Ok(stem(app)),
            _ => bail!("I could not find an app called {}.", name.trim()),
        }
    }

    pub(crate) fn open_url(&self, url: &str, browser: &str) -> Res<()> {
        let (url, browser) = (url.trim(), browser.trim());
        if !is_web_address(url) {
            bail!("That is not a web address.");
        }
        if browser.is_empty() {
            self.run(&["open", url], "I could not open the browser.")?;
        } else {
            let app = alias(browser).unwrap_or(browser);
            // as in open_app: no option, and no path to any bundle on disk
            if app.starts_with('-') || app.contains('/') {
                bail!("I could not open {browser}.");
            }
            self.run(&["open", "-a", app, url], &format!("I could not open {browser}."))?;
        }
        Ok(())
    }

    /// `open` for a path, not waited for.
    pub(crate) fn launch(&self, open: &[&str], path: &str) -> Res<()> {
        // a leading dash would be read as an option
        if path.starts_with('-') || self.proc().spawn(&Cmd::new(open.iter().chain([&path]))) == 0 {
            bail!("I could not open that.");
        }
        Ok(())
    }

    fn running(&self, name: &str) -> Option<i32> {
        let spoken = name.trim().to_lowercase();
        let real = alias(name).unwrap_or_default().to_lowercase();
        let hit = |n: &str| !n.is_empty() && (n == spoken || n == real);
        self.os.apps().into_iter().find(|(_, n)| hit(&n.to_lowercase())).map(|(pid, _)| pid)
    }

    /// Native, because `tell application X to quit` launches X when it is not running.
    pub(crate) fn quit_app(&self, name: &str) -> Res<()> {
        let Some(pid) = self.running(name) else { bail!("{} is not running.", name.trim()) };
        if !self.os.quit(pid) {
            bail!("I could not quit {}.", name.trim());
        }
        Ok(())
    }

    pub(crate) fn kill_process(&self, pid: i32) -> Res<()> {
        // 0 and below would signal whole process groups
        if pid <= 1 || pid.unsigned_abs() == std::process::id() {
            bail!("I will not stop that process.");
        }
        if !self.os.terminate_pid(pid) {
            bail!("I could not stop process {pid}.");
        }
        Ok(())
    }

    /// True once the app is in front, with the window that has this title on top: the caller may
    /// type into it next.
    pub(crate) fn focus_window(&self, title: &str) -> bool {
        let want = title.trim().to_lowercase();
        if want.is_empty() {
            return false;
        }
        let windows = self.ax.list_windows().unwrap_or_default();
        let hit = windows.iter().find(|w| format!("{} {}", w.title, w.app).to_lowercase().contains(&want));
        let Some(pid) = self.running(hit.map_or(title, |w| &w.app)) else { return false };
        // Activating shows the app's last used window; found by title, it may be another one.
        if let Some(w) = hit.filter(|w| !w.app.to_lowercase().contains(&want))
            && windows.iter().filter(|o| o.app == w.app).count() > 1
            && let Err(e) = self.osa(RAISE, &[&pid.to_string(), &w.title], "I could not raise that window.")
        {
            log::warn!("focus_window: {}", e.say);
            return false;
        }
        // Accepted is not done: macOS switches later, or not at all.
        self.os.activate(pid)
            && (0..20).any(|_| {
                self.os.front().is_some_and(|(front, _)| front == pid) || {
                    self.core.clock.wait(0.1, &Cancel::default());
                    false
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use alfred_core::AlfredError;
    use alfred_core::platform::{WinState, WindowInfo};
    use parking_lot::Mutex;

    use crate::testing::{EVIL, Rig};

    #[test]
    fn the_front_app_is_native() {
        let r = Rig::new();
        assert_eq!(r.p().frontmost(), ("Safari".into(), "Apple".into()));
        assert_eq!(r.p().default_browser(), "Brave Browser");
        assert_eq!(r.p().running_apps(), ["Safari", "Notes"]); // the nameless app is left out
        r.os.apps.lock().clear();
        assert_eq!(r.p().frontmost(), Default::default());
        let seen = Arc::new(Mutex::new(vec![]));
        let log = seen.clone();
        let guard = r.p().on_frontmost_changed(Arc::new(move |a, t| log.lock().push(format!("{a} {t}"))));
        r.os.front_fn.lock().clone().unwrap()("Notes", "x");
        drop(guard);
        assert_eq!(*seen.lock(), ["Notes x"]);
        assert!(r.os.front_fn.lock().is_none() && r.bed.proc.argvs().is_empty());
    }

    #[test]
    fn windows_go_through_the_driver() {
        let r = Rig::new();
        *r.ax.windows.lock() =
            Ok(vec![WindowInfo { app: "Notes".into(), title: "Shopping".into(), ..Default::default() }]);
        assert!(r.p().can_move_windows() && r.p().windows()[0].title == "Shopping");
        r.p().move_window("3", 1, 2, 30, 40).unwrap();
        assert_eq!(*r.ax.calls.lock(), ["move 3 1 2 30 40"]);
        let e = r.p().window_state("3", WinState::Minimize).unwrap_err();
        assert_eq!(e.say, "Accessibility is switched off.");
        assert!(r.p().focus_window("shopping"));
        *r.ax.windows.lock() = Err(AlfredError::needs_user("no"));
        assert!(r.p().windows().is_empty());
        assert!(r.p().focus_window("notes")); // by app name, without the driver
        assert_eq!(r.os.done(), ["activate 8", "activate 8"]);
        assert!(!r.p().focus_window("nothing like it") && !r.p().focus_window(" "));
        assert!(r.p().page().is_some() && r.p().ax().is_some());
    }

    #[test]
    fn focus_window_waits_until_the_app_is_in_front() {
        let r = Rig::new();
        *r.os.late.lock() = 5;
        assert!(r.p().focus_window("notes"));
        assert_eq!(r.p().frontmost().0, "Notes");
        *r.os.late.lock() = usize::MAX; // macOS ignores the request
        assert!(!r.p().focus_window("safari"));
        assert_eq!(r.os.done(), ["activate 8", "activate 7"]);
    }

    #[test]
    fn focus_window_raises_the_window_it_found() {
        let r = Rig::new();
        let win = |app: &str, title: &str| WindowInfo {
            app: app.into(),
            title: title.into(),
            ..Default::default()
        };
        *r.ax.windows.lock() =
            Ok(vec![win("Notes", "prod server"), win("Notes", EVIL), win("Safari", "Apple")]);
        r.bed.proc.on(&["osascript"], "");
        assert!(r.p().focus_window("do shell script"));
        assert_eq!(r.bed.proc.argvs(), [["osascript", "-", "8", EVIL]]);
        assert!(r.scripts()[0].contains("AXRaise") && !r.scripts()[0].contains("rm -rf"));
        // nothing to choose: found by app name, or the only window
        assert!(r.p().focus_window("notes") && r.p().focus_window("apple"));
        assert_eq!(r.bed.proc.argvs().len(), 1);
        r.bed.proc.on_result(&["osascript"], 1, "", "Can't get window");
        assert!(!r.p().focus_window("prod server"));
        assert_eq!(r.os.done(), ["activate 8", "activate 8", "activate 7"]);
    }

    #[test]
    fn open_app_aliases_are_exact() {
        for (spoken, real) in [
            ("zoom", "zoom.us"),
            ("VSCode", "Visual Studio Code"),
            ("code", "Visual Studio Code"),
            ("Settings", "System Settings"),
            ("task manager", "Activity Monitor"),
            (" Notes ", "Notes"),
            ("Xcode", "Xcode"),
        ] {
            let r = Rig::new();
            r.bed.proc.on(&["open", "-a"], "");
            assert_eq!(r.p().open_app(spoken).unwrap(), real);
            assert_eq!(r.bed.proc.argvs(), [["open", "-a", real]]);
        }
    }

    #[test]
    fn open_app_falls_back_to_the_shortest_spotlight_match() {
        let r = Rig::new();
        r.bed.proc.on_result(&["open", "-a"], 1, "", "");
        let found = "/Applications/Affinity Photo 2 Helper.app\n/Users/x/affinity-notes.txt\n\
                     /Applications/Affinity Photo 2.app\n";
        r.bed.proc.on(&["mdfind"], found);
        r.bed.proc.on(&["open", "/Applications/Affinity Photo 2.app"], "");
        assert_eq!(r.p().open_app("affinity").unwrap(), "Affinity Photo 2");
        let argvs = r.bed.proc.argvs();
        assert_eq!(argvs[1], ["mdfind", "-name", "affinity"]);
        assert_eq!(argvs[2], ["open", "/Applications/Affinity Photo 2.app"]);
    }

    #[test]
    fn open_app_not_found_or_refused() {
        let r = Rig::new();
        r.bed.proc.on_result(&["open", "-a"], 1, "", "");
        r.bed.proc.on(&["mdfind"], "");
        assert_eq!(r.p().open_app("Nope").unwrap_err().say, "I could not find an app called Nope.");
        for bad in ["", "  ", "-R", "/bin/sh", "../x.app"] {
            assert!(r.p().open_app(bad).is_err());
        }
        assert_eq!(r.bed.proc.argvs().len(), 2); // refused before any process
    }

    #[test]
    fn open_url_wants_a_real_scheme() {
        let r = Rig::new();
        r.bed.proc.on(&["open"], "");
        r.p().open_url("https://example.com/?q=a&b", "").unwrap();
        r.p().open_url("https://example.com", "chrome").unwrap();
        r.p().open_url("steam://install/440", "").unwrap();
        let argvs = r.bed.proc.argvs();
        assert_eq!(argvs[0], ["open", "https://example.com/?q=a&b"]);
        assert_eq!(argvs[1], ["open", "-a", "Google Chrome", "https://example.com"]);
        assert_eq!(argvs[2], ["open", "steam://install/440"]);
        r.bed.proc.on_result(&["open", "-a", "Netscape"], 1, "", "");
        let e = r.p().open_url("https://example.com", "Netscape").unwrap_err();
        assert_eq!(e.say, "I could not open Netscape.");
        for browser in ["/tmp/evil.app", "../evil.app", "-R"] {
            assert!(r.p().open_url("https://example.com", browser).is_err());
        }
        for bad in [
            "",
            "-a Calculator",
            "~/evil.command",
            "/tmp/evil.command",
            "example.com",
            "file:///tmp/evil.command",
            "FILE:/tmp/x",
            "fi\tle:///tmp/x",
            "C:\\x",
        ] {
            assert_eq!(r.p().open_url(bad, "").unwrap_err().say, "That is not a web address.");
        }
        assert_eq!(r.bed.proc.argvs().len(), 4);
    }

    #[test]
    fn reveal_and_open_path_do_not_wait() {
        let r = Rig::new();
        r.p().reveal("/tmp/a b.txt").unwrap();
        r.p().open_path("/tmp/a b.txt").unwrap();
        assert!(r.p().open_path("-a").is_err());
        let spawned: Vec<_> = r.bed.proc.spawned.lock().iter().map(|c| c.argv.clone()).collect();
        assert_eq!(spawned, [vec!["open", "-R", "/tmp/a b.txt"], vec!["open", "/tmp/a b.txt"]]);
    }

    #[test]
    fn quit_app_never_launches() {
        let r = Rig::new();
        r.p().quit_app("notes").unwrap();
        for missing in ["Mail", ""] {
            assert!(r.p().quit_app(missing).unwrap_err().say.ends_with("is not running."));
        }
        assert_eq!(r.os.done(), ["quit 8"]);
        *r.os.works.lock() = false;
        assert_eq!(r.p().quit_app("Notes").unwrap_err().say, "I could not quit Notes.");
        assert!(r.bed.proc.argvs().is_empty());
    }

    #[test]
    fn kill_process_refuses_groups_and_alfred() {
        let r = Rig::new();
        r.p().kill_process(4321).unwrap();
        for pid in [0, 1, -1, i32::MIN, std::process::id() as i32] {
            assert_eq!(r.p().kill_process(pid).unwrap_err().say, "I will not stop that process.");
        }
        assert_eq!(r.os.done(), ["terminate 4321"]);
        *r.os.works.lock() = false;
        assert_eq!(r.p().kill_process(4321).unwrap_err().say, "I could not stop process 4321.");
    }
}
