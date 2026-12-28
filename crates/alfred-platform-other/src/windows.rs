//! PowerShell and argv.
use std::sync::Arc;

use alfred_core::platform::{Button, Platform, Power, Toggle, WinState, WindowInfo};
use alfred_core::proc::{Cmd, ProcResult};
use alfred_core::{AlfredError, Core, Res};

use crate::keys::key;
use crate::scripts as s;
use crate::{app_name, not_installed, web_address};

const BROWSERS: &[(&str, &str)] = &[
    ("chrome", "chrome"),
    ("google chrome", "chrome"),
    ("edge", "msedge"),
    ("microsoft edge", "msedge"),
    ("firefox", "firefox"),
    ("brave", "brave"),
    ("brave browser", "brave"),
    ("opera", "opera"),
    ("vivaldi", "vivaldi"),
];
const APPS: &[(&str, &str)] = &[
    ("calculator", "calc"),
    ("settings", "ms-settings:"),
    ("terminal", "wt"),
    ("file explorer", "explorer"),
    ("task manager", "taskmgr"),
    ("paint", "mspaint"),
    ("vscode", "code"),
    ("vs code", "code"),
    ("visual studio code", "code"),
    ("word", "winword"),
    ("powerpoint", "powerpnt"),
];
/// The registry ProgId prefix of the default browser.
const PROG_IDS: &[(&str, &str)] = &[
    ("ChromeHTML", "Google Chrome"),
    ("MSEdge", "Microsoft Edge"),
    ("Firefox", "Firefox"),
    ("Brave", "Brave"),
];
const NO_WINDOW: &str = "I could not find that window.";

fn lookup(table: &[(&str, &'static str)], name: &str) -> Option<&'static str> {
    table.iter().find(|(k, _)| k.eq_ignore_ascii_case(name.trim())).map(|(_, v)| *v)
}

#[derive(Clone)]
pub struct Windows {
    pub core: Arc<Core>,
}

impl Windows {
    fn script(&self, parts: &[&str], env: &[(&str, &str)], stdin: &str) -> ProcResult {
        let script = format!("{}{}", s::HEAD, parts.concat());
        let argv = ["powershell", "-NoProfile", "-NonInteractive", "-Command", script.as_str()];
        // Add-Type compiles on every call, which takes a second or two on a slow machine.
        let cmd = env.iter().fold(Cmd::new(argv).timeout(20.0).stdin(stdin), |c, (k, v)| c.env(k, v));
        self.core.proc.run(&cmd)
    }
    /// An action: its trimmed output, or a sentence.
    fn act(&self, parts: &[&str], env: &[(&str, &str)], failed: &str) -> Res<String> {
        let r = self.script(parts, env, "");
        match r.code {
            0 => Ok(r.text().trim().to_owned()),
            127 => Err(not_installed("powershell")),
            _ => Err(AlfredError::user(failed)),
        }
    }
    /// A query: "" when it fails.
    fn ask(&self, parts: &[&str]) -> String {
        let r = self.script(parts, &[], "");
        if r.ok() {
            r.text().trim_start_matches('\u{feff}').trim_end_matches(['\r', '\n']).to_owned()
        } else {
            String::new()
        }
    }
    fn program(&self, argv: &[&str], failed: &str) -> Res<()> {
        match self.core.proc.run(&Cmd::new(argv)).code {
            0 => Ok(()),
            127 => Err(not_installed(argv.first().copied().unwrap_or("a program"))),
            _ => Err(AlfredError::user(failed)),
        }
    }
    fn explorer(&self, args: &[&str]) -> Res<()> {
        match self.core.proc.spawn(&Cmd::new([&["explorer"], args].concat())) {
            0 => Err(AlfredError::user("I could not open that.")),
            _ => Ok(()),
        }
    }
    fn on_window(&self, id: &str, script: &str, env: &[(&str, &str)], failed: &str) -> Res<()> {
        let id = id.trim().parse::<i64>().map_err(|_| AlfredError::user(NO_WINDOW))?.to_string();
        let env = [&[("ALFRED_ID", id.as_str())], env].concat();
        match self.script(&[s::USER32, s::WINDOW, script], &env, "").code {
            0 => Ok(()),
            3 => Err(AlfredError::user(NO_WINDOW)),
            127 => Err(not_installed("powershell")),
            _ => Err(AlfredError::user(failed)),
        }
    }
    fn keys(&self, names: &[&str]) -> Res<()> {
        let codes = names.iter().map(|n| key(n).map(|k| k.0.to_string())).collect::<Res<Vec<_>>>()?;
        if codes.is_empty() {
            return Err(AlfredError::user("No keys specified."));
        }
        let env = [("ALFRED_KEYS", &*codes.join(","))];
        self.act(&[s::USER32, s::KEYS], &env, "I could not control the keyboard or mouse.").map(drop)
    }
    fn mouse(&self, parts: &[&str], env: &[(&str, &str)]) -> Res<()> {
        self.act(parts, env, "I could not control the keyboard or mouse.").map(drop)
    }
}

impl Platform for Windows {
    fn name(&self) -> &'static str {
        "windows"
    }

    fn frontmost(&self) -> (String, String) {
        let out = self.ask(&[s::USER32, s::FRONTMOST]);
        out.split_once('\t').map(|(a, t)| (a.to_owned(), t.to_owned())).unwrap_or_default()
    }
    fn open_app(&self, name: &str) -> Res<String> {
        let want = match lookup(BROWSERS, name).or_else(|| lookup(APPS, name)) {
            Some(known) => known,
            None => app_name(name)?,
        };
        let name = name.trim();
        // `code` is a batch file, which would flash a console: its Start menu entry comes first.
        let entry = if want.eq_ignore_ascii_case("code") { "Visual Studio Code" } else { name };
        let env = [("ALFRED_APP", want), ("ALFRED_NAME", entry)];
        self.act(&[s::OPEN_APP], &env, &format!("I could not open {name}."))?;
        Ok(name.to_owned())
    }
    fn open_url(&self, url: &str, browser: &str) -> Res<()> {
        let (url, browser) = (web_address(url)?, browser.trim());
        let exe = lookup(BROWSERS, browser).unwrap_or("");
        if exe.is_empty() && !browser.is_empty() {
            return Err(AlfredError::user(format!("I cannot open {browser} here.")));
        }
        let failed = format!("I could not open {}.", if exe.is_empty() { "the browser" } else { browser });
        self.act(&[s::OPEN_URL], &[("ALFRED_URL", url), ("ALFRED_EXE", exe)], &failed).map(drop)
    }
    fn open_path(&self, path: &str) -> Res<()> {
        self.explorer(&[path])
    }
    fn reveal(&self, path: &str) -> Res<()> {
        // Two arguments: Explorer does not see the switch when it is inside the quotes of the path.
        self.explorer(&["/select,", path])
    }
    fn default_browser(&self) -> String {
        let id = self.ask(&[s::DEFAULT_BROWSER]);
        PROG_IDS.iter().find(|(p, _)| id.starts_with(p)).map(|(_, n)| (*n).to_owned()).unwrap_or_default()
    }
    fn running_apps(&self) -> Vec<String> {
        let mut apps: Vec<_> = self.windows().into_iter().map(|w| w.app).filter(|a| !a.is_empty()).collect();
        apps.sort();
        apps.dedup();
        apps
    }
    fn quit_app(&self, name: &str) -> Res<()> {
        let name = name.trim();
        let failed = format!("I could not close {name}.");
        if name.contains('*') || name.is_empty() {
            return Err(AlfredError::user(failed));
        }
        let stem = if name.to_lowercase().ends_with(".exe") { &name[..name.len() - 4] } else { name };
        // Not taskkill /IM: it reports a failure for the helper processes of Spotify, which have no window.
        match self.script(&[s::QUIT], &[("ALFRED_APP", stem)], "").code {
            0 => Ok(()),
            3 => Err(AlfredError::user(format!("I could not find an open {name} window."))),
            127 => Err(not_installed("powershell")),
            _ => Err(AlfredError::user(failed)),
        }
    }
    fn kill_process(&self, pid: i32) -> Res<()> {
        let failed = "I could not stop that process.";
        // 0 and 4 are the idle and system processes.
        if pid <= 4 || u32::try_from(pid).is_ok_and(|p| p == std::process::id()) {
            return Err(AlfredError::user(failed));
        }
        self.program(&["taskkill", "/PID", &pid.to_string(), "/F"], failed)
    }

    fn can_move_windows(&self) -> bool {
        true
    }
    fn windows(&self) -> Vec<WindowInfo> {
        let row = |line: &str| {
            let mut f = line.splitn(7, '\t');
            let id = f.next()?.to_owned();
            let mut n = || f.next()?.parse::<i32>().ok();
            let (x, y, w, h) = (n()?, n()?, n()?, n()?);
            Some(WindowInfo { id, x, y, w, h, app: f.next()?.to_owned(), title: f.next()?.to_owned() })
        };
        self.ask(&[s::USER32, s::WINDOWS]).lines().filter_map(row).collect()
    }
    fn move_window(&self, id: &str, x: i32, y: i32, w: i32, h: i32) -> Res<()> {
        let [x, y, w, h] = [x, y, w, h].map(|n| n.to_string());
        let env = [("ALFRED_X", &*x), ("ALFRED_Y", &*y), ("ALFRED_W", &*w), ("ALFRED_H", &*h)];
        self.on_window(id, s::MOVE, &env, "I could not move that window.")
    }
    fn window_state(&self, id: &str, state: WinState) -> Res<()> {
        let (script, cmd) = match state {
            WinState::Minimize => (s::SHOW, "6"),
            WinState::Maximize | WinState::Fullscreen => (s::SHOW, "3"),
            WinState::Restore => (s::SHOW, "9"),
            WinState::Close => (s::CLOSE, ""),
        };
        self.on_window(id, script, &[("ALFRED_CMD", cmd)], "I could not change that window.")
    }
    fn focus_window(&self, title: &str) -> bool {
        !title.trim().is_empty() && self.script(&[s::USER32, s::FOCUS], &[("ALFRED_TITLE", title)], "").ok()
    }
    fn screen_size(&self) -> (i32, i32) {
        let out = self.ask(&[s::USER32, s::SCREEN]);
        let mut n = out.split_whitespace().filter_map(|n| n.parse().ok());
        (n.next().unwrap_or(0), n.next().unwrap_or(0))
    }

    fn get_volume(&self) -> Option<u8> {
        self.ask(&[s::AUDIO, s::VOLUME_GET]).trim().parse::<u8>().ok().map(|v| v.min(100))
    }
    fn set_volume(&self, percent: u8) -> Res<()> {
        let env = [("ALFRED_PERCENT", &*percent.min(100).to_string())];
        self.act(&[s::AUDIO, s::VOLUME_SET], &env, "I could not reach the sound device.").map(drop)
    }
    fn set_output_muted(&self, muted: bool) -> Res<()> {
        let env = [("ALFRED_MUTED", if muted { "1" } else { "0" })];
        self.act(&[s::AUDIO, s::VOLUME_MUTE], &env, "I could not reach the sound device.").map(drop)
    }
    // mic_muted stays None: the contract forbids a process for it.
    fn media_volumes(&self) -> Vec<(String, u8)> {
        let out = self.ask(&[s::AUDIO, s::MEDIA_LIST]);
        let row = |line: &str| {
            let (app, v) = line.split_once('\t')?;
            Some((app.to_owned(), v.trim().parse::<u8>().ok()?.min(100)))
        };
        // Alfred's own voice is a session too.
        let me = std::env::current_exe().ok();
        let me = me.as_deref().and_then(|p| p.file_stem()).unwrap_or_default().to_string_lossy();
        // One program can hold several sessions; the name is shown, so it gets a capital.
        let mut apps: Vec<(String, u8)> = vec![];
        for (app, level) in out.lines().filter_map(row).filter(|(app, _)| !app.eq_ignore_ascii_case(&me)) {
            let mut c = app.chars();
            let app: String = c.next().into_iter().flat_map(char::to_uppercase).chain(c).collect();
            if !apps.iter().any(|(a, _)| *a == app) {
                apps.push((app, level));
            }
        }
        apps
    }
    fn set_media_volume(&self, app: &str, percent: u8) -> Res<()> {
        self.set_media_volumes(&[(app.to_owned(), percent)])
    }
    /// All in one process: each start of PowerShell costs a second or two.
    fn set_media_volumes(&self, volumes: &[(String, u8)]) -> Res<()> {
        let lines: Vec<_> = volumes.iter().map(|(app, v)| format!("{}\t{app}", v.min(&100))).collect();
        match self.script(&[s::AUDIO, s::MEDIA_SET], &[("ALFRED_VOLUMES", &*lines.join("\n"))], "").code {
            0 => Ok(()),
            3 => {
                let apps: Vec<_> = volumes.iter().map(|(app, _)| app.as_str()).collect();
                Err(AlfredError::user(format!("{} is not playing anything.", apps.join(", "))))
            }
            127 => Err(not_installed("powershell")),
            _ => Err(AlfredError::user("I could not reach the sound device.")),
        }
    }

    fn clipboard_get(&self) -> Res<String> {
        let r = self.script(&[s::CLIP_GET], &[], "");
        if !r.ok() {
            return Err(AlfredError::user("I could not reach the clipboard."));
        }
        let text = r.text();
        // PowerShell adds one line ending of its own.
        Ok(text.strip_suffix("\r\n").or_else(|| text.strip_suffix('\n')).unwrap_or(&text).to_owned())
    }
    fn clipboard_set(&self, text: &str) -> Res<()> {
        let r = self.script(&[s::CLIP_SET], &[], text);
        if r.ok() { Ok(()) } else { Err(AlfredError::user("I could not reach the clipboard.")) }
    }
    fn paste_text(&self, text: &str) -> Res<()> {
        let me = self.clone();
        let restore =
            self.clipboard_get().ok().map(|old| Box::new(move || me.clipboard_set(&old)) as crate::Restore);
        crate::paste(self, &self.core, text, restore)
    }
    fn hotkey(&self, keys: &[&str]) -> Res<()> {
        self.keys(keys)
    }
    fn press(&self, name: &str) -> Res<()> {
        self.keys(&[name])
    }
    fn click(&self, x: i32, y: i32, button: Button, count: u8) -> Res<()> {
        // MOUSEEVENTF_*DOWN; the matching UP is the next bit.
        let down = match button {
            Button::Left => "2",
            Button::Right => "8",
            Button::Middle => "32",
        };
        let [x, y, count] = [x, y, i32::from(count.clamp(1, 10))].map(|n| n.to_string());
        let env = [("ALFRED_X", &*x), ("ALFRED_Y", &*y), ("ALFRED_DOWN", down), ("ALFRED_COUNT", &*count)];
        self.mouse(&[s::USER32, s::MOVE_MOUSE, s::CLICK], &env)
    }
    fn move_mouse(&self, x: i32, y: i32) -> Res<()> {
        let [x, y] = [x, y].map(|n| n.to_string());
        self.mouse(&[s::USER32, s::MOVE_MOUSE], &[("ALFRED_X", &*x), ("ALFRED_Y", &*y)])
    }
    fn scroll(&self, amount: i32, horizontal: bool) -> Res<()> {
        // One step is one wheel notch (120). Windows counts a horizontal wheel rightwards.
        let notches = amount.clamp(-100, 100) * 120;
        let (wheel, data) = if horizontal { ("4096", -notches) } else { ("2048", notches) };
        let data = data.to_string();
        self.mouse(&[s::USER32, s::SCROLL], &[("ALFRED_WHEEL", wheel), ("ALFRED_DATA", &*data)])
    }

    fn power(&self, action: Power) -> Res<()> {
        let refused = "Windows refused that.";
        match action {
            Power::Lock => self.act(&[s::USER32, s::LOCK], &[], refused).map(drop),
            Power::SleepDisplay => self.act(&[s::USER32, s::SLEEP_DISPLAY], &[], refused).map(drop),
            Power::Restart => self.program(&["shutdown", "/r", "/t", "10"], refused),
            Power::Shutdown => self.program(&["shutdown", "/s", "/t", "10"], refused),
        }
    }
    fn toggle(&self, what: Toggle) -> Res<bool> {
        let (out, failed) = match what {
            Toggle::Wifi => {
                let failed = "I could not switch Wi-Fi. It may need administrator rights.";
                (self.act(&[s::WIFI], &[], failed)?, failed)
            }
            Toggle::DarkMode => {
                let failed = "I could not change the theme.";
                (self.act(&[s::USER32, s::DARK_MODE], &[], failed)?, failed)
            }
        };
        match out.as_str() {
            "on" => Ok(true),
            "off" => Ok(false),
            _ => Err(AlfredError::user(failed)),
        }
    }
    fn brightness(&self, delta: i32) -> Res<()> {
        let env = [("ALFRED_DELTA", &*delta.clamp(-100, 100).to_string())];
        self.act(&[s::BRIGHTNESS], &env, "I could not change the brightness on this display.").map(drop)
    }
    fn set_wallpaper(&self, path: &str) -> Res<()> {
        let failed = "I could not set that picture as the wallpaper.";
        let path = match path.strip_prefix('~') {
            Some(rest) => self.core.paths.user_home().join(rest.trim_start_matches(['/', '\\'])),
            None => path.into(),
        };
        let full = std::path::absolute(&path).ok().filter(|p| p.is_file());
        let full = full.ok_or_else(|| AlfredError::user(failed))?;
        let env = [("ALFRED_PATH", &*full.to_string_lossy())];
        self.act(&[s::USER32, s::WALLPAPER], &env, failed).map(drop)
    }
    fn notify(&self, title: &str, text: &str) -> Res<()> {
        // Spawned: the balloon lives only as long as its process.
        let script = format!("{}{}", s::HEAD, s::NOTIFY);
        let argv = ["powershell", "-NoProfile", "-NonInteractive", "-Command", script.as_str()];
        match self.core.proc.spawn(&Cmd::new(argv).env("ALFRED_TITLE", title).env("ALFRED_TEXT", text)) {
            0 => Err(AlfredError::user("I could not show a notification.")),
            _ => Ok(()),
        }
    }
    fn trash(&self, path: &str) -> Res<()> {
        let failed = "I could not move that to the Recycle Bin.";
        self.act(&[s::RECYCLE], &[("ALFRED_PATH", path)], failed).map(drop)
    }

    fn set_autostart(&self, enabled: bool) -> Res<()> {
        let failed = "I could not change the startup setting.";
        let command = if enabled {
            let exe = std::env::current_exe().map_err(|_| AlfredError::user(failed))?;
            format!("\"{}\"", exe.display())
        } else {
            String::new()
        };
        let script = s::run_key(s::AUTOSTART_SET);
        self.act(&[&script], &[("ALFRED_CMD", &command)], failed).map(drop)
    }
    fn autostart_enabled(&self) -> bool {
        !self.ask(&[&s::run_key(s::AUTOSTART_GET)]).trim().is_empty()
    }
}
