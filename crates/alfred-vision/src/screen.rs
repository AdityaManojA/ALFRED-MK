//! Screen capture.
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use alfred_core::Res;
use alfred_core::marks::Area;
use alfred_core::platform::{Grant, Perm};
use alfred_core::proc::{Cmd, Proc};
use alfred_core::services::Capture;
use alfred_core::{AlfredError, user};

use crate::{VisionService, fit_jpeg};

const NOTE: &str = "[IMAGE SOURCE: SCREEN CAPTURE]";
const WINDOWS_SHOT: &str = "Add-Type -AssemblyName System.Windows.Forms,System.Drawing\n\
    $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds\n\
    $i = New-Object System.Drawing.Bitmap $b.Width, $b.Height\n\
    $g = [System.Drawing.Graphics]::FromImage($i)\n\
    $g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)\n\
    $i.Save($env:ALFRED_SHOT, [System.Drawing.Imaging.ImageFormat]::Png)\n";

/// Removes the picture of the screen on every way out.
struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn failed() -> AlfredError {
    user!("I could not capture the screen.")
}
fn scratch(v: &VisionService, ext: &str) -> Res<Scratch> {
    let folder = v.paths.cache_dir();
    std::fs::create_dir_all(&folder).map_err(|e| {
        log::warn!("screen capture: no cache folder: {e}");
        failed()
    })?;
    let n = v.shots.fetch_add(1, Ordering::Relaxed);
    Ok(Scratch(folder.join(format!("screen-{}-{n}.{ext}", std::process::id()))))
}
/// Runs `cmd`, which writes `file`.
fn shoot(v: &VisionService, cmd: &Cmd, file: &Scratch) -> Option<Vec<u8>> {
    let done = v.proc.run(cmd);
    let jpeg = std::fs::read(&file.0)
        .ok()
        .filter(|_| done.ok())
        .and_then(|b| image::load_from_memory(&b).ok())
        .and_then(fit_jpeg);
    if jpeg.is_none() {
        log::warn!("screen capture failed: exit={}", done.code);
    }
    jpeg
}
/// Why there is no picture: often macOS does not allow it.
fn refusal(v: &VisionService) -> AlfredError {
    let refused = |(p, grant): &(Perm, Grant)| *p == Perm::Screen && grant.is_missing();
    if v.platform.permissions().iter().any(refused) {
        return AlfredError::needs_user(format!("{} {}", failed(), Perm::Screen.fix()));
    }
    failed()
}

/// Only `at`, in points of the desktop.
pub fn area(v: &VisionService, at: Area) -> Res<Capture> {
    if !cfg!(target_os = "macos") {
        return Err(AlfredError::unsupported());
    }
    let file = scratch(v, "jpg")?;
    let place = format!("{},{},{},{}", at.x.round(), at.y.round(), at.w.round(), at.h.round());
    let cmd = Cmd::new(["screencapture", "-x", "-R", &place, "-t", "jpg", &file.0.to_string_lossy()]);
    let jpeg = shoot(v, &cmd, &file).ok_or_else(|| refusal(v))?;
    Ok(Capture { jpeg, note: NOTE.into(), context: window(v) })
}

pub fn capture(v: &VisionService, monitor: u32) -> Res<Capture> {
    let os = std::env::consts::OS;
    let file = scratch(v, if os == "macos" { "jpg" } else { "png" })?;
    // shortcut: only macOS can choose a monitor, extend command() when another system needs it
    let monitor = if os == "macos" { monitor.max(1) } else { 1 };
    let mut tries = vec![monitor];
    if monitor != 1 {
        tries.push(1); // an unknown monitor makes screencapture fail
    }
    for monitor in tries {
        let cmd = command(os, v.proc.as_ref(), monitor, &file.0).ok_or_else(AlfredError::unsupported)?;
        if let Some(jpeg) = shoot(v, &cmd, &file) {
            let context = format!("{} | Monitor: {monitor}", window(v));
            return Ok(Capture { jpeg, note: NOTE.into(), context });
        }
    }
    Err(refusal(v))
}

fn window(v: &VisionService) -> String {
    let (app, title) = v.platform.frontmost();
    let or = |s: String, other: &str| if s.is_empty() { other.to_owned() } else { s };
    format!("[WINDOW_CONTEXT] App: {} | Title: {}", or(app, "Unknown"), or(title, "None"))
}

/// The command that writes a picture of the screen to `file`; None when this system has none.
fn command(os: &str, proc: &dyn Proc, monitor: u32, file: &Path) -> Option<Cmd> {
    let path = file.to_string_lossy();
    match os {
        "macos" => {
            let monitor = monitor.to_string();
            Some(Cmd::new(["screencapture", "-x", "-D", &monitor, "-t", "jpg", &path]))
        }
        "windows" => Some(
            Cmd::new(["powershell", "-NoProfile", "-NonInteractive", "-Command", "-"])
                .stdin(WINDOWS_SHOT)
                .env("ALFRED_SHOT", &path),
        ),
        "linux" => {
            let all: [&[&str]; 3] = [&["grim"], &["gnome-screenshot", "-f"], &["import", "-window", "root"]];
            let argv = all.into_iter().find(|a| proc.which(a[0]).is_some())?;
            Some(Cmd::new(argv.iter().copied().chain([&*path])))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::tests::{ProcFn, service};
    use alfred_core::proc::ProcResult;
    use alfred_core::services::Vision;
    use alfred_core::testkit::{FakeProc, TestBed};
    use image::{DynamicImage, ImageFormat};
    use parking_lot::Mutex;

    #[test]
    fn each_system_gets_its_own_argv() {
        let (proc, file) = (FakeProc::default(), Path::new("/t/a b.jpg"));
        let argv = |os| command(os, &proc, 2, file).map(|c| c.argv.join(" "));
        assert_eq!(argv("macos").unwrap(), "screencapture -x -D 2 -t jpg /t/a b.jpg");
        assert_eq!(argv("linux").unwrap(), "grim /t/a b.jpg");
        proc.missing.lock().push("grim".into());
        assert_eq!(argv("linux").unwrap(), "gnome-screenshot -f /t/a b.jpg");
        proc.missing.lock().extend(["gnome-screenshot".into(), "import".into()]);
        assert_eq!((argv("linux"), argv("plan9")), (None, None));
        assert_eq!(command("windows", &proc, 1, file).unwrap().env[0].1, "/t/a b.jpg");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn screen_is_a_small_jpeg_with_window_context_and_leaves_no_file() {
        let bed = TestBed::new();
        *bed.platform.front.lock() = ("Safari".into(), String::new());
        let seen = Arc::new(Mutex::new(vec![]));
        let log = seen.clone();
        // Two monitors: any other number fails, as screencapture does.
        let proc = ProcFn(move |c: &Cmd| {
            log.lock().push(c.argv[3].clone());
            if !["1", "2"].contains(&c.argv[3].as_str()) {
                return ProcResult { code: 1, ..Default::default() };
            }
            DynamicImage::new_rgb8(2560, 1600).save_with_format(&c.argv[6], ImageFormat::Jpeg).unwrap();
            ProcResult::default()
        });
        let v = service(&bed, Arc::new(proc));
        let shot = v.screen(2).unwrap();
        let back = image::load_from_memory(&shot.jpeg).unwrap();
        assert_eq!((back.width(), back.height()), (1152, 720));
        assert_eq!(shot.note, NOTE);
        assert_eq!(shot.context, "[WINDOW_CONTEXT] App: Safari | Title: None | Monitor: 2");
        assert!(v.screen(9).unwrap().context.ends_with("Monitor: 1"));
        assert!(v.screen(0).unwrap().context.ends_with("Monitor: 1"));
        assert_eq!(*seen.lock(), ["2", "9", "1", "1"]);
        assert_eq!(std::fs::read_dir(bed.core.paths.cache_dir()).unwrap().count(), 0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn what_the_user_drew_around_becomes_one_picture_event() {
        use alfred_core::bus::{Event, EventKind};
        use alfred_core::testkit::rt;
        let mut bed = TestBed::new();
        bed.install(rt(), crate::install).unwrap();
        let at = Area { x: -200.4, y: 30.0, w: 120.0, h: 60.0 };
        bed.proc.on_result(&["screencapture"], 1, "", "no");
        *bed.platform.grants.lock() = vec![(Perm::Screen, Grant::Denied)];
        bed.core.bus.publish(Event::ScreenMarked { at });
        assert_eq!(bed.seen(EventKind::ScreenCrop), [Event::ScreenCrop { crop: None }]);
        assert_eq!(
            bed.seen(EventKind::OpenPermissions),
            [Event::OpenPermissions { row: Some(Perm::Screen) }]
        );

        let place = Arc::new(Mutex::new(String::new()));
        let log = place.clone();
        let proc = ProcFn(move |c: &Cmd| {
            *log.lock() = c.argv[3].clone();
            DynamicImage::new_rgb8(240, 120).save_with_format(&c.argv[6], ImageFormat::Jpeg).unwrap();
            ProcResult::default()
        });
        let crop = service(&bed, Arc::new(proc)).area(at).unwrap();
        assert_eq!(*place.lock(), "-200,30,120,60");
        assert!(crop.jpeg.starts_with(b"\xff\xd8") && crop.note == NOTE);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn failure_is_a_sentence() {
        let bed = TestBed::new();
        bed.proc.on_result(&["screencapture"], 1, "", "could not create image from display");
        let v = service(&bed, bed.proc.clone());
        let say = "I could not capture the screen.";
        assert_eq!(v.screen(1).unwrap_err().say, say);
        *bed.platform.grants.lock() = vec![(Perm::Screen, Grant::Denied)];
        assert_eq!(Perm::refused_in(&v.screen(1).unwrap_err().say), Some(Perm::Screen));
        bed.platform.grants.lock().clear();
        bed.proc.on(&["screencapture"], ""); // success, but no file
        assert_eq!(v.screen(1).unwrap_err().say, say);
    }
}
