//! Screen capture.
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use alfred_core::Res;
use alfred_core::marks::Area;
use alfred_core::platform::{Grant, Perm};
use alfred_core::proc::{Cmd, Proc};
use alfred_core::services::Capture;
use alfred_core::store::JsonExt;
use alfred_core::{AlfredError, Value, user};

use crate::{VisionService, fit_jpeg};

const NOTE: &str = "[IMAGE SOURCE: SCREEN CAPTURE]";
/// Without the first two lines a display scaled to 150 percent gives only its top left part.
const WINDOWS_SHOT: &str = "Add-Type -Name D -Namespace W -MemberDefinition \
    '[DllImport(\"user32.dll\")] public static extern bool SetProcessDPIAware();'\n\
    [void][W.D]::SetProcessDPIAware()\n\
    Add-Type -AssemblyName System.Windows.Forms,System.Drawing\n\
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
/// Runs `cmd`, which writes `file`; only `part` (x, y, width, height in pixels) of the picture is kept.
fn shoot(v: &VisionService, cmd: &Cmd, file: &Scratch, part: Option<[u32; 4]>) -> Option<Vec<u8>> {
    let done = v.proc.run(cmd);
    let jpeg = std::fs::read(&file.0)
        .ok()
        .filter(|_| done.ok())
        .and_then(|b| image::load_from_memory(&b).ok())
        .map(|all| if let Some([x, y, w, h]) = part { all.crop_imm(x, y, w, h) } else { all })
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
    let jpeg = shoot(v, &cmd, &file, None).ok_or_else(|| refusal(v))?;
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
    let kde = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.to_uppercase().contains("KDE"));
    let part = if os == "linux" && kde && v.proc.which("spectacle").is_some() {
        let screens = v.proc.run(&Cmd::new(["kscreen-doctor", "-j"])).text();
        main_part(&screens, v.platform.screen_size())
    } else {
        None
    };
    for monitor in tries {
        let cmd = command(os, kde, part.is_some(), v.proc.as_ref(), monitor, &file.0)
            .ok_or_else(AlfredError::unsupported)?;
        if let Some(jpeg) = shoot(v, &cmd, &file, part) {
            let context = format!("{} | Monitor: {monitor}", window(v));
            return Ok(Capture { jpeg, note: NOTE.into(), context });
        }
    }
    Err(refusal(v))
}

/// Locked, or the main display sleeps.
#[cfg(target_os = "macos")]
pub fn off() -> bool {
    use objc2_core_foundation::{CFBoolean, CFNumber, CFString, CFType};
    use objc2_core_graphics::{CGDisplayIsAsleep, CGMainDisplayID, CGSessionCopyCurrentDictionary};
    if CGDisplayIsAsleep(CGMainDisplayID()) {
        return true;
    }
    let Some(session) = CGSessionCopyCurrentDictionary() else { return false };
    // SAFETY: a property list whose keys are strings.
    let session = unsafe { session.cast_unchecked::<CFString, CFType>() };
    // Not in Apple's headers. It is there only while the screen is locked.
    let locked = session.get(&CFString::from_static_str("CGSSessionScreenIsLocked"));
    locked.is_some_and(|v| {
        let number = v.downcast_ref::<CFNumber>().and_then(CFNumber::as_i32);
        v.downcast_ref::<CFBoolean>().map_or(number.is_some_and(|n| n != 0), CFBoolean::as_bool)
    })
}
// shortcut: macOS only, a watch on another system also asks about a locked screen
#[cfg(not(target_os = "macos"))]
pub fn off() -> bool {
    false
}

/// Every pixel counts, so one changed word is a change; a small threshold is for the JPEG.
pub fn same(one: &[u8], other: &[u8]) -> bool {
    const NOISE: u8 = 24;
    let open = |b| image::load_from_memory(b).ok().map(image::DynamicImage::into_rgb8);
    let (Some(a), Some(b)) = (open(one), open(other)) else { return false };
    // the clock, at the right end of the menu bar: 4 percent of a MacBook's screen high and an eighth wide, and
    // to the edges of the JPEG blocks it is in
    let bar = if cfg!(target_os = "macos") { (a.height() / 25).next_multiple_of(16) } else { 0 };
    let clock = a.width() * 7 / 8 / 16 * 16;
    // the clock of the taskbar, or of Plasma's panel
    let bottom =
        if cfg!(any(windows, target_os = "linux")) { a.height() * 11 / 12 / 16 * 16 } else { a.height() };
    let near =
        |a: &image::Rgb<u8>, b: &image::Rgb<u8>| a.0.iter().zip(b.0).all(|(x, y)| x.abs_diff(y) <= NOISE);
    a.dimensions() == b.dimensions()
        && a.enumerate_pixels()
            .zip(b.pixels())
            .all(|((x, y, a), b)| (y < bar || y >= bottom) && x >= clock || near(a, b))
}

fn window(v: &VisionService) -> String {
    let (app, title) = v.platform.frontmost();
    let or = |s: String, other: &str| if s.is_empty() { other.to_owned() } else { s };
    format!("[WINDOW_CONTEXT] App: {} | Title: {}", or(app, "Unknown"), or(title, "None"))
}

/// The pixels of the main screen, `size` points large, in Spectacle's picture of all screens. `screens` is the
/// answer of `kscreen-doctor -j`. None with one screen, or when that is not known.
fn main_part(screens: &str, size: (i32, i32)) -> Option<[u32; 4]> {
    let v: Value = screens.get(screens.find('{')?..)?.parse().ok()?;
    let on = v.get("outputs")?.as_array()?.iter().filter(|o| o.b("enabled") && o.n("scale") > 0.0);
    let on: Vec<_> = on.collect();
    if on.len() < 2 || size.0 <= 0 || size.1 <= 0 {
        return None;
    }
    let main = on.iter().min_by_key(|o| match o.n("priority") as i64 {
        0 => i64::MAX, // not in the order
        n => n,
    })?;
    // KWin draws them all at the largest scale, from the corner of the whole layout
    let scale = on.iter().map(|o| o.n("scale")).fold(1.0, f64::max);
    let from =
        |side: &str| main["pos"].n(side) - on.iter().map(|o| o["pos"].n(side)).fold(f64::INFINITY, f64::min);
    let px = |points: f64| (points * scale).round() as u32;
    Some([px(from("x")), px(from("y")), px(size.0.into()), px(size.1.into())])
}

/// The command that writes a picture of the screen to `file`; None when this system has none. `all`: of every
/// screen of Plasma, to be cut.
fn command(os: &str, kde: bool, all: bool, proc: &dyn Proc, monitor: u32, file: &Path) -> Option<Cmd> {
    let path = file.to_string_lossy();
    match os {
        "macos" => {
            let monitor = monitor.to_string();
            Some(Cmd::new(["screencapture", "-x", "-D", &monitor, "-t", "jpg", &path]))
        }
        // Add-Type compiles on every call, which is slow on some machines.
        "windows" => Some(
            Cmd::new(["powershell", "-NoProfile", "-NonInteractive", "-Command", "-"])
                .timeout(20.0)
                .stdin(WINDOWS_SHOT)
                .env("ALFRED_SHOT", &path),
        ),
        "linux" => {
            // KWin refuses grim. -i: a Spectacle that is open already would take over and answer too early.
            // -m is the screen under the pointer, while a click counts from the main one: with more screens, -f.
            let ways: [&[&str]; 4] = [
                &["spectacle", "-i", "-b", "-n", if all { "-f" } else { "-m" }, "-o"],
                &["grim"],
                &["gnome-screenshot", "-f"],
                &["import", "-window", "root"],
            ];
            let usable = |a: &&&[&str]| (kde || a[0] != "spectacle") && proc.which(a[0]).is_some();
            let argv = ways.iter().find(usable)?;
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
    use alfred_core::json;
    use alfred_core::proc::ProcResult;
    use alfred_core::services::Vision;
    use alfred_core::testkit::{FakeProc, TestBed};
    use image::{DynamicImage, ImageFormat};
    use parking_lot::Mutex;

    #[test]
    fn each_system_gets_its_own_argv() {
        let (proc, file) = (FakeProc::default(), Path::new("/t/a b.jpg"));
        let argv = |os| command(os, false, false, &proc, 2, file).map(|c| c.argv.join(" "));
        assert_eq!(argv("macos").unwrap(), "screencapture -x -D 2 -t jpg /t/a b.jpg");
        assert_eq!(argv("linux").unwrap(), "grim /t/a b.jpg");
        let plasma = command("linux", true, false, &proc, 1, file).unwrap();
        assert_eq!(plasma.argv.join(" "), "spectacle -i -b -n -m -o /t/a b.jpg");
        let plasma = command("linux", true, true, &proc, 1, file).unwrap();
        assert_eq!(plasma.argv.join(" "), "spectacle -i -b -n -f -o /t/a b.jpg");
        proc.missing.lock().push("grim".into());
        assert_eq!(argv("linux").unwrap(), "gnome-screenshot -f /t/a b.jpg");
        proc.missing.lock().extend(["gnome-screenshot".into(), "import".into()]);
        assert_eq!((argv("linux"), argv("plan9")), (None, None));
        let shot = command("windows", false, false, &proc, 1, file).unwrap();
        assert_eq!(shot.env[0].1, "/t/a b.jpg");
        let script = String::from_utf8(shot.stdin).unwrap();
        assert!(script.lines().nth(1).unwrap().contains("SetProcessDPIAware()"), "before Screen is read");
    }

    #[test]
    fn the_main_screen_is_cut_out_of_a_picture_of_all() {
        let screen = |on: bool, priority: u32, scale: f64, x: i32| json!({"enabled": on, "priority": priority, "scale": scale, "pos": {"x": x, "y": 0}});
        let part = |all: Value, size| main_part(&json!({"outputs": all}).to_string(), size);
        let (left, laptop) = (screen(true, 2, 1.0, 0), screen(true, 1, 1.5, 1920));
        assert_eq!(part(json!([left, laptop]), (1280, 800)), Some([2880, 0, 1920, 1200]));
        assert_eq!(part(json!([laptop, screen(false, 0, 1.0, 0)]), (1280, 800)), None);
        assert_eq!(part(json!([left, laptop]), (0, 0)), None);
        assert_eq!(main_part("", (1, 1)), None);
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

    #[test]
    fn one_changed_word_is_a_change_and_the_clock_is_not() {
        let shot = |x: u32, y: u32, w: u32| {
            let mut page = image::RgbImage::from_pixel(640, 400, image::Rgb([30, 30, 30]));
            for (dx, dy) in (0..w).flat_map(|dx| (0..14).map(move |dy| (dx, dy))).filter(|(dx, _)| dx % 5 < 2)
            {
                page.put_pixel(x + dx, y + dy, image::Rgb([220, 220, 220]));
            }
            fit_jpeg(DynamicImage::ImageRgb8(page)).unwrap()
        };
        let before = shot(300, 200, 50);
        assert!(same(&before, &shot(300, 200, 50)));
        assert!(!same(&before, &shot(300, 200, 42)), "one letter shorter");
        assert!(!same(&before, &shot(305, 206, 50)));
        assert_eq!(same(&shot(560, 1, 50), &shot(560, 1, 42)), cfg!(target_os = "macos"));
        assert_eq!(same(&shot(560, 380, 50), &shot(560, 380, 42)), cfg!(any(windows, target_os = "linux")));
        assert!(!same(&shot(300, 1, 50), &shot(300, 1, 42)), "a tab or an icon beside the clock");
        assert!(!same(&before, b"no picture"));
        let small = fit_jpeg(DynamicImage::new_rgb8(320, 200)).unwrap();
        assert!(!same(&before, &small));
        off(); // whatever it says, it must not crash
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
