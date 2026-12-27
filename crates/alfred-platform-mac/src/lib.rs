//! The macOS Platform. Logic sits in apps, sound, input and system; every system call sits in
//! native, behind a trait the tests replace.
#![cfg(target_os = "macos")]
mod apps;
mod input;
mod native;
mod permissions;
mod sound;
mod system;
#[cfg(test)]
mod testing;

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use alfred_core::platform::*;
use alfred_core::proc::{Cmd, Proc};
use alfred_core::{AlfredError, Core, Res, bail};
use parking_lot::Mutex;

use native::Native;

pub fn platform(core: &Arc<Core>, page: Arc<dyn PageDriver>, ax: Arc<dyn AxDriver>) -> Arc<dyn Platform> {
    Arc::new(MacPlatform::new(core.clone(), page, ax, Arc::new(native::Mac)))
}

struct MacPlatform {
    core: Arc<Core>,
    page: Arc<dyn PageDriver>,
    ax: Arc<dyn AxDriver>,
    os: Arc<dyn Native>,
    paste: input::Paste,
    /// A picture of the screen was not blank once, so the later tests need none.
    seen: AtomicBool,
    /// Held while such a picture is taken.
    looking: Mutex<()>,
    /// The apps that the page of System Settings was opened for.
    on_page: Mutex<Vec<&'static str>>,
}

impl MacPlatform {
    fn new(core: Arc<Core>, page: Arc<dyn PageDriver>, ax: Arc<dyn AxDriver>, os: Arc<dyn Native>) -> Self {
        let paste = input::Paste::new(core.timers.clone());
        let (looking, on_page) = Default::default();
        Self { core, page, ax, os, paste, seen: AtomicBool::new(false), looking, on_page }
    }
    fn proc(&self) -> &(dyn Proc + 'static) {
        &*self.core.proc
    }
    /// Runs a program and gives its output; a failure is the sentence `fail`.
    fn run(&self, argv: &[&str], fail: &str) -> Res<String> {
        let r = self.proc().run(&Cmd::new(argv));
        if !r.ok() {
            bail!("{fail}");
        }
        Ok(r.text())
    }
    /// AppleScript with its values as argv, never inside the script.
    fn osa(&self, script: &str, args: &[&str], fail: &str) -> Res<String> {
        let r = self.proc().osascript(script, args, 10.0);
        if r.ok() {
            return Ok(r.text().trim().to_owned());
        }
        if r.err.contains("-1743") || r.err.to_lowercase().contains("not allowed") {
            let say = format!("macOS has not allowed me to control that. {}", Perm::Apps.fix());
            return Err(AlfredError::needs_user(say));
        }
        bail!("{fail}")
    }
}

/// `MacPlatform::x(self, ..)` is the inherent method in the module, not this trait method.
impl Platform for MacPlatform {
    fn name(&self) -> &'static str {
        "mac"
    }
    fn frontmost(&self) -> (String, String) {
        self.os.front().map(|(pid, name)| (name, self.os.title(pid))).unwrap_or_default()
    }
    fn on_frontmost_changed(&self, f: FrontFn) -> Guarded {
        self.os.watch_front(f)
    }
    fn open_app(&self, name: &str) -> Res<String> {
        MacPlatform::open_app(self, name)
    }
    fn open_url(&self, url: &str, browser: &str) -> Res<()> {
        MacPlatform::open_url(self, url, browser)
    }
    fn open_path(&self, path: &str) -> Res<()> {
        self.launch(&["open"], path)
    }
    fn reveal(&self, path: &str) -> Res<()> {
        self.launch(&["open", "-R"], path)
    }
    fn default_browser(&self) -> String {
        self.os.default_browser().map(|p| apps::stem(&p)).unwrap_or_default()
    }
    fn running_apps(&self) -> Vec<String> {
        self.os.apps().into_iter().map(|(_, name)| name).filter(|n| !n.is_empty()).collect()
    }
    fn quit_app(&self, name: &str) -> Res<()> {
        MacPlatform::quit_app(self, name)
    }
    fn kill_process(&self, pid: i32) -> Res<()> {
        MacPlatform::kill_process(self, pid)
    }
    /// True without the permission too: the driver then says which permission is missing.
    fn can_move_windows(&self) -> bool {
        true
    }
    fn windows(&self) -> Vec<WindowInfo> {
        self.ax.list_windows().unwrap_or_default()
    }
    fn move_window(&self, id: &str, x: i32, y: i32, w: i32, h: i32) -> Res<()> {
        self.ax.move_window(id, x, y, w, h)
    }
    fn window_state(&self, id: &str, state: WinState) -> Res<()> {
        self.ax.set_window_state(id, state)
    }
    fn focus_window(&self, title: &str) -> bool {
        MacPlatform::focus_window(self, title)
    }
    fn screen_size(&self) -> (i32, i32) {
        self.os.screen_size()
    }
    fn on_a_display(&self, x: f32, y: f32) -> bool {
        self.os.on_a_display(x, y)
    }
    fn get_volume(&self) -> Option<u8> {
        MacPlatform::get_volume(self)
    }
    fn set_volume(&self, percent: u8) -> Res<()> {
        MacPlatform::set_volume(self, percent)
    }
    fn set_output_muted(&self, muted: bool) -> Res<()> {
        MacPlatform::set_output_muted(self, muted)
    }
    fn mic_muted(&self) -> Option<bool> {
        MacPlatform::mic_muted(self)
    }
    fn media_volumes(&self) -> Vec<(String, u8)> {
        MacPlatform::media_volumes(self)
    }
    fn set_media_volume(&self, app: &str, percent: u8) -> Res<()> {
        MacPlatform::set_media_volume(self, app, percent)
    }
    fn clipboard_get(&self) -> Res<String> {
        Ok(self.os.clipboard().unwrap_or_default())
    }
    fn clipboard_set(&self, text: &str) -> Res<()> {
        MacPlatform::clipboard_set(self, text)
    }
    fn paste_text(&self, text: &str) -> Res<()> {
        MacPlatform::paste_text(self, text)
    }
    fn hotkey(&self, keys: &[&str]) -> Res<()> {
        MacPlatform::hotkey(self, keys)
    }
    fn right_command(&self) -> bool {
        use objc2_core_graphics::{CGEventSource, CGEventSourceStateID};
        let held = CGEventSource::flags_state(CGEventSourceStateID::CombinedSessionState).0;
        held & 0x18 == 0x10 // IOKit's bits for the right (0x10) and the left (0x08) Command key
    }
    fn press(&self, key: &str) -> Res<()> {
        MacPlatform::hotkey(self, &[key])
    }
    fn click(&self, x: i32, y: i32, button: Button, count: u8) -> Res<()> {
        MacPlatform::click(self, x, y, button, count)
    }
    fn move_mouse(&self, x: i32, y: i32) -> Res<()> {
        self.post(&[input::Act::Move { x, y }])
    }
    fn scroll(&self, amount: i32, horizontal: bool) -> Res<()> {
        self.post(&input::wheel(amount, horizontal))
    }
    fn power(&self, action: Power) -> Res<()> {
        MacPlatform::power(self, action)
    }
    fn toggle(&self, what: Toggle) -> Res<bool> {
        MacPlatform::toggle(self, what)
    }
    fn brightness(&self, delta: i32) -> Res<()> {
        MacPlatform::brightness(self, delta)
    }
    fn set_wallpaper(&self, path: &str) -> Res<()> {
        MacPlatform::set_wallpaper(self, path)
    }
    fn notify(&self, title: &str, text: &str) -> Res<()> {
        MacPlatform::notify(self, title, text)
    }
    fn trash(&self, path: &str) -> Res<()> {
        MacPlatform::trash(self, path)
    }
    fn set_autostart(&self, enabled: bool) -> Res<()> {
        let job = std::env::var("XPC_SERVICE_NAME").unwrap_or_default();
        MacPlatform::set_autostart(self, enabled, &job)
    }
    fn autostart_enabled(&self) -> bool {
        self.agent().is_file()
    }
    fn set_app_icon(&self, png_path: &str) -> bool {
        self.os.set_app_icon(png_path)
    }
    fn permissions(&self) -> Vec<(Perm, Grant)> {
        Perm::ALL.map(|p| (p, self.grant(p))).into()
    }
    fn permission(&self, which: Perm) -> Grant {
        self.grant_on_page(which)
    }
    fn reduce_motion(&self) -> bool {
        objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
    }
    fn ask_permission(&self, which: Perm) -> Res<()> {
        MacPlatform::ask_permission(self, which)
    }
    fn repair_permission(&self, which: Perm) -> Res<()> {
        MacPlatform::repair_permission(self, which)
    }
    fn permission_settings(&self, which: Perm) -> Res<()> {
        MacPlatform::permission_settings(self, which)
    }
    fn page(&self) -> Option<Arc<dyn PageDriver>> {
        Some(self.page.clone())
    }
    fn ax(&self) -> Option<Arc<dyn AxDriver>> {
        Some(self.ax.clone())
    }
}
