//! The Plasma ways that go through programs. The session bus is not there in tests.
use std::sync::{Arc, Once};

use alfred_core::platform::{Platform, Power, Toggle, WinState};
use alfred_core::testkit::TestBed;
use alfred_platform_other::{Desk, linux_on};

fn plasma() -> (TestBed, Arc<dyn Platform>) {
    static NO_BUS: Once = Once::new();
    // SAFETY: every test here comes through this line first, and nothing has read the variable yet. Without it
    // the tests would press keys on a developer's own Plasma.
    NO_BUS.call_once(|| unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/no-such-bus") });
    let bed = TestBed::new();
    let desk = Desk { kde: true, wayland: true, data_dirs: vec![bed.dir.join("own"), bed.dir.join("all")] };
    let p = linux_on(&bed.core, desk);
    (bed, p)
}

#[test]
fn system_actions_use_the_programs_of_plasma() {
    let (bed, x) = plasma();
    bed.proc.on(&["kreadconfig6"], "BreezeDark\n");
    for program in ["plasma-apply-colorscheme", "plasma-apply-wallpaperimage", "kscreen-doctor", "busctl"] {
        bed.proc.on(&[program], "");
    }
    let light = |what: &'static str| {
        let at = "/org/kde/Solid/PowerManagement/Actions/BrightnessControl";
        let face = "org.kde.Solid.PowerManagement.Actions.BrightnessControl";
        ["busctl", "--user", "call", "org.kde.Solid.PowerManagement", at, face, what]
    };
    bed.proc.on(&light("brightness"), "i 500\n");
    bed.proc.on(&light("brightnessMax"), "i 1000\n");
    bed.proc.on(&light("knownSafeBrightnessMin"), "i 20\n");
    bed.proc.on(&light("setBrightness"), "");
    let picture = bed.dir.join("my w.png");
    std::fs::write(&picture, b"x").unwrap();

    assert_eq!(x.toggle(Toggle::DarkMode), Ok(false));
    x.set_wallpaper(&picture.to_string_lossy()).unwrap();
    let odd = bed.dir.join("Ana's cat.png");
    std::fs::write(&odd, b"x").unwrap();
    assert!(x.set_wallpaper(&odd.to_string_lossy()).unwrap_err().say.contains("apostrophe"));
    x.power(Power::SleepDisplay).unwrap();
    x.brightness(10).unwrap();
    x.brightness(-90).unwrap();
    let ran: Vec<_> = bed.proc.argvs().iter().map(|a| a.join(" ")).collect();
    assert_eq!(ran[1], "plasma-apply-colorscheme BreezeLight");
    assert_eq!(ran[2], format!("plasma-apply-wallpaperimage {}", picture.display()));
    assert_eq!(ran[3], "kscreen-doctor --dpms off");
    let set: Vec<_> = ran.iter().filter_map(|a| Some(a.split_once("setBrightness ")?.1)).collect();
    assert_eq!(set, ["i 600", "i 20"]);

    bed.proc.on_result(&["busctl"], 1, "", "no such object");
    bed.proc.missing.lock().push("brightnessctl".into());
    assert_eq!(x.brightness(10).unwrap_err().say, "I cannot change the brightness of this screen.");
}

#[test]
fn x11_tools_are_not_asked_about_wayland_windows() {
    let (bed, x) = plasma();
    bed.proc.on(&["kscreen-doctor"], "no screens");
    assert!(!x.can_move_windows() && x.windows().is_empty() && !x.focus_window("Dolphin"));
    assert_eq!((x.frontmost(), x.screen_size()), Default::default());
    // Without the bus there is no way to press a key, and that is said.
    assert!(x.press("enter").is_err() && x.scroll(3, false).is_err());
    assert!(x.click(1, 2, alfred_core::platform::Button::Left, 1).is_err());
    assert!(x.window_state("{0}", WinState::Close).is_err() && x.move_window("{0}", 0, 0, 1, 1).is_err());
    assert!(bed.proc.argvs().iter().all(|a| *a == ["kscreen-doctor", "-j"]));
}

#[test]
fn apps_open_by_the_name_in_the_menu() {
    let (bed, x) = plasma();
    let entry = |dir: &str, id: &str, text: &str| {
        let dir = bed.dir.join(dir).join("applications");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{id}.desktop")), format!("[Desktop Entry]\n{text}")).unwrap();
    };
    entry("all", "org.kde.plasma-systemmonitor", "Name=System Monitor\nName[de]=Systemmonitor\n");
    entry(
        "all",
        "org.kde.konsole",
        "Name=Konsole\nGenericName=Terminal\n[Desktop Action x]\nName=New Window\n",
    );
    entry("all", "google-chrome", "Name=Google Chrome\nNoDisplay=false\n");
    entry("all", "chrome-app", "Name=Chrome Remote Desktop\n");
    entry("all", "hidden", "Name=Secret\n");
    entry("own", "hidden", "Name=Secret\nHidden=true\n");
    entry("all", "link", "Name=Site\nType=Link\n");
    bed.proc.missing.lock().extend(
        ["Secret", "secret", "Site", "site", "New Window", "new-window", "newwindow"].map(String::from),
    );

    for (said, opened) in [
        ("system monitor", "System Monitor"),
        ("Systemmonitor", "System Monitor"),
        ("terminal", "Konsole"),
        ("Chrome", "Google Chrome"),
    ] {
        assert_eq!(x.open_app(said), Ok(opened.into()));
    }
    for name in ["Secret", "Site", "New Window"] {
        assert_eq!(x.open_app(name).unwrap_err().say, format!("I could not find {name}."));
    }
    let spawned = bed.proc.spawned.lock();
    assert_eq!(spawned[0].argv, ["gtk-launch", "org.kde.plasma-systemmonitor"]);
    assert_eq!(spawned.len(), 4);
}
