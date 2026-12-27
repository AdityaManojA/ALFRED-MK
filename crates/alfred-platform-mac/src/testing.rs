//! Fakes: no key, sound, app, clipboard or Trash of the real Mac is touched.
use std::collections::HashMap;
use std::sync::Arc;

use alfred_core::platform::*;
use alfred_core::testkit::TestBed;
use alfred_core::{AlfredError, Res};
use parking_lot::Mutex;

use crate::MacPlatform;
use crate::input::Act;
use crate::native::Native;

pub const EVIL: &str = "x\" & (do shell script \"rm -rf ~\") & \"";

pub struct FakeNative {
    pub apps: Mutex<Vec<(i32, String)>>,
    pub bundles: Mutex<Vec<&'static str>>,
    pub calls: Mutex<Vec<String>>,
    pub posted: Mutex<Vec<Act>>,
    pub clipboard: Mutex<String>,
    pub front_fn: Arc<Mutex<Option<FrontFn>>>,
    /// Whether actions succeed.
    pub works: Mutex<bool>,
    /// Of the microphone, the screen and the running apps.
    pub grant: Mutex<Grant>,
    /// Apps that macOS keeps from Alfred, whatever `grant` says.
    pub refused: Mutex<Vec<&'static str>>,
    pub bundle: Mutex<String>,
    /// Looks at `front` before an activated app is there.
    pub late: Mutex<usize>,
    coming: Mutex<Option<i32>>,
    audio: Mutex<HashMap<(u32, u32), [u8; 4]>>,
}
impl FakeNative {
    pub fn audio(&self, object: u32, property: u32, value: [u8; 4]) {
        self.audio.lock().insert((object, property), value);
    }
    pub fn done(&self) -> Vec<String> {
        self.calls.lock().clone()
    }
    fn did(&self, what: String) -> bool {
        let works = *self.works.lock();
        if works {
            self.calls.lock().push(what);
        }
        works
    }
}
impl Native for FakeNative {
    fn front(&self) -> Option<(i32, String)> {
        let (mut apps, mut late, mut coming) = (self.apps.lock(), self.late.lock(), self.coming.lock());
        if *late > 0 {
            *late -= 1;
        } else if let Some(pid) = coming.take() {
            apps.sort_by_key(|(p, _)| *p != pid);
        }
        apps.first().cloned()
    }
    fn title(&self, pid: i32) -> String {
        if pid == 7 { "Apple".into() } else { String::new() }
    }
    fn watch_front(&self, f: FrontFn) -> Guarded {
        *self.front_fn.lock() = Some(f);
        let slot = self.front_fn.clone();
        Guarded { undo: Some(Box::new(move || *slot.lock() = None)) }
    }
    fn apps(&self) -> Vec<(i32, String)> {
        self.apps.lock().clone()
    }
    fn is_running(&self, bundle: &str) -> bool {
        self.bundles.lock().contains(&bundle)
    }
    fn quit(&self, pid: i32) -> bool {
        self.did(format!("quit {pid}"))
    }
    fn activate(&self, pid: i32) -> bool {
        *self.coming.lock() = Some(pid);
        self.did(format!("activate {pid}"))
    }
    fn terminate_pid(&self, pid: i32) -> bool {
        self.did(format!("terminate {pid}"))
    }
    fn default_browser(&self) -> Option<String> {
        Some("/Applications/Brave Browser.app".into())
    }
    fn screen_size(&self) -> (i32, i32) {
        (1440, 900)
    }
    fn on_a_display(&self, x: f32, y: f32) -> bool {
        (0.0..1440.0).contains(&x) && (0.0..900.0).contains(&y)
    }
    fn audio_get(&self, object: u32, property: u32, _scope: u32) -> Option<[u8; 4]> {
        self.audio.lock().get(&(object, property)).copied()
    }
    fn audio_set(&self, object: u32, property: u32, _scope: u32, value: [u8; 4]) -> bool {
        self.audio.lock().get_mut(&(object, property)).map(|v| *v = value).is_some()
    }
    fn post(&self, act: &Act) -> bool {
        self.posted.lock().push(*act);
        true
    }
    fn clipboard(&self) -> Option<String> {
        Some(self.clipboard.lock().clone())
    }
    fn set_clipboard(&self, text: &str) -> bool {
        let works = *self.works.lock();
        if works {
            *self.clipboard.lock() = text.into();
        }
        works
    }
    fn lock_screen(&self) -> bool {
        self.did("lock".into())
    }
    fn set_wallpaper(&self, path: &str) -> bool {
        self.did(format!("wallpaper {path}"))
    }
    fn set_app_icon(&self, path: &str) -> bool {
        self.did(format!("icon {path}"))
    }
    fn trash(&self, path: &str) -> bool {
        self.did(format!("trash {path}"))
    }
    fn automation(&self, bundle: &str, ask: bool) -> Grant {
        if ask {
            self.did(format!("ask {bundle}"));
        }
        match () {
            _ if !self.is_running(bundle) => Grant::Unknown,
            _ if self.refused.lock().contains(&bundle) => Grant::Denied,
            _ => *self.grant.lock(),
        }
    }
    fn capture(&self, camera: bool) -> Grant {
        if camera { Grant::NotAsked } else { *self.grant.lock() }
    }
    fn screen_allowed(&self) -> bool {
        *self.grant.lock() == Grant::Granted
    }
    fn ask_capture(&self, camera: bool) {
        self.did(format!("ask {}", if camera { "camera" } else { "microphone" }));
    }
    fn ask_screen(&self) {
        self.did("ask screen".into());
    }
    fn ask_accessibility(&self) {
        self.did("ask accessibility".into());
    }
    fn bundle_id(&self) -> String {
        self.bundle.lock().clone()
    }
}

pub struct FakeAx {
    pub trusted: Mutex<bool>,
    pub windows: Mutex<Res<Vec<WindowInfo>>>,
    pub calls: Mutex<Vec<String>>,
}
impl AxDriver for FakeAx {
    fn trusted(&self) -> bool {
        *self.trusted.lock()
    }
    fn permission_hint(&self) -> &'static str {
        "Switch Accessibility on."
    }
    fn open_app(&self, _: &str) -> Res<String> {
        unreachable!()
    }
    fn snapshot(&self, _: &str) -> Res<AxSnap> {
        unreachable!()
    }
    fn press(&self, _: usize) -> Res<String> {
        unreachable!()
    }
    fn set_text(&self, _: usize, _: &str, _: bool) -> Res<String> {
        unreachable!()
    }
    fn key(&self, _: &str) -> Res<String> {
        unreachable!()
    }
    fn menu(&self, _: &str, _: &str) -> Res<String> {
        unreachable!()
    }
    fn list_windows(&self) -> Res<Vec<WindowInfo>> {
        self.windows.lock().clone()
    }
    fn move_window(&self, id: &str, x: i32, y: i32, w: i32, h: i32) -> Res<()> {
        self.calls.lock().push(format!("move {id} {x} {y} {w} {h}"));
        Ok(())
    }
    fn set_window_state(&self, _: &str, _: WinState) -> Res<()> {
        Err(AlfredError::needs_user("Accessibility is switched off."))
    }
}

struct NoPage;
impl PageDriver for NoPage {
    fn pick_browser(&self, _: &str) -> Res<String> {
        unreachable!()
    }
    fn goto(&self, _: &str, _: &str) -> Res<String> {
        unreachable!()
    }
    fn new_tab(&self, _: &str) -> Res<String> {
        unreachable!()
    }
    fn close_tab(&self, _: &str, _: &str) -> Res<String> {
        unreachable!()
    }
    fn switch_tab(&self, _: &str, _: &str) -> Res<String> {
        unreachable!()
    }
    fn list_tabs(&self, _: &str) -> Res<Vec<TabInfo>> {
        unreachable!()
    }
    fn focus_tab(&self, _: &str, _: &str) -> Res<String> {
        unreachable!()
    }
    fn reopen_tab(&self, _: &str) -> Res<String> {
        unreachable!()
    }
    fn close_window(&self, _: &str) -> Res<String> {
        unreachable!()
    }
    fn snapshot(&self, _: &str) -> Res<PageSnap> {
        unreachable!()
    }
    fn read_text(&self, _: &str, _: usize) -> Res<String> {
        unreachable!()
    }
    fn click(&self, _: &str, _: &str) -> Res<String> {
        unreachable!()
    }
    fn hover(&self, _: &str, _: &str) -> Res<String> {
        unreachable!()
    }
    fn type_text(&self, _: &str, _: &str, _: &str, _: bool, _: bool) -> Res<String> {
        unreachable!()
    }
    fn find(&self, _: &str, _: &str) -> Res<String> {
        unreachable!()
    }
    fn wait(&self, _: &str, _: &str, _: bool, _: f64) -> Res<String> {
        unreachable!()
    }
    fn scroll(&self, _: &str, _: &str) -> Res<String> {
        unreachable!()
    }
    fn history(&self, _: &str, _: &str) -> Res<String> {
        unreachable!()
    }
    fn press(&self, _: &str, _: &str) -> Res<String> {
        unreachable!()
    }
}

pub struct Rig {
    pub bed: TestBed,
    pub os: Arc<FakeNative>,
    pub ax: Arc<FakeAx>,
    pub mac: MacPlatform,
}
impl Rig {
    pub fn new() -> Self {
        let bed = TestBed::new();
        let os = Arc::new(FakeNative {
            apps: Mutex::new(vec![(7, "Safari".into()), (8, "Notes".into()), (9, String::new())]),
            bundles: Mutex::default(),
            calls: Mutex::default(),
            posted: Mutex::default(),
            clipboard: Mutex::new("mine".into()),
            front_fn: Arc::default(),
            works: Mutex::new(true),
            grant: Mutex::new(Grant::Granted),
            refused: Mutex::default(),
            bundle: Mutex::default(),
            late: Mutex::default(),
            coming: Mutex::default(),
            audio: Mutex::default(),
        });
        let ax = Arc::new(FakeAx {
            trusted: Mutex::new(true),
            windows: Mutex::new(Ok(vec![])),
            calls: Mutex::default(),
        });
        let mac = MacPlatform::new(bed.core.clone(), Arc::new(NoPage), ax.clone(), os.clone());
        Self { bed, os, ax, mac }
    }
    /// The platform as other crates see it.
    pub fn p(&self) -> &dyn Platform {
        &self.mac
    }
    /// stdin of every process.
    pub fn scripts(&self) -> Vec<String> {
        self.bed.proc.ran.lock().iter().map(|c| String::from_utf8_lossy(&c.stdin).into_owned()).collect()
    }
}
