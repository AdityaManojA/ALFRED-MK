//! Power, toggles, brightness, wallpaper, notify, trash, login item.
use std::path::{Path, PathBuf};

use alfred_core::platform::{Power, Toggle};
use alfred_core::proc::Cmd;
use alfred_core::store::atomic_write;
use alfred_core::{Res, bail, user};

use crate::MacPlatform;

const LABEL: &str = "com.alfred.assistant";
const LEGACY_LABEL: &str = "com.jarvis.assistant";

const NOTIFY: &str =
    "on run argv\ndisplay notification (item 2 of argv) with title (item 1 of argv)\nend run";
const DARK: &str = "tell application \"System Events\" to tell appearance preferences\n\
                    set dark mode to not dark mode\nreturn dark mode\nend tell";
const KEY: &str = "on run argv\ntell application \"System Events\"\n\
                   repeat (item 2 of argv as integer) times\nkey code (item 1 of argv as integer)\n\
                   end repeat\nend tell\nend run";
const LOCK_KEYS: &str =
    r#"tell application "System Events" to keystroke "q" using {control down, command down}"#;

fn xml(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The Wi-Fi device in `networksetup -listallhardwareports`.
fn wifi_device(ports: &str) -> Option<&str> {
    let mut lines = ports.lines().map(str::trim);
    lines.find(|l| matches!(*l, "Hardware Port: Wi-Fi" | "Hardware Port: AirPort"))?;
    lines.next()?.strip_prefix("Device: ")
}

fn remove(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

impl MacPlatform {
    pub(crate) fn power(&self, action: Power) -> Res<()> {
        let (script, fail) = match action {
            // the real lock; sleeping the display locks only with some settings
            Power::Lock if self.os.lock_screen() => return Ok(()),
            Power::Lock => (LOCK_KEYS, "I could not lock the screen."),
            Power::SleepDisplay => {
                self.run(&["pmset", "displaysleepnow"], "I could not sleep the display.")?;
                return Ok(());
            }
            Power::Restart => {
                (r#"tell application "System Events" to restart"#, "I could not restart the computer.")
            }
            Power::Shutdown => {
                (r#"tell application "System Events" to shut down"#, "I could not shutdown the computer.")
            }
        };
        self.osa(script, &[], fail)?;
        Ok(())
    }

    pub(crate) fn toggle(&self, what: Toggle) -> Res<bool> {
        if what == Toggle::DarkMode {
            return Ok(self.osa(DARK, &[], "I could not switch dark mode.")? == "true");
        }
        let fail = "I could not switch Wi-Fi.";
        let ports = self.proc().run(&Cmd::new(["networksetup", "-listallhardwareports"])).text();
        let device = wifi_device(&ports).unwrap_or("en0");
        let now = self.run(&["networksetup", "-getairportpower", device], fail)?;
        let on = !now.trim().to_lowercase().ends_with("on");
        let new = if on { "on" } else { "off" };
        self.run(&["networksetup", "-setairportpower", device, new], fail)?;
        Ok(on)
    }

    pub(crate) fn brightness(&self, delta: i32) -> Res<()> {
        if delta == 0 {
            return Ok(());
        }
        // Key codes 144 and 145 are the brightness keys; one press is a sixteenth of the range.
        let key = if delta > 0 { "144" } else { "145" };
        let presses = (f64::from(delta).abs() / 6.25).round().clamp(1.0, 16.0);
        self.osa(KEY, &[key, &presses.to_string()], "I could not change the brightness.")?;
        Ok(())
    }

    pub(crate) fn set_wallpaper(&self, path: &str) -> Res<()> {
        if !Path::new(path).is_file() {
            bail!("I could not find that picture.");
        }
        if !self.os.set_wallpaper(path) {
            bail!("I could not set the wallpaper.");
        }
        Ok(())
    }

    pub(crate) fn notify(&self, title: &str, text: &str) -> Res<()> {
        self.osa(NOTIFY, &[title, text], "I could not show a notification.")?;
        Ok(())
    }

    pub(crate) fn trash(&self, path: &str) -> Res<()> {
        if !self.os.trash(path) {
            bail!("I could not move that to the Trash.");
        }
        Ok(())
    }

    pub(crate) fn agent(&self) -> PathBuf {
        self.core.paths.user_home().join(format!("Library/LaunchAgents/{LABEL}.plist"))
    }

    fn agent_plist(&self) -> std::io::Result<String> {
        let paths = &self.core.paths;
        let text = |p: &Path| xml(&p.to_string_lossy());
        let program = text(&std::env::current_exe()?);
        let (code, data) = (text(paths.code_root()), text(&paths.data_root()));
        let log = text(&paths.log_dir().join("launchd.log"));
        // launchd gives a bare PATH and no LANG; without them child tools are not found and
        // their output fails to decode.
        let path = xml(&std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into()));
        Ok(format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{LABEL}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{program}</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>WorkingDirectory</key>
	<string>{code}</string>
	<key>EnvironmentVariables</key>
	<dict>
		<key>LANG</key>
		<string>en_US.UTF-8</string>
		<key>PATH</key>
		<string>{path}</string>
		<key>ALFRED_ROOT</key>
		<string>{data}</string>
	</dict>
	<key>StandardOutPath</key>
	<string>{log}</string>
	<key>StandardErrorPath</key>
	<string>{log}</string>
</dict>
</plist>
"#
        ))
    }

    /// `job` is the launchd job this process runs as (XPC_SERVICE_NAME), or "".
    pub(crate) fn set_autostart(&self, enabled: bool, job: &str) -> Res<()> {
        let fail = |e: String| {
            log::warn!("start at login: {e}");
            user!("I could not change the start at login setting.")
        };
        let agent = self.agent();
        remove(&agent.with_file_name(format!("{LEGACY_LABEL}.plist"))).map_err(|e| fail(e.to_string()))?;
        if enabled {
            // Not bootstrapped now: RunAtLoad would start a second Alfred beside this one.
            // launchd loads the file itself at the next login.
            let plist = self.agent_plist().map_err(|e| fail(e.to_string()))?;
            return atomic_write(&agent, plist.as_bytes()).map_err(|e| fail(e.say));
        }
        remove(&agent).map_err(|e| fail(e.to_string()))?;
        // Unload a loaded job, unless this process is that job: bootout would kill us.
        if job != LABEL {
            // SAFETY: getuid takes nothing and cannot fail.
            let uid = unsafe { libc::getuid() };
            // "not loaded" is not an error
            self.proc().run(&Cmd::new(["launchctl", "bootout", &format!("gui/{uid}/{LABEL}")]));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use alfred_core::ErrorKind;
    use alfred_core::platform::Permissions;

    use super::*;
    use crate::testing::{EVIL, Rig};

    #[test]
    fn lock_is_the_real_lock_with_the_shortcut_as_fallback() {
        let r = Rig::new();
        r.p().power(Power::Lock).unwrap();
        assert!(r.os.done() == ["lock"] && r.bed.proc.argvs().is_empty());
        *r.os.works.lock() = false;
        r.bed.proc.on(&["osascript", "-"], "");
        r.p().power(Power::Lock).unwrap();
        assert!(r.scripts()[0].contains("control down, command down"));
        r.bed.proc.on_result(&["osascript", "-"], 1, "", "execution error: Not allowed (-1743)");
        let e = r.p().power(Power::Lock).unwrap_err();
        assert!(e.kind == ErrorKind::NeedsUser && e.say.contains("has not allowed me"));
    }

    #[test]
    fn power() {
        let r = Rig::new();
        r.bed.proc.on(&["pmset", "displaysleepnow"], "");
        r.bed.proc.on(&["osascript", "-"], "");
        for action in [Power::SleepDisplay, Power::Restart, Power::Shutdown] {
            r.p().power(action).unwrap();
        }
        let osa = vec!["osascript", "-"];
        assert_eq!(r.bed.proc.argvs(), [vec!["pmset", "displaysleepnow"], osa.clone(), osa]);
        assert_eq!(r.scripts()[1], "tell application \"System Events\" to restart");
        assert_eq!(r.scripts()[2], "tell application \"System Events\" to shut down");
        r.bed.proc.on_result(&["pmset"], 1, "", "");
        let e = r.p().power(Power::SleepDisplay).unwrap_err();
        assert_eq!(e.say, "I could not sleep the display.");
    }

    #[test]
    fn wifi_flips_the_right_device() {
        let ports = "Hardware Port: Ethernet\nDevice: en0\n\nHardware Port: Wi-Fi\nDevice: en1\n\
                     Ethernet Address: aa:bb\n";
        for (state, on, new) in [("On", false, "off"), ("Off", true, "on")] {
            let r = Rig::new();
            r.bed.proc.on(&["networksetup", "-listallhardwareports"], ports);
            let now = format!("Wi-Fi Power (en1): {state}\n");
            r.bed.proc.on(&["networksetup", "-getairportpower"], &now);
            r.bed.proc.on(&["networksetup", "-setairportpower"], "");
            assert_eq!(r.p().toggle(Toggle::Wifi), Ok(on));
            let argvs = r.bed.proc.argvs();
            assert_eq!(argvs[1], ["networksetup", "-getairportpower", "en1"]);
            assert_eq!(argvs[2], ["networksetup", "-setairportpower", "en1", new]);
        }
        let r = Rig::new();
        r.bed.proc.on(&["networksetup", "-listallhardwareports"], "");
        r.bed.proc.on_result(&["networksetup", "-getairportpower", "en0"], 1, "", "");
        assert_eq!(r.p().toggle(Toggle::Wifi).unwrap_err().say, "I could not switch Wi-Fi.");
    }

    #[test]
    fn dark_mode_and_brightness() {
        let r = Rig::new();
        r.bed.proc.on(&["osascript", "-"], "true\n");
        assert_eq!(r.p().toggle(Toggle::DarkMode), Ok(true));
        r.bed.proc.on(&["osascript", "-"], "false\n");
        assert_eq!(r.p().toggle(Toggle::DarkMode), Ok(false));
        assert!(r.scripts()[0].contains("set dark mode to not dark mode"));
        for delta in [1, -25, 0] {
            r.p().brightness(delta).unwrap();
        }
        let argvs = r.bed.proc.argvs();
        assert_eq!(argvs[2..], [["osascript", "-", "144", "1"], ["osascript", "-", "145", "4"]]);
    }

    #[test]
    fn wallpaper_trash_icon_and_permissions() {
        let r = Rig::new();
        let picture = r.bed.dir.join("wall.png");
        std::fs::write(&picture, b"png").unwrap();
        let picture = picture.to_str().unwrap();
        r.p().set_wallpaper(picture).unwrap();
        r.p().trash("/x/old").unwrap();
        assert!(r.p().set_app_icon("/x/bat.png"));
        assert_eq!(r.os.done(), [&format!("wallpaper {picture}"), "trash /x/old", "icon /x/bat.png"]);
        *r.os.works.lock() = false;
        assert_eq!(r.p().set_wallpaper(picture).unwrap_err().say, "I could not set the wallpaper.");
        assert_eq!(r.p().set_wallpaper("/no").unwrap_err().say, "I could not find that picture.");
        assert_eq!(r.p().trash("/x").unwrap_err().say, "I could not move that to the Trash.");
        let want = Permissions {
            accessibility: true,
            automation: false,
            microphone: true,
            camera: false,
            screen: true,
        };
        assert_eq!(r.p().permissions(), want);
        assert_eq!(r.p().screen_size(), (1440, 900));
    }

    #[test]
    fn user_text_is_never_part_of_a_script() {
        let r = Rig::new();
        r.bed.proc.on(&["osascript", "-"], "");
        let body = format!("{EVIL} body");
        r.p().notify(EVIL, &body).unwrap();
        assert_eq!(r.bed.proc.argvs(), [["osascript", "-", EVIL, &body]]);
        assert!(!r.scripts()[0].contains("do shell script"));
        r.bed.proc.on_result(&["osascript", "-"], 1, "", "boom");
        assert_eq!(r.p().notify("t", "x").unwrap_err().say, "I could not show a notification.");
    }

    #[test]
    fn the_login_item_is_written_and_removed() {
        let r = Rig::new();
        let agent = r.bed.dir.join("home/Library/LaunchAgents/com.alfred.assistant.plist");
        let legacy = agent.with_file_name("com.jarvis.assistant.plist");
        std::fs::create_dir_all(agent.parent().unwrap()).unwrap();
        std::fs::write(&legacy, "old").unwrap();
        assert!(!r.p().autostart_enabled());
        r.p().set_autostart(true).unwrap();
        assert!(r.p().autostart_enabled() && !legacy.exists());
        let plist = std::fs::read_to_string(&agent).unwrap();
        let exe = std::env::current_exe().unwrap();
        for value in [
            LABEL,
            exe.to_str().unwrap(),
            "en_US.UTF-8",
            r.bed.dir.join("data").to_str().unwrap(),
            r.bed.dir.join("home/.alfred/logs/launchd.log").to_str().unwrap(),
        ] {
            assert!(plist.contains(&format!("<string>{}</string>", xml(value))), "{value}");
        }
        assert!(plist.contains("<key>RunAtLoad</key>\n\t<true/>"));
        assert!(r.bed.proc.argvs().is_empty()); // enabling must not start a second copy now

        r.bed.proc.on_result(&["launchctl", "bootout"], 3, "", "not loaded");
        r.mac.set_autostart(false, "").unwrap();
        assert!(!r.p().autostart_enabled());
        r.mac.set_autostart(false, "").unwrap(); // again is fine
        // SAFETY: getuid takes nothing and cannot fail.
        let target = format!("gui/{}/{LABEL}", unsafe { libc::getuid() });
        assert_eq!(r.bed.proc.argvs()[0], ["launchctl", "bootout", &target]);
    }

    #[test]
    fn the_login_job_does_not_stop_itself() {
        let r = Rig::new();
        r.p().set_autostart(true).unwrap();
        r.mac.set_autostart(false, LABEL).unwrap();
        assert!(!r.p().autostart_enabled() && r.bed.proc.argvs().is_empty());
    }

    #[test]
    fn a_login_item_that_cannot_be_written_is_a_sentence() {
        let r = Rig::new();
        std::fs::write(r.bed.dir.join("home/Library"), "a file").unwrap();
        let e = r.p().set_autostart(true).unwrap_err();
        assert_eq!(e.say, "I could not change the start at login setting.");
    }

    #[test]
    fn xml_is_escaped() {
        assert_eq!(xml("a & <b>"), "a &amp; &lt;b&gt;");
    }
}
