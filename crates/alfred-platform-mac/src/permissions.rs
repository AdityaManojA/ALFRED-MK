//! What macOS lets Alfred do, each tested for real; asking for it, and repairing it.
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc;
use std::time::Duration;

use alfred_core::bus::Event;
use alfred_core::platform::{Grant, Perm};
use alfred_core::proc::Cmd;
use alfred_core::{Res, bail};

use crate::{MacPlatform, apps, sound};

/// Set by scripts/make_macos_app.sh. Nothing is ever reset for another app.
const ALFRED: &str = "com.alfred.mark-xii";
const SYSTEM_EVENTS: &str = "com.apple.systemevents";
/// The browsers Alfred drives; Safari when the default one is another.
const BROWSERS: [(&str, &str); 4] = [
    ("Safari", "com.apple.Safari"),
    ("Google Chrome", "com.google.Chrome"),
    ("Brave Browser", "com.brave.Browser"),
    ("Microsoft Edge", "com.microsoft.edgemac"),
];
const START_LIMIT_S: f64 = 5.0;
const ANSWER_LIMIT: Duration = Duration::from_secs(2);

/// The page of Privacy & Security, and the name of the service for tccutil.
fn names(which: Perm) -> (&'static str, &'static str) {
    match which {
        Perm::Accessibility => ("Privacy_Accessibility", "Accessibility"),
        Perm::Screen => ("Privacy_ScreenCapture", "ScreenCapture"),
        Perm::Microphone => ("Privacy_Microphone", "Microphone"),
        Perm::Camera => ("Privacy_Camera", "Camera"),
        Perm::Browser | Perm::Apps => ("Privacy_Automation", "AppleEvents"),
    }
}

fn reset_command(which: Perm, bundle: &str) -> Res<[&str; 4]> {
    if bundle != ALFRED {
        bail!("I can repair this only when I run as the installed app.");
    }
    Ok(["tccutil", "reset", names(which).1, bundle])
}

/// All pixels of a BMP the same, as in a picture taken without the permission.
fn blank(bmp: &[u8]) -> bool {
    let start = bmp.get(10..14).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let mut pixels = bmp.get(start..).unwrap_or_default().as_chunks::<4>().0.iter();
    let first = pixels.next();
    pixels.all(|p| Some(p) == first)
}

impl MacPlatform {
    pub(crate) fn grant(&self, which: Perm) -> Grant {
        match which {
            Perm::Accessibility if self.ax.trusted() => Grant::Granted,
            Perm::Screen if self.os.screen_allowed() => {
                if self.sees_the_screen() {
                    Grant::Granted
                } else {
                    Grant::NotWorking
                }
            }
            Perm::Accessibility | Perm::Screen => Grant::Denied,
            Perm::Microphone => self.os.capture(false),
            Perm::Camera => self.os.capture(true),
            Perm::Browser | Perm::Apps => self.automation_of(self.other_app(which)),
        }
    }

    /// The app that a row of the panel is about: one that macOS keeps from Alfred, else the usual one.
    fn other_app(&self, which: Perm) -> &'static str {
        let (usual, all): (_, Vec<_>) = if which == Perm::Apps {
            (SYSTEM_EVENTS, std::iter::once(SYSTEM_EVENTS).chain(sound::PLAYERS.map(|p| p.1)).collect())
        } else {
            let name = self.os.default_browser().map(|p| apps::stem(&p)).unwrap_or_default();
            let usual = BROWSERS.iter().find(|b| b.0 == name).unwrap_or(&BROWSERS[0]).1;
            (usual, BROWSERS.map(|b| b.1).into())
        };
        all.into_iter().find(|app| self.automation_of(app) == Grant::Denied).unwrap_or(usual)
    }

    /// macOS can leave this question open for good, as it did while the screen was locked.
    /// shortcut: such a question keeps its thread, until macOS offers a limit
    fn automation_of(&self, app: &'static str) -> Grant {
        let (os, (send, answer)) = (self.os.clone(), mpsc::channel());
        let ask = move || {
            let _ = send.send(os.automation(app, false)); // nobody waits any more
        };
        self.core.workers.spawn("automation", Box::new(ask));
        answer.recv_timeout(ANSWER_LIMIT).unwrap_or(Grant::Unknown)
    }

    /// The menu bar first; in a full screen app that can be plain black, so then a line down the middle.
    fn sees_the_screen(&self) -> bool {
        if self.seen.load(Relaxed) {
            return true;
        }
        let (w, h) = self.os.screen_size();
        let areas = [format!("-R0,0,{w},24"), format!("-R{},0,8,{h}", w / 2)];
        let seen = areas.iter().any(|area| self.shows_something(area));
        self.seen.store(seen, Relaxed);
        seen
    }
    fn shows_something(&self, area: &str) -> bool {
        let folder = self.core.paths.cache_dir();
        let file = folder.join(format!("permission-{}.bmp", std::process::id()));
        if let Err(e) = std::fs::create_dir_all(&folder) {
            log::warn!("permissions: no cache folder: {e}");
            return true; // nothing learned, so believe macOS
        }
        // The same program that takes the pictures for the screen tools.
        let argv = ["screencapture", "-x", area, "-t", "bmp", &file.to_string_lossy()];
        let done = self.proc().run(&Cmd::new(argv).timeout(5.0));
        let picture = std::fs::read(&file).unwrap_or_default();
        let _ = std::fs::remove_file(&file);
        done.code == 124 || (done.ok() && !blank(&picture))
    }

    pub(crate) fn ask_permission(&self, which: Perm) -> Res<()> {
        match which {
            Perm::Accessibility => self.os.ask_accessibility(),
            Perm::Screen => self.os.ask_screen(),
            Perm::Microphone => self.os.ask_capture(false),
            Perm::Camera => self.os.ask_capture(true),
            Perm::Browser | Perm::Apps => return self.ask_about(self.other_app(which)),
        }
        Ok(())
    }
    /// macOS asks only about an app that runs.
    fn ask_about(&self, app: &str) -> Res<()> {
        if !self.os.is_running(app) {
            self.run(&["open", "-g", "-b", app], "I could not start the app to ask about.")?;
            let until = self.core.clock.mono() + START_LIMIT_S;
            while !self.os.is_running(app) && self.core.clock.mono() < until {
                self.core.clock.wait(0.2, &Default::default());
            }
        }
        self.os.automation(app, true);
        Ok(())
    }

    /// Every try is in the log: a repair that fails must not vanish.
    pub(crate) fn repair_permission(&self, which: Perm) -> Res<()> {
        let done = self.repair(which);
        match &done {
            Ok(()) => log::info!("permissions: reset {which:?}"),
            Err(e) => log::warn!("permissions: repair of {which:?} failed: {}", e.say),
        }
        done
    }
    fn repair(&self, which: Perm) -> Res<()> {
        let bundle = self.os.bundle_id();
        let command = reset_command(which, &bundle)?;
        let refused = self.other_app(which); // nothing tells after the reset
        self.run(&command, "macOS did not let me remove the old entry.")?;
        self.seen.store(false, Relaxed);
        match which {
            Perm::Browser | Perm::Apps => self.ask_about(refused),
            Perm::Accessibility | Perm::Screen => {
                // The reset takes Alfred off the list; asking puts it back, and the page is where the switch is.
                self.ask_permission(which)?;
                let _ = self.permission_settings(which);
                Ok(())
            }
            _ => self.ask_permission(which),
        }
    }

    pub(crate) fn permission_settings(&self, which: Perm) -> Res<()> {
        let page = format!("x-apple.systempreferences:com.apple.preference.security?{}", names(which).0);
        self.run(&["open", &page], "I could not open System Settings.")?;
        self.core.bus.publish(Event::PermissionPage { which });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Rig;
    use alfred_core::bus::EventKind;

    fn bmp(pixels: &[u8]) -> Vec<u8> {
        let mut b = vec![0; 10];
        b.extend(14u32.to_le_bytes());
        b.extend(pixels);
        b
    }

    #[test]
    fn each_permission_is_tested_and_nothing_is_asked() {
        let r = Rig::new();
        r.bed.proc.on(&["screencapture"], "");
        *r.os.bundles.lock() = vec!["com.brave.Browser"];
        let read = || r.p().permissions().into_iter().map(|(_, g)| g).collect::<Vec<_>>();
        use Grant::*;
        // The picture is missing: macOS says yes, but it does not work.
        assert_eq!(read(), [Granted, NotWorking, Granted, NotAsked, Granted, Unknown]);
        *r.os.grant.lock() = Denied;
        *r.ax.trusted.lock() = false;
        assert_eq!(read(), [Denied, Denied, Denied, NotAsked, Denied, Unknown]);
        assert!(r.os.done().is_empty(), "no question");
        let ran = r.bed.proc.argvs();
        assert_eq!(ran.len(), 2, "no picture without the permission: {ran:?}");
        assert_eq!((ran[0][2].as_str(), ran[1][2].as_str()), ("-R0,0,1440,24", "-R720,0,8,900"));
    }

    #[test]
    fn one_good_picture_is_enough() {
        let r = Rig::new();
        r.mac.seen.store(true, Relaxed);
        assert_eq!(r.mac.grant(Perm::Screen), Grant::Granted);
        assert!(r.bed.proc.argvs().is_empty());
        r.mac.seen.store(false, Relaxed);
        r.bed.proc.on_result(&["screencapture"], 124, "", "timeout");
        assert_eq!(r.mac.grant(Perm::Screen), Grant::Granted, "a slow picture proves nothing");
        assert!(blank(&[]) && blank(&bmp(&[0; 64])) && blank(&bmp(&[0, 0, 0, 255].repeat(9))));
        assert!(!blank(&bmp(&[0, 0, 0, 255, 0, 0, 1, 255])));
    }

    #[test]
    fn repair_resets_one_service_of_alfred_only() {
        for (which, service, asked) in [
            (Perm::Accessibility, "Accessibility", "ask accessibility"),
            (Perm::Screen, "ScreenCapture", "ask screen"),
            (Perm::Microphone, "Microphone", "ask microphone"),
            (Perm::Camera, "Camera", "ask camera"),
            (Perm::Browser, "AppleEvents", "ask com.brave.Browser"),
            (Perm::Apps, "AppleEvents", "ask com.apple.systemevents"),
        ] {
            let r = Rig::new();
            *r.os.bundles.lock() = vec!["com.brave.Browser", SYSTEM_EVENTS];
            r.bed.proc.on(&["tccutil"], "");
            r.bed.proc.on(&["open"], "");
            for other in ["", "com.apple.Terminal", "com.alfred.mark-xi", "All"] {
                *r.os.bundle.lock() = other.into();
                assert!(r.p().repair_permission(which).is_err(), "{other}");
            }
            assert!(r.bed.proc.argvs().is_empty() && r.os.done().is_empty());
            *r.os.bundle.lock() = ALFRED.into();
            r.p().repair_permission(which).unwrap();
            let argvs = r.bed.proc.argvs();
            assert_eq!(argvs[0], ["tccutil", "reset", service, "com.alfred.mark-xii"]);
            let opens_page = matches!(which, Perm::Accessibility | Perm::Screen);
            assert_eq!(argvs.len(), 1 + opens_page as usize, "{which:?}");
            assert!(!opens_page || argvs[1][0] == "open" && argvs[1][1].ends_with(names(which).0));
            assert_eq!(r.os.done(), [asked]);
        }
        let r = Rig::new();
        *r.os.bundle.lock() = ALFRED.into();
        r.bed.proc.on_result(&["tccutil"], 1, "", "no");
        assert!(r.p().repair_permission(Perm::Screen).is_err() && r.os.done().is_empty());
    }

    #[test]
    fn the_app_that_was_refused_is_tested_and_repaired_not_the_usual_one() {
        let r = Rig::new();
        *r.os.bundle.lock() = ALFRED.into();
        r.bed.proc.on(&["tccutil"], "");
        *r.os.bundles.lock() =
            vec!["com.brave.Browser", "com.google.Chrome", SYSTEM_EVENTS, "com.spotify.client"];
        assert_eq!((r.mac.grant(Perm::Browser), r.mac.grant(Perm::Apps)), (Grant::Granted, Grant::Granted));
        *r.os.refused.lock() = vec!["com.google.Chrome", "com.spotify.client"];
        assert_eq!((r.mac.grant(Perm::Browser), r.mac.grant(Perm::Apps)), (Grant::Denied, Grant::Denied));
        r.p().repair_permission(Perm::Apps).unwrap();
        r.p().repair_permission(Perm::Browser).unwrap();
        assert_eq!(r.os.done(), ["ask com.spotify.client", "ask com.google.Chrome"]);
    }

    #[test]
    fn a_closed_app_is_started_to_ask_about_it_and_settings_open_on_the_page() {
        let r = Rig::new();
        r.bed.proc.on(&["open"], "");
        r.p().ask_permission(Perm::Apps).unwrap();
        r.p().permission_settings(Perm::Screen).unwrap();
        let page = "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";
        assert_eq!(r.bed.proc.argvs(), [vec!["open", "-g", "-b", SYSTEM_EVENTS], vec!["open", page]]);
        assert_eq!(r.os.done(), [format!("ask {SYSTEM_EVENTS}")]);
        let told = [Event::PermissionPage { which: Perm::Screen }];
        assert_eq!(r.bed.seen(EventKind::PermissionPage), told, "the card beside it comes up");
        r.bed.proc.on_result(&["open"], 1, "", "no");
        assert!(r.p().permission_settings(Perm::Camera).is_err());
        assert_eq!(r.bed.seen(EventKind::PermissionPage), told, "no page, no card");
    }
}
