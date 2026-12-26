//! The operating system. Every method has a default that answers honestly "not here", so a
//! backend implements only what it can do. NullPlatform is the default set as it is.
use std::sync::Arc;

use crate::{AlfredError, Res};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct WindowInfo {
    pub id: String,
    pub app: String,
    pub title: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WinState {
    Minimize,
    Maximize,
    Restore,
    Close,
    Fullscreen,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    Lock,
    SleepDisplay,
    Restart,
    Shutdown,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toggle {
    Wifi,
    DarkMode,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Permissions {
    pub accessibility: bool,
    pub automation: bool,
    pub microphone: bool,
    pub camera: bool,
    pub screen: bool,
}

/// Called with (app name, window title), on any thread.
pub type FrontFn = Arc<dyn Fn(&str, &str) + Send + Sync>;
/// Undoes a registration when dropped.
#[must_use]
pub struct Guarded {
    pub undo: Option<Box<dyn FnOnce() + Send + Sync>>,
}
impl Drop for Guarded {
    fn drop(&mut self) {
        if let Some(f) = self.undo.take() {
            f()
        }
    }
}

fn no<T>() -> Res<T> {
    Err(AlfredError::unsupported())
}

#[allow(unused_variables)]
pub trait Platform: Send + Sync {
    fn name(&self) -> &'static str; // "mac" | "windows" | "linux" | "null" | "fake"
    // ---- apps and windows ----
    /// ("", "") when unknown.
    fn frontmost(&self) -> (String, String) {
        Default::default()
    }
    /// Push notifications, never a poll. An empty Guarded where the OS has none.
    fn on_frontmost_changed(&self, f: FrontFn) -> Guarded {
        Guarded { undo: None }
    }
    /// Returns the name actually opened.
    fn open_app(&self, name: &str) -> Res<String> {
        no()
    }
    /// Only a real scheme passes; file: and bare paths are refused. browser "" = the default.
    fn open_url(&self, url: &str, browser: &str) -> Res<()> {
        no()
    }
    fn open_path(&self, path: &str) -> Res<()> {
        no()
    }
    fn reveal(&self, path: &str) -> Res<()> {
        no()
    }
    fn default_browser(&self) -> String {
        String::new()
    }
    fn running_apps(&self) -> Vec<String> {
        vec![]
    }
    fn quit_app(&self, name: &str) -> Res<()> {
        no()
    }
    /// Refuses pid <= 1 and Alfred himself.
    fn kill_process(&self, pid: i32) -> Res<()> {
        no()
    }
    fn can_move_windows(&self) -> bool {
        false
    }
    fn windows(&self) -> Vec<WindowInfo> {
        vec![]
    }
    fn move_window(&self, id: &str, x: i32, y: i32, w: i32, h: i32) -> Res<()> {
        no()
    }
    fn window_state(&self, id: &str, state: WinState) -> Res<()> {
        no()
    }
    fn focus_window(&self, title: &str) -> bool {
        false
    }
    /// Main screen in points; (0, 0) without a display.
    fn screen_size(&self) -> (i32, i32) {
        (0, 0)
    }
    // ---- sound ----
    fn get_volume(&self) -> Option<u8> {
        None
    }
    fn set_volume(&self, percent: u8) -> Res<()> {
        no()
    }
    fn set_output_muted(&self, muted: bool) -> Res<()> {
        no()
    }
    /// OS input mute, without a process.
    fn mic_muted(&self) -> Option<bool> {
        None
    }
    /// Running players only: [("Spotify", 80)].
    fn media_volumes(&self) -> Vec<(String, u8)> {
        vec![]
    }
    fn set_media_volume(&self, app: &str, percent: u8) -> Res<()> {
        no()
    }
    // ---- input ----
    fn clipboard_get(&self) -> Res<String> {
        no()
    }
    fn clipboard_set(&self, text: &str) -> Res<()> {
        no()
    }
    /// Clipboard paste into the focused app; the old clipboard text comes back 0.5 s later.
    fn paste_text(&self, text: &str) -> Res<()> {
        no()
    }
    /// ["mod", "shift", "3"]; "mod" is cmd on macOS and ctrl elsewhere.
    fn hotkey(&self, keys: &[&str]) -> Res<()> {
        no()
    }
    fn press(&self, key: &str) -> Res<()> {
        no()
    }
    fn click(&self, x: i32, y: i32, button: Button, count: u8) -> Res<()> {
        no()
    }
    fn move_mouse(&self, x: i32, y: i32) -> Res<()> {
        no()
    }
    /// Positive scrolls up (or left).
    fn scroll(&self, amount: i32, horizontal: bool) -> Res<()> {
        no()
    }
    // ---- system ----
    fn power(&self, action: Power) -> Res<()> {
        no()
    }
    /// The new state.
    fn toggle(&self, what: Toggle) -> Res<bool> {
        no()
    }
    fn brightness(&self, delta: i32) -> Res<()> {
        no()
    }
    fn set_wallpaper(&self, path: &str) -> Res<()> {
        no()
    }
    fn notify(&self, title: &str, text: &str) -> Res<()> {
        no()
    }
    fn trash(&self, path: &str) -> Res<()> {
        no()
    }
    // ---- app integration ----
    fn set_autostart(&self, enabled: bool) -> Res<()> {
        no()
    }
    fn autostart_enabled(&self) -> bool {
        false
    }
    fn set_app_icon(&self, png_path: &str) -> bool {
        false
    }
    /// Asks nothing. accessibility and screen: granted; the others: not refused.
    fn permissions(&self) -> Permissions {
        Permissions { accessibility: false, automation: false, microphone: true, camera: true, screen: true }
    }
    // ---- macOS automation drivers ----
    fn page(&self) -> Option<Arc<dyn PageDriver>> {
        None
    }
    fn ax(&self) -> Option<Arc<dyn AxDriver>> {
        None
    }
}

pub struct NullPlatform;
impl Platform for NullPlatform {
    fn name(&self) -> &'static str {
        "null"
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PageSnap {
    pub url: String,
    pub title: String,
    /// Part 1 of the page text; `read_text` gives the others.
    pub text: String,
    /// How many parts the page text has.
    pub parts: usize,
    pub controls: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct TabInfo {
    pub title: String,
    pub url: String,
    /// The tab the user is looking at: the active one of the front window.
    pub active: bool,
}

/// Drives the front tab of the user's own browser (Python: platform/mac_page.py). `target` is a
/// snapshot number, a CSS selector or visible text. Returned strings are short facts.
pub trait PageDriver: Send + Sync {
    fn pick_browser(&self, name: &str) -> Res<String>;
    fn goto(&self, app: &str, url: &str) -> Res<String>;
    fn new_tab(&self, app: &str) -> Res<String>;
    fn close_tab(&self, app: &str, query: &str) -> Res<String>;
    fn switch_tab(&self, app: &str, direction: &str) -> Res<String>;
    /// The open tabs of every window, front window first. Never starts the browser.
    fn list_tabs(&self, app: &str) -> Res<Vec<TabInfo>>;
    /// Brings forward the open tab whose title or address contains `query`. The error names the
    /// open tabs.
    fn focus_tab(&self, app: &str, query: &str) -> Res<String>;
    fn reopen_tab(&self, app: &str) -> Res<String>;
    fn close_window(&self, app: &str) -> Res<String>;
    fn snapshot(&self, app: &str) -> Res<PageSnap>;
    /// One part of the page text, counted from 1.
    fn read_text(&self, app: &str, part: usize) -> Res<String>;
    fn click(&self, app: &str, target: &str) -> Res<String>;
    /// target "" = the focused or first text field. Password fields are refused (NeedsUser).
    fn type_text(&self, app: &str, target: &str, text: &str, submit: bool) -> Res<String>;
    fn scroll(&self, app: &str, direction: &str) -> Res<String>;
    /// "back" | "forward" | "reload"
    fn history(&self, app: &str, how: &str) -> Res<String>;
    fn press(&self, app: &str, key: &str) -> Res<String>;
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct AxSnap {
    pub app: String,
    pub window: String,
    pub elements: Vec<String>,
}

/// Drives native apps through the Accessibility API (Python: platform/mac_ax.py). `n` is a
/// number from the last snapshot.
pub trait AxDriver: Send + Sync {
    fn trusted(&self) -> bool;
    fn permission_hint(&self) -> &'static str;
    fn open_app(&self, name: &str) -> Res<String>;
    fn snapshot(&self, app: &str) -> Res<AxSnap>;
    fn press(&self, n: usize) -> Res<String>;
    fn set_text(&self, n: usize, text: &str, submit: bool) -> Res<String>;
    fn key(&self, combo: &str) -> Res<String>;
    /// path "File > New Window"
    fn menu(&self, app: &str, path: &str) -> Res<String>;
    fn list_windows(&self) -> Res<Vec<WindowInfo>>;
    fn move_window(&self, id: &str, x: i32, y: i32, w: i32, h: i32) -> Res<()>;
    fn set_window_state(&self, id: &str, state: WinState) -> Res<()>;
}
