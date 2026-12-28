//! Both backends, driven on any OS through FakeProc.
use alfred_core::platform::{Button, Platform, Power, Toggle, WinState, WindowInfo};
use alfred_core::testkit::TestBed;
use alfred_core::{AlfredError, Res};
use alfred_platform_other::{Desk, linux_on, windows};
use std::sync::Arc;

const HOSTILE: &str = "a\"b'; rm -rf ~ $(id) `id` %x";

fn said<T: std::fmt::Debug>(r: Res<T>) -> String {
    r.expect_err("should fail").say
}
fn win() -> (TestBed, Arc<dyn Platform>) {
    let bed = TestBed::new();
    let p = windows(&bed.core);
    (bed, p)
}
fn tux() -> (TestBed, Arc<dyn Platform>) {
    let bed = TestBed::new();
    let p = linux_on(&bed.core, Desk::default());
    (bed, p)
}
fn env(bed: &TestBed, i: usize) -> Vec<(String, String)> {
    bed.proc.ran.lock()[i].env.clone()
}
fn pair(k: &str, v: &str) -> (String, String) {
    (k.into(), v.into())
}

#[test]
fn building_starts_nothing() {
    let (bed, w) = win();
    let x = linux_on(&bed.core, Desk::default());
    assert_eq!((w.name(), x.name(), w.can_move_windows()), ("windows", "linux", true));
    assert!(x.on_frontmost_changed(Arc::new(|_, _| {})).undo.is_none());
    assert!(w.mic_muted().is_none() && x.mic_muted().is_none());
    assert_eq!(bed.core.proc.launches(), 0);
}

#[test]
fn hostile_values_never_reach_a_windows_script() {
    let (bed, w) = win();
    bed.proc.on(&["powershell"], "");
    w.set_media_volume(HOSTILE, 250).unwrap();
    w.focus_window(HOSTILE);
    let focus = bed.proc.ran.lock()[1].argv[4].clone();
    let at = |part| focus.rfind(part).unwrap();
    assert!(at("GetForegroundWindow() -eq $h){exit 0}") < at("[U]::keybd_event(18,0,0"), "no Alt in front");
    w.trash(HOSTILE).unwrap();
    w.notify(HOSTILE, HOSTILE).unwrap();
    w.clipboard_set(HOSTILE).unwrap();
    w.open_app("x'; calc").unwrap();
    let all: Vec<_> = bed.proc.ran.lock().iter().chain(bed.proc.spawned.lock().iter()).cloned().collect();
    for cmd in &all {
        assert_eq!(cmd.argv[..4], ["powershell", "-NoProfile", "-NonInteractive", "-Command"]);
        assert!(!cmd.argv[4].contains("rm -rf") && !cmd.argv[4].contains("x'; calc"));
    }
    assert_eq!(env(&bed, 0), [pair("ALFRED_VOLUMES", &format!("100\t{HOSTILE}"))]);
    assert_eq!(env(&bed, 2), [pair("ALFRED_PATH", HOSTILE)]);
    assert_eq!(bed.proc.ran.lock()[3].stdin, HOSTILE.as_bytes());
}

#[test]
fn windows_processes_power_and_refusals() {
    let (bed, w) = win();
    for program in ["shutdown", "taskkill", "powershell"] {
        bed.proc.on(&[program], "");
    }
    w.power(Power::Restart).unwrap();
    w.power(Power::Shutdown).unwrap();
    w.quit_app("Notepad.exe").unwrap();
    assert_eq!(env(&bed, 2), [pair("ALFRED_APP", "Notepad")]);
    bed.proc.ran.lock().pop();
    w.kill_process(42).unwrap();
    assert_eq!(
        bed.proc.argvs(),
        [
            vec!["shutdown", "/r", "/t", "10"],
            vec!["shutdown", "/s", "/t", "10"],
            vec!["taskkill", "/PID", "42", "/F"],
        ]
    );
    for pid in [-1, 0, 1, 4, std::process::id() as i32] {
        assert_eq!(said(w.kill_process(pid)), "I could not stop that process.");
    }
    for name in ["*", "note*", " "] {
        assert!(said(w.quit_app(name)).starts_with("I could not close"));
    }
    for name in ["", "-x", "C:\\a.exe", "\\\\host\\share\\a", "c:a", "../a"] {
        assert_eq!(said(w.open_app(name)), "I did not catch which app to open.");
    }
    assert_eq!(bed.proc.argvs().len(), 3);
    bed.proc.on_result(&["powershell"], 3, "", "");
    assert_eq!(said(w.quit_app("Notepad")), "I could not find an open Notepad window.");
    bed.proc.on_result(&["powershell"], 1, "", "");
    assert_eq!(said(w.quit_app("Notepad")), "I could not close Notepad.");
}

#[test]
fn only_real_web_addresses_are_opened() {
    let (bed, w) = win();
    let x = linux_on(&bed.core, Desk::default());
    for url in ["", "C:\\a.exe", "/etc/passwd", "file:///x", "FILE:x", "example.com", "http://a b", "-a:b"] {
        assert_eq!(said(w.open_url(url, "")), "That is not a web address.", "{url}");
        assert_eq!(said(x.open_url(url, "")), "That is not a web address.", "{url}");
    }
    bed.proc.on(&["powershell"], "");
    w.open_url(" steam://openurl/https://x.test/?a=1&b=$(id) ", "Chrome").unwrap();
    assert_eq!(env(&bed, 0)[1], pair("ALFRED_EXE", "chrome"));
    w.open_url("https://x.test", "Brave Browser").unwrap();
    assert_eq!(env(&bed, 1)[1], pair("ALFRED_EXE", "brave"));
    w.open_url("https://x.test", "").unwrap();
    assert_eq!(env(&bed, 2)[1], pair("ALFRED_EXE", ""));
    assert_eq!(said(w.open_url("https://x.test", "Safari")), "I cannot open Safari here.");
}

#[test]
fn windows_apps_are_named_as_the_user_said_and_files_shown_with_spaces() {
    let (bed, w) = win();
    bed.proc.on(&["powershell"], "");
    assert_eq!(w.open_app(" Settings "), Ok("Settings".into()));
    assert_eq!(w.open_app("VS Code"), Ok("VS Code".into()));
    assert_eq!(env(&bed, 0), [pair("ALFRED_APP", "ms-settings:"), pair("ALFRED_NAME", "Settings")]);
    assert_eq!(env(&bed, 1), [pair("ALFRED_APP", "code"), pair("ALFRED_NAME", "Visual Studio Code")]);
    w.reveal("C:\\Ann Lee\\a.pdf").unwrap();
    assert_eq!(bed.proc.spawned.lock()[0].argv, ["explorer", "/select,", "C:\\Ann Lee\\a.pdf"]);
}

#[test]
fn windows_queries_parse_and_fail_neutrally() {
    let (bed, w) = win();
    bed.proc.on(&["powershell"], "11\t10\t20\t800\t600\tnotepad\tNotes - a; b\r\njunk\r\n");
    let notes = WindowInfo {
        id: "11".into(),
        app: "notepad".into(),
        title: "Notes - a; b".into(),
        x: 10,
        y: 20,
        w: 800,
        h: 600,
    };
    assert_eq!(w.windows(), [notes]);
    assert_eq!(w.running_apps(), ["notepad"]);
    bed.proc.on(&["powershell"], "1920 1080\r\n");
    assert_eq!(w.screen_size(), (1920, 1080));
    bed.proc.on(&["powershell"], "MSEdgeHTM\r\n");
    assert_eq!(w.default_browser(), "Microsoft Edge");
    bed.proc.on(&["powershell"], "40\r\n");
    assert_eq!(w.get_volume(), Some(40));
    bed.proc.on(&["powershell"], "Spotify\t80\r\n");
    assert_eq!(w.media_volumes(), [("Spotify".to_owned(), 80)]);
    bed.proc.on_result(&["powershell"], 127, "", "not found");
    assert!(w.windows().is_empty() && w.media_volumes().is_empty() && w.get_volume().is_none());
    assert_eq!((w.screen_size(), w.frontmost()), ((0, 0), Default::default()));
    assert!(!w.focus_window("x") && !w.autostart_enabled() && w.default_browser().is_empty());
    assert_eq!(said(w.set_volume(5)), "That needs powershell, which is not installed.");
}

#[test]
fn windows_window_actions_and_exit_codes() {
    let (bed, w) = win();
    assert_eq!(said(w.window_state("1; calc", WinState::Close)), "I could not find that window.");
    bed.proc.on(&["powershell"], "");
    w.move_window("11", -5, 0, 640, 480).unwrap();
    assert_eq!(env(&bed, 0)[..2], [pair("ALFRED_ID", "11"), pair("ALFRED_X", "-5")]);
    w.window_state("11", WinState::Fullscreen).unwrap();
    assert_eq!(env(&bed, 1)[1], pair("ALFRED_CMD", "3"));
    bed.proc.on_result(&["powershell"], 3, "", "");
    assert_eq!(said(w.window_state("11", WinState::Minimize)), "I could not find that window.");
    assert_eq!(said(w.set_media_volume("Vlc", 10)), "Vlc is not playing anything.");
    bed.proc.on_result(&["powershell"], 1, "", "Access is denied");
    assert!(said(w.toggle(Toggle::Wifi)).contains("administrator"));
    assert_eq!(said(w.toggle(Toggle::DarkMode)), "I could not change the theme.");
    assert_eq!(said(w.power(Power::Lock)), "Windows refused that.");
    assert_eq!(said(w.set_wallpaper("no-such.png")), "I could not set that picture as the wallpaper.");
    bed.proc.on(&["powershell"], "off\r\n");
    assert_eq!(w.toggle(Toggle::Wifi), Ok(false));
}

#[test]
fn windows_input_values() {
    let (bed, w) = win();
    bed.proc.on(&["powershell"], "");
    w.hotkey(&["mod", "shift", "3"]).unwrap();
    w.press("F4").unwrap();
    w.click(10, 20, Button::Right, 2).unwrap();
    w.scroll(3, true).unwrap();
    assert_eq!(env(&bed, 0), [pair("ALFRED_KEYS", "17,16,51")]);
    assert_eq!(env(&bed, 1), [pair("ALFRED_KEYS", "115")]);
    assert_eq!(env(&bed, 2)[2..], [pair("ALFRED_DOWN", "8"), pair("ALFRED_COUNT", "2")]);
    assert_eq!(env(&bed, 3), [pair("ALFRED_WHEEL", "4096"), pair("ALFRED_DATA", "-360")]);
    assert_eq!(said(w.press("banana")), "I do not know the key banana.");
    assert_eq!(said(w.hotkey(&[])), "No keys specified.");
}

#[test]
fn paste_restores_the_old_clipboard_later() {
    let (bed, x) = tux();
    bed.proc.on(&["wl-paste"], "before");
    bed.proc.on(&["sh"], "");
    bed.proc.on(&["xdotool"], "");
    x.paste_text(HOSTILE).unwrap();
    let written = || -> Vec<Vec<u8>> {
        bed.proc.ran.lock().iter().filter(|c| c.argv[0] == "sh").map(|c| c.stdin.clone()).collect()
    };
    assert_eq!(written(), [HOSTILE.as_bytes()]);
    assert_eq!(bed.proc.argvs()[2], ["xdotool", "key", "--clearmodifiers", "ctrl+v"]);
    bed.time.advance(1.0);
    assert_eq!(written(), [HOSTILE.as_bytes(), b"before"]);
}

#[test]
fn linux_sound() {
    let (bed, x) = tux();
    let me = std::env::current_exe().unwrap();
    let me = me.file_stem().unwrap(); // his own voice is not another player
    bed.proc.on(&["pactl"], "");
    bed.proc.on(&["pactl", "get-sink-volume"], "Volume: front-left: 42000 /  64% / -11 dB");
    bed.proc.on(
        &["pactl", "list"],
        "Sink Input #7\n\tVolume: front-left: 52428 /  80% / -5 dB\n\tProperties:\n\
         \t\tapplication.name = \"Spotify\"\nSink Input #9\n\tVolume: mono: 6553 /  10%\n\
         \tProperties:\n\t\tapplication.name = \"Firefox\"\n\
         Sink Input #11\n\tVolume: mono: 65536 / 100%\n\
         \tProperties:\n\t\tapplication.name = \"PipeWire ALSA [ME]\"\n"
            .replace("ME", &me.to_string_lossy())
            .as_str(),
    );
    assert_eq!(x.get_volume(), Some(64));
    x.set_volume(150).unwrap();
    x.set_output_muted(true).unwrap();
    assert_eq!(x.media_volumes(), [("Spotify".to_owned(), 80), ("Firefox".to_owned(), 10)]);
    x.set_media_volume("firefox", 35).unwrap();
    let ran = bed.proc.argvs();
    assert!(env(&bed, 0).contains(&pair("LC_ALL", "C.UTF-8")));
    assert_eq!(ran[1], ["pactl", "set-sink-volume", "@DEFAULT_SINK@", "100%"]);
    assert_eq!(ran[2], ["pactl", "set-sink-mute", "@DEFAULT_SINK@", "1"]);
    assert_eq!(ran.last().unwrap(), &["pactl", "set-sink-input-volume", "9", "35%"]);
    assert_eq!(said(x.set_media_volume("Vlc", 5)), "Vlc is not playing anything.");
}

#[test]
fn linux_missing_programs() {
    let (bed, x) = tux();
    let all = ["pactl", "wmctrl", "xdotool", "xdg-settings", "gtk-launch", "Gimp", "gimp", "xdg-open"];
    let clip = ["wl-copy", "wl-paste", "xclip"];
    bed.proc.missing.lock().extend(all.iter().chain(&clip).map(|s| s.to_string()));
    assert!(!x.can_move_windows() && x.get_volume().is_none() && x.windows().is_empty());
    assert!(x.media_volumes().is_empty() && x.default_browser().is_empty() && !x.focus_window("x"));
    assert_eq!((x.frontmost(), x.screen_size()), (Default::default(), (0, 0)));
    assert!(bed.proc.argvs().is_empty()); // a query never launches a missing tool
    for program in ["pactl", "notify-send", "nmcli", "wmctrl", "brightnessctl", "gio", "xdotool"] {
        bed.proc.on_result(&[program], 127, "", "not found");
    }
    let calls: [Res<()>; 7] = [
        x.set_volume(5),
        x.notify("a", "b"),
        x.toggle(Toggle::Wifi).map(drop),
        x.move_window("0x1", 0, 0, 1, 1),
        x.brightness(10),
        x.trash("/t/a"),
        x.press("enter"),
    ];
    for r in calls {
        assert!(said(r).ends_with("which is not installed."));
    }
    assert_eq!(said(x.clipboard_set("a")), "That needs wl-clipboard or xclip, which is not installed.");
    assert_eq!(said(x.open_path("/t/a")), "That needs xdg-open, which is not installed.");
    assert_eq!(said(x.open_app("Gimp")), "I could not find Gimp.");
}

#[test]
fn linux_windows_come_from_wmctrl() {
    let (bed, x) = tux();
    bed.proc.on(&["wmctrl"], "");
    bed.proc.on(&["xdotool"], "");
    bed.proc.on(
        &["wmctrl", "-lxG"],
        "0x03000007  0 10   64   1280 720  Navigator.firefox  box Mozilla Firefox - Home\n\
         0x01200003 -1 0    0    1920 1080 desktop_window.Nautilus box Desktop\n\
         0x04000002  1 0    0    800  600  code.Code          box\n",
    );
    let found = x.windows();
    let rows: Vec<_> = found.iter().map(|w| (w.id.as_str(), w.app.as_str(), w.title.as_str(), w.x)).collect();
    assert_eq!(
        rows,
        [("0x03000007", "firefox", "Mozilla Firefox - Home", 10), ("0x04000002", "Code", "", 0)]
    );
    assert_eq!(x.running_apps(), ["Code", "firefox"]);
    bed.proc.ran.lock().clear();
    x.move_window("0x3", 0, 0, 960, 1080).unwrap();
    x.window_state("0x3", WinState::Maximize).unwrap();
    x.window_state("0x3", WinState::Minimize).unwrap();
    x.window_state("0x3", WinState::Close).unwrap();
    assert!(x.focus_window("Firefox"));
    assert_eq!(
        bed.proc.argvs(),
        [
            vec!["wmctrl", "-i", "-r", "0x3", "-b", "remove,maximized_vert,maximized_horz"],
            vec!["wmctrl", "-i", "-r", "0x3", "-e", "0,0,0,960,1080"],
            vec!["wmctrl", "-i", "-r", "0x3", "-b", "add,maximized_vert,maximized_horz"],
            vec!["xdotool", "windowminimize", "0x3"],
            vec!["wmctrl", "-i", "-c", "0x3"],
            vec!["wmctrl", "-a", "Firefox"],
        ]
    );
}

#[test]
fn linux_system_actions() {
    let (bed, x) = tux();
    let programs =
        ["nmcli", "gsettings", "notify-send", "loginctl", "xset", "systemctl", "brightnessctl", "pkill"];
    for program in programs.iter().chain(&["gio", "xdotool", "kill"]) {
        bed.proc.on(&[program], "");
    }
    bed.proc.on(&["nmcli", "radio", "wifi"], "enabled\n");
    bed.proc.on(&["gsettings", "get"], "'default'\n");
    assert_eq!((x.toggle(Toggle::Wifi), x.toggle(Toggle::DarkMode)), (Ok(false), Ok(true)));
    for action in [Power::Lock, Power::SleepDisplay, Power::Restart, Power::Shutdown] {
        x.power(action).unwrap();
    }
    x.brightness(-10).unwrap();
    x.notify("-u", HOSTILE).unwrap();
    x.quit_app(".*").unwrap();
    x.trash("-rf").unwrap();
    x.kill_process(77).unwrap();
    x.scroll(-2, false).unwrap();
    let picture = bed.dir.join("my w.png");
    std::fs::write(&picture, b"x").unwrap();
    x.set_wallpaper(&picture.to_string_lossy()).unwrap();
    let ran = bed.proc.argvs();
    assert_eq!(ran[1], ["nmcli", "radio", "wifi", "off"]);
    assert_eq!(ran[3][4], "prefer-dark");
    assert_eq!(ran[8], ["brightnessctl", "set", "10%-"]);
    assert_eq!(ran[9], ["notify-send", "--app-name=Alfred", "--", "-u", HOSTILE]);
    assert_eq!(ran[10], ["pkill", "-i", "-x", "--", "\\.\\*"]);
    assert_eq!(ran[11], ["gio", "trash", "--", "-rf"]);
    assert_eq!(ran[12], ["kill", "-KILL", "77"]);
    assert_eq!(ran[13], ["xdotool", "click", "--repeat", "2", "5"]);
    assert!(ran[14][4].starts_with("file://") && ran[14][4].ends_with("my%20w.png"));
    for pid in [-1, 0, 1, std::process::id() as i32] {
        assert_eq!(said(x.kill_process(pid)), "I could not stop that process.");
    }
    bed.proc.on_result(&["pkill"], 1, "", "");
    assert_eq!(x.quit_app("vlc"), Err(AlfredError::user("vlc is not running.")));
    assert_eq!(said(x.set_wallpaper("/no/such.png")), "I could not find that picture.");
}

#[test]
fn linux_open_app_url_and_autostart() {
    let (bed, x) = tux();
    bed.proc.on(&["xdg-settings"], "google-chrome.desktop\n");
    bed.proc.missing.lock().push("Visual Studio Code".into());
    x.open_app("firefox").unwrap();
    x.open_app("Visual Studio Code").unwrap();
    x.open_url("https://example.com", "Chrome").unwrap();
    x.open_url("https://example.com", "").unwrap();
    bed.proc.on_result(&["busctl"], 1, "", "no file manager");
    x.reveal("/t/a.txt").unwrap();
    x.reveal(&bed.dir.to_string_lossy()).unwrap();
    assert!(bed.proc.argvs()[0].ends_with(&["ass".into(), "1".into(), "file:///t/a.txt".into(), "".into()]));
    for browser in ["Safari", "Opera"] {
        bed.proc.missing.lock().push("opera".into());
        assert_eq!(said(x.open_url("https://a.test", browser)), format!("I could not find {browser}."));
    }
    let spawned: Vec<_> = bed.proc.spawned.lock().iter().map(|c| c.argv.clone()).collect();
    assert_eq!(
        spawned,
        [
            vec!["firefox"],
            vec!["visual-studio-code"],
            vec!["google-chrome", "https://example.com"],
            vec!["xdg-open", "https://example.com"],
            vec!["xdg-open", "/t"],
            vec!["xdg-open", &bed.dir.to_string_lossy()],
        ]
    );
    assert_eq!(x.default_browser(), "Google Chrome");
    assert_eq!(said(x.open_app("/bin/sh")), "I did not catch which app to open.");

    let entry = bed.core.paths.user_home().join(".config/autostart/alfred.desktop");
    assert!(!x.autostart_enabled());
    x.set_autostart(true).unwrap();
    let text = std::fs::read_to_string(&entry).unwrap();
    let fixed = std::env::var_os("ALFRED_ROOT").is_some(); // else the folder of the Settings counts
    assert!(text.contains("ALFRED_ROOT=") == fixed && text.contains("Terminal=false"), "{text}");
    std::fs::write(entry.with_file_name("jarvis.desktop"), "old").unwrap();
    x.set_autostart(false).unwrap();
    assert!(!x.autostart_enabled() && !entry.with_file_name("jarvis.desktop").exists());
    x.set_autostart(false).unwrap(); // already off: no error
}

#[test]
fn an_apostrophe_is_part_of_a_web_address() {
    let (bed, x) = tux();
    x.open_url("https://en.wikipedia.org/wiki/O'Brien", "").unwrap();
    assert_eq!(bed.proc.spawned.lock()[0].argv[1], "https://en.wikipedia.org/wiki/O'Brien");
}

#[test]
fn power_programs_are_not_apps() {
    let (bed, w) = win();
    let x = linux_on(&bed.core, Desk::default());
    for name in ["reboot", "Poweroff", "shutdown.exe", "halt", "logoff"] {
        assert_eq!(said(w.open_app(name)), "I will not open that as an app.");
        assert_eq!(said(x.open_app(name)), "I will not open that as an app.");
    }
    assert_eq!(bed.core.proc.launches(), 0);
}

#[test]
fn windows_untitled_front_window_and_repeated_sound_sessions() {
    let (bed, w) = win();
    bed.proc.on(&["powershell"], "explorer\t\r\n");
    assert_eq!(w.frontmost(), ("explorer".to_owned(), String::new()));
    let me = std::env::current_exe().unwrap();
    let me = me.file_stem().unwrap().to_string_lossy();
    let rows = format!("{me}\t100\r\nchrome\t80\r\nchrome\t50\r\nSpotify\t30\r\n");
    bed.proc.on(&["powershell"], &rows);
    assert_eq!(w.media_volumes(), [("Chrome".to_owned(), 80), ("Spotify".to_owned(), 30)]);
}

#[test]
fn an_empty_linux_clipboard_is_not_an_error() {
    let (bed, x) = tux();
    bed.proc.on_result(&["wl-paste"], 1, "", "Nothing is copied\n");
    assert_eq!(x.clipboard_get(), Ok(String::new()));
    bed.proc.on_result(&["wl-paste"], 1, "", "Failed to connect to a Wayland server");
    bed.proc.on_result(&["xclip"], 1, "", "Error: Can't open display");
    assert_eq!(said(x.clipboard_get()), "I could not reach the clipboard.");
}

#[test]
fn the_other_spellings_of_keys() {
    let (bed, w) = win();
    bed.proc.on(&["powershell"], "");
    w.hotkey(&["winleft", "printscreen"]).unwrap();
    w.press("pgdn").unwrap();
    w.press("f24").unwrap();
    assert_eq!(env(&bed, 0), [pair("ALFRED_KEYS", "91,44")]);
    assert_eq!(env(&bed, 1), [pair("ALFRED_KEYS", "34")]);
    assert_eq!(env(&bed, 2), [pair("ALFRED_KEYS", "135")]);
}
