//! argv.
use std::path::PathBuf;
use std::sync::Arc;

use alfred_core::platform::{Button, Permissions, Platform, Power, Toggle, WinState, WindowInfo};
use alfred_core::proc::Cmd;
use alfred_core::store::atomic_write;
use alfred_core::{AlfredError, Core, Res};

use crate::keys::key;
use crate::{app_name, not_installed, web_address};

const SINK: &str = "@DEFAULT_SINK@";
const MAXIMIZED: &str = "maximized_vert,maximized_horz";
const SCHEME: [&str; 2] = ["org.gnome.desktop.interface", "color-scheme"];
const BROWSERS: &[(&str, &str)] = &[
    ("chrome", "google-chrome"),
    ("google chrome", "google-chrome"),
    ("chromium", "chromium"),
    ("firefox", "firefox"),
    ("brave", "brave-browser"),
    ("edge", "microsoft-edge"),
    ("microsoft edge", "microsoft-edge"),
];
const NO_CLIPBOARD: &str = "I could not reach the clipboard.";
// These keep running to serve the clipboard and would hold our pipes open until the timeout, so
// their output is discarded. The scripts are constants; the text goes in on stdin.
const COPY: [(&str, &str); 2] = [
    ("wl-copy", "exec wl-copy >/dev/null 2>&1"),
    ("xclip", "exec xclip -selection clipboard >/dev/null 2>&1"),
];

#[derive(Clone)]
pub struct Linux {
    pub core: Arc<Core>,
}

/// One argument of a .desktop Exec line: quoted, its special characters escaped.
fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars().filter(|c| !c.is_control()) {
        match c {
            '"' | '`' | '$' | '\\' => out.extend(['\\', c]),
            '%' => out.push_str("%%"),
            _ => out.push(c),
        }
    }
    out + "\""
}

/// The first `NN%` after `from`.
fn percent(text: &str, from: &str) -> Option<u8> {
    let (head, _) = text.split_once(from)?.1.split_once('%')?;
    let digits = head.len() - head.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    head.get(head.len() - digits..)?.parse::<u32>().ok().map(|v| v.min(100) as u8)
}

impl Linux {
    fn have(&self, program: &str) -> bool {
        self.core.proc.which(program).is_some()
    }
    /// Runs a program that must succeed; its stdout. Missing or failing: a sentence.
    fn act(&self, argv: &[&str], failed: &str) -> Res<String> {
        let program = argv.first().copied().unwrap_or("a program");
        let r = self.core.proc.run(&Cmd::new(argv));
        match r.code {
            0 => Ok(r.text()),
            127 => Err(not_installed(program)),
            _ if failed.is_empty() => Err(AlfredError::user(format!("{program} could not do that."))),
            _ => Err(AlfredError::user(failed)),
        }
    }
    /// A query: "" when the program is missing or fails.
    fn ask(&self, argv: &[&str]) -> String {
        if !argv.first().is_some_and(|p| self.have(p)) {
            return String::new();
        }
        let r = self.core.proc.run(&Cmd::new(argv));
        if r.ok() { r.text().trim().to_owned() } else { String::new() }
    }
    fn spawn(&self, argv: &[&str]) -> bool {
        self.core.proc.spawn(&Cmd::new(argv)) != 0
    }
    fn xdg_open(&self, what: &str, failed: &str) -> Res<()> {
        if !self.have("xdg-open") {
            return Err(not_installed("xdg-open"));
        }
        if self.spawn(&["xdg-open", what]) { Ok(()) } else { Err(AlfredError::user(failed)) }
    }
    /// (sink-input index, app name, percent) from `pactl list sink-inputs`.
    fn sink_inputs(&self) -> Vec<(String, String, u8)> {
        let out = self.ask(&["pactl", "list", "sink-inputs"]);
        let block = |b: &str| {
            let name = b.split_once("application.name = \"")?.1.split_once('"')?.0;
            let index = b.split_whitespace().next()?;
            Some((index.to_owned(), name.to_owned(), percent(b, "Volume:")?))
        };
        out.split("Sink Input #").skip(1).filter_map(block).collect()
    }
    fn autostart_file(&self) -> PathBuf {
        self.core.paths.user_home().join(".config/autostart/alfred.desktop")
    }
}

impl Platform for Linux {
    fn name(&self) -> &'static str {
        "linux"
    }

    fn frontmost(&self) -> (String, String) {
        let title = self.ask(&["xdotool", "getactivewindow", "getwindowname"]);
        let app = match title.is_empty() {
            true => String::new(),
            false => self.ask(&["xdotool", "getactivewindow", "getwindowclassname"]),
        };
        (app, title)
    }
    fn open_app(&self, name: &str) -> Res<String> {
        let want = app_name(name)?;
        let low = want.to_lowercase();
        for candidate in [want.to_owned(), low.replace(' ', "-"), low.replace(' ', "")] {
            if self.have(&candidate) && self.spawn(&[&candidate]) {
                return Ok(want.to_owned());
            }
        }
        if self.have("gtk-launch") && self.core.proc.run(&Cmd::new(["gtk-launch", "--", &low])).ok() {
            return Ok(want.to_owned());
        }
        Err(AlfredError::user(format!("I could not find {want}.")))
    }
    fn open_url(&self, url: &str, browser: &str) -> Res<()> {
        let url = web_address(url)?;
        let exe = BROWSERS.iter().find(|(k, _)| k.eq_ignore_ascii_case(browser.trim())).map(|(_, v)| *v);
        if exe.is_some_and(|exe| self.have(exe) && self.spawn(&[exe, url])) {
            return Ok(());
        }
        self.xdg_open(url, "I could not open the browser.")
    }
    fn open_path(&self, path: &str) -> Res<()> {
        if path.starts_with('-') {
            return Err(AlfredError::user("I could not open that."));
        }
        self.xdg_open(path, "I could not open that.")
    }
    fn reveal(&self, path: &str) -> Res<()> {
        let parent = std::path::Path::new(path).parent().map(|p| p.to_string_lossy().into_owned());
        self.open_path(parent.as_deref().filter(|p| !p.is_empty()).unwrap_or("."))
    }
    fn default_browser(&self) -> String {
        let entry = self.ask(&["xdg-settings", "get", "default-web-browser"]);
        let title = |word: &str| {
            let mut c = word.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect::<String>()).unwrap_or_default()
        };
        entry.trim_end_matches(".desktop").split(['-', ' ']).map(title).collect::<Vec<_>>().join(" ")
    }
    fn running_apps(&self) -> Vec<String> {
        let mut apps: Vec<_> = self.windows().into_iter().map(|w| w.app).filter(|a| !a.is_empty()).collect();
        apps.sort();
        apps.dedup();
        apps
    }
    fn quit_app(&self, name: &str) -> Res<()> {
        let failed = format!("{name} is not running.");
        if name.trim().is_empty() {
            return Err(AlfredError::user("I did not catch which app to close."));
        }
        // pkill reads its pattern as a regex: unescaped, ".*" would end every program.
        let mut pattern = String::new();
        for c in name.chars() {
            if "\\^$.|?*+()[]{}".contains(c) {
                pattern.push('\\');
            }
            pattern.push(c);
        }
        self.act(&["pkill", "-i", "-x", "--", &pattern], &failed).map(drop)
    }
    fn kill_process(&self, pid: i32) -> Res<()> {
        let failed = "I could not stop that process.";
        // 0 and -1 mean "every process" to kill.
        if pid <= 1 || u32::try_from(pid).is_ok_and(|p| p == std::process::id()) {
            return Err(AlfredError::user(failed));
        }
        self.act(&["kill", "-KILL", &pid.to_string()], failed).map(drop)
    }

    fn can_move_windows(&self) -> bool {
        self.have("wmctrl")
    }
    fn windows(&self) -> Vec<WindowInfo> {
        // wmctrl -lxG: id desktop x y w h class host title
        let row = |line: &str| {
            let mut rest = line;
            let mut part = [""; 8];
            for slot in &mut part {
                rest = rest.trim_start();
                let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                (*slot, rest) = rest.split_at(end);
            }
            let [id, desktop, x, y, w, h, class, host] = part;
            // -1: docks and the desktop itself; a class with a space in it shifts the columns.
            if host.is_empty() || desktop == "-1" {
                return None;
            }
            let n = |t: &str| t.parse::<i32>().ok();
            Some(WindowInfo {
                id: id.to_owned(),
                app: class.rsplit('.').next().unwrap_or(class).to_owned(),
                title: rest.trim_start().to_owned(),
                x: n(x)?,
                y: n(y)?,
                w: n(w)?,
                h: n(h)?,
            })
        };
        self.ask(&["wmctrl", "-lxG"]).lines().filter_map(row).collect()
    }
    fn move_window(&self, id: &str, x: i32, y: i32, w: i32, h: i32) -> Res<()> {
        // A maximised window ignores -e.
        self.act(&["wmctrl", "-i", "-r", id, "-b", &format!("remove,{MAXIMIZED}")], "")?;
        self.act(&["wmctrl", "-i", "-r", id, "-e", &format!("0,{x},{y},{w},{h}")], "").map(drop)
    }
    fn window_state(&self, id: &str, state: WinState) -> Res<()> {
        let change = match state {
            WinState::Minimize => return self.act(&["xdotool", "windowminimize", id], "").map(drop),
            WinState::Close => return self.act(&["wmctrl", "-i", "-c", id], "").map(drop),
            WinState::Maximize => format!("add,{MAXIMIZED}"),
            WinState::Restore => format!("remove,{MAXIMIZED},fullscreen"),
            WinState::Fullscreen => "add,fullscreen".to_owned(),
        };
        self.act(&["wmctrl", "-i", "-r", id, "-b", &change], "").map(drop)
    }
    fn focus_window(&self, title: &str) -> bool {
        !title.trim().is_empty()
            && self.have("wmctrl")
            && self.core.proc.run(&Cmd::new(["wmctrl", "-a", title])).ok()
    }
    fn screen_size(&self) -> (i32, i32) {
        let out = self.ask(&["xdotool", "getdisplaygeometry"]);
        let mut n = out.split_whitespace().filter_map(|n| n.parse().ok());
        (n.next().unwrap_or(0), n.next().unwrap_or(0))
    }

    fn get_volume(&self) -> Option<u8> {
        percent(&self.ask(&["pactl", "get-sink-volume", SINK]), "")
    }
    fn set_volume(&self, percent: u8) -> Res<()> {
        let level = format!("{}%", percent.min(100));
        self.act(&["pactl", "set-sink-volume", SINK, &level], "").map(drop)
    }
    fn set_output_muted(&self, muted: bool) -> Res<()> {
        self.act(&["pactl", "set-sink-mute", SINK, if muted { "1" } else { "0" }], "").map(drop)
    }
    fn media_volumes(&self) -> Vec<(String, u8)> {
        let mut apps: Vec<(String, u8)> = vec![];
        for (_, app, level) in self.sink_inputs() {
            if !apps.iter().any(|(a, _)| *a == app) {
                apps.push((app, level));
            }
        }
        apps
    }
    fn set_media_volume(&self, app: &str, percent: u8) -> Res<()> {
        let level = format!("{}%", percent.min(100));
        let hit: Vec<_> = self.sink_inputs().into_iter().filter(|s| s.1.eq_ignore_ascii_case(app)).collect();
        if hit.is_empty() {
            return Err(AlfredError::user(format!("{app} is not playing anything.")));
        }
        for (index, ..) in hit {
            self.act(&["pactl", "set-sink-input-volume", &index, &level], "")?;
        }
        Ok(())
    }

    fn clipboard_get(&self) -> Res<String> {
        let ways: [&[&str]; 2] = [&["wl-paste", "--no-newline"], &["xclip", "-selection", "clipboard", "-o"]];
        let mut found = false;
        for argv in ways.into_iter().filter(|a| a.first().is_some_and(|p| self.have(p))) {
            found = true;
            let r = self.core.proc.run(&Cmd::new(argv));
            if r.ok() {
                return Ok(r.text());
            }
            // An empty clipboard (or one holding only a picture) exits 1.
            if r.err.contains("Nothing is copied") || r.err.contains("STRING not available") {
                return Ok(String::new());
            }
        }
        Err(if found { AlfredError::user(NO_CLIPBOARD) } else { not_installed("wl-clipboard or xclip") })
    }
    fn clipboard_set(&self, text: &str) -> Res<()> {
        let mut found = false;
        for (_, script) in COPY.iter().filter(|(p, _)| self.have(p)) {
            found = true;
            if self.core.proc.run(&Cmd::new(["sh", "-c", script]).stdin(text)).ok() {
                return Ok(());
            }
        }
        Err(if found { AlfredError::user(NO_CLIPBOARD) } else { not_installed("wl-clipboard or xclip") })
    }
    fn paste_text(&self, text: &str) -> Res<()> {
        crate::paste(self, &self.core, text)
    }
    fn hotkey(&self, keys: &[&str]) -> Res<()> {
        let syms = keys.iter().map(|k| key(k).map(|k| k.1)).collect::<Res<Vec<_>>>()?;
        if syms.is_empty() {
            return Err(AlfredError::user("No keys specified."));
        }
        self.act(&["xdotool", "key", "--clearmodifiers", &syms.join("+")], "").map(drop)
    }
    fn press(&self, name: &str) -> Res<()> {
        self.hotkey(&[name])
    }
    fn click(&self, x: i32, y: i32, button: Button, count: u8) -> Res<()> {
        let button = match button {
            Button::Left => "1",
            Button::Middle => "2",
            Button::Right => "3",
        };
        self.move_mouse(x, y)?;
        let count = count.clamp(1, 10).to_string();
        self.act(&["xdotool", "click", "--repeat", &count, button], "").map(drop)
    }
    fn move_mouse(&self, x: i32, y: i32) -> Res<()> {
        self.act(&["xdotool", "mousemove", &x.to_string(), &y.to_string()], "").map(drop)
    }
    fn scroll(&self, amount: i32, horizontal: bool) -> Res<()> {
        if amount == 0 {
            return Ok(());
        }
        // X buttons: 4 up, 5 down, 6 left, 7 right.
        let button = match (horizontal, amount > 0) {
            (false, true) => "4",
            (false, false) => "5",
            (true, true) => "6",
            (true, false) => "7",
        };
        let count = amount.unsigned_abs().min(100).to_string();
        self.act(&["xdotool", "click", "--repeat", &count, button], "").map(drop)
    }

    fn power(&self, action: Power) -> Res<()> {
        let argv: &[&str] = match action {
            Power::Lock => &["loginctl", "lock-session"],
            Power::SleepDisplay => &["xset", "dpms", "force", "off"],
            Power::Restart => &["systemctl", "reboot"],
            Power::Shutdown => &["systemctl", "poweroff"],
        };
        self.act(argv, "").map(drop)
    }
    fn toggle(&self, what: Toggle) -> Res<bool> {
        match what {
            Toggle::Wifi => {
                let on = self.act(&["nmcli", "radio", "wifi"], "")?.trim() != "enabled";
                let new = if on { "on" } else { "off" };
                self.act(&["nmcli", "radio", "wifi", new], "I could not switch Wi-Fi.")?;
                Ok(on)
            }
            Toggle::DarkMode => {
                let [schema, name] = SCHEME;
                let on = !self.act(&["gsettings", "get", schema, name], "")?.contains("dark");
                let new = if on { "prefer-dark" } else { "default" };
                self.act(&["gsettings", "set", schema, name, new], "")?;
                Ok(on)
            }
        }
    }
    fn brightness(&self, delta: i32) -> Res<()> {
        let step = format!("{}%{}", delta.unsigned_abs().min(100), if delta >= 0 { '+' } else { '-' });
        self.act(&["brightnessctl", "set", &step], "I could not change the brightness.").map(drop)
    }
    fn set_wallpaper(&self, path: &str) -> Res<()> {
        let missing = || AlfredError::user("I could not find that picture.");
        let path = match path.strip_prefix("~/") {
            Some(rest) => self.core.paths.user_home().join(rest),
            None => path.into(),
        };
        // gsettings accepts a missing file.
        let full = path.canonicalize().ok().filter(|p| p.is_file()).ok_or_else(missing)?;
        let mut uri = String::from("file://");
        for &b in full.to_string_lossy().as_bytes() {
            match b {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                    uri.push(b as char)
                }
                _ => uri.push_str(&format!("%{b:02X}")),
            }
        }
        for name in ["picture-uri", "picture-uri-dark"] {
            self.act(&["gsettings", "set", "org.gnome.desktop.background", name, &uri], "")?;
        }
        Ok(())
    }
    fn notify(&self, title: &str, text: &str) -> Res<()> {
        self.act(&["notify-send", "--app-name=Alfred", "--", title, text], "").map(drop)
    }
    fn trash(&self, path: &str) -> Res<()> {
        self.act(&["gio", "trash", "--", path], "I could not move that to the Trash.").map(drop)
    }

    fn set_autostart(&self, enabled: bool) -> Res<()> {
        let failed = || AlfredError::user("I could not change the startup setting.");
        let entry = self.autostart_file();
        let remove = |p: &std::path::Path| match std::fs::remove_file(p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(failed()),
            _ => Ok(()),
        };
        if enabled {
            let exe = std::env::current_exe().map_err(|_| failed())?;
            // A login session has no shell profile: carry the data folder along.
            let root = format!("ALFRED_ROOT={}", self.core.paths.data_root().display());
            let text = format!(
                "[Desktop Entry]\nType=Application\nName=Alfred\nExec=env {} {}\nTerminal=false\n\
                 X-GNOME-Autostart-enabled=true\n",
                quoted(&root),
                quoted(&exe.to_string_lossy()),
            );
            atomic_write(&entry, text.as_bytes()).map_err(|_| failed())?;
        } else {
            remove(&entry)?;
        }
        remove(&entry.with_file_name("jarvis.desktop")) // the legacy entry
    }
    fn autostart_enabled(&self) -> bool {
        self.autostart_file().exists()
    }
    fn permissions(&self) -> Permissions {
        // No per-app permission prompts on a Linux desktop session.
        Permissions { accessibility: true, automation: true, microphone: true, camera: true, screen: true }
    }
}
