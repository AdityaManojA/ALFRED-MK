//! The operating system. Every method has a default that answers honestly "not here", so a
//! backend implements only what it can do. NullPlatform is the default set as it is.
use std::sync::Arc;

use crate::marks::{Bit, Spot};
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
/// What the user has to allow before Alfred can do something (macOS Privacy & Security).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Perm {
    Accessibility,
    Screen,
    Microphone,
    Camera,
    /// Apple Events to the browser Alfred drives.
    Browser,
    /// Apple Events to everything else; tested with System Events.
    Apps,
}
impl Perm {
    pub const ALL: [Perm; 6] =
        [Perm::Accessibility, Perm::Screen, Perm::Microphone, Perm::Camera, Perm::Browser, Perm::Apps];
    pub fn label(self) -> &'static str {
        match self {
            Perm::Accessibility => "Accessibility",
            Perm::Screen => "Screen Recording",
            Perm::Microphone => "Microphone",
            Perm::Camera => "Camera",
            Perm::Browser => "Automation of the browser",
            Perm::Apps => "Automation of other apps",
        }
    }
    /// Ends every refusal for this reason: by it Registry::call knows which row to open.
    pub fn fix(self) -> String {
        format!("See {} in my Permissions panel.", self.label())
    }
    pub fn refused_in(text: &str) -> Option<Perm> {
        Self::ALL.into_iter().find(|p| text.contains(&p.fix()))
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grant {
    Granted,
    NotAsked,
    /// Refused or switched off. Accessibility and Screen say this too when nobody was asked, and
    /// when the switch is on for an older build of Alfred: macOS does not tell these apart.
    Denied,
    /// macOS says yes, but it does not work.
    NotWorking,
    /// The other app is closed, so macOS does not say.
    Unknown,
}
impl Grant {
    pub fn is_missing(self) -> bool {
        matches!(self, Grant::Denied | Grant::NotWorking)
    }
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
    /// Whether a point of the desktop is on any display; true where that is not known.
    fn on_a_display(&self, x: f32, y: f32) -> bool {
        true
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
    /// Several players at once. Every one is tried; the last failure is returned.
    fn set_media_volumes(&self, volumes: &[(String, u8)]) -> Res<()> {
        let mut done = Ok(());
        for (app, percent) in volumes {
            if let Err(e) = self.set_media_volume(app, *percent) {
                done = Err(e);
            }
        }
        done
    }
    // ---- input ----
    fn clipboard_get(&self) -> Res<String> {
        no()
    }
    fn clipboard_set(&self, text: &str) -> Res<()> {
        no()
    }
    /// As clipboard_set, for a password. True when the clipboard history of the desktop was told to leave it out.
    fn clipboard_set_secret(&self, text: &str) -> Res<bool> {
        self.clipboard_set(text).map(|()| false)
    }
    /// Empties the clipboard if it still holds `text`.
    fn clipboard_clear(&self, text: &str) -> Res<()> {
        if self.clipboard_get()? == text { self.clipboard_set("") } else { Ok(()) }
    }
    /// Clipboard paste into the focused app; the old clipboard text comes back 0.5 s later.
    fn paste_text(&self, text: &str) -> Res<()> {
        no()
    }
    /// ["mod", "shift", "3"]; "mod" is cmd on macOS and ctrl elsewhere.
    fn hotkey(&self, keys: &[&str]) -> Res<()> {
        no()
    }
    /// The right Command key is down now and the left one is not.
    fn right_command(&self) -> bool {
        false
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
    /// The user asked the system for less motion. Quick, so also for the UI thread.
    fn reduce_motion(&self) -> bool {
        false
    }
    fn set_autostart(&self, enabled: bool) -> Res<()> {
        no()
    }
    fn autostart_enabled(&self) -> bool {
        false
    }
    fn set_app_icon(&self, png_path: &str) -> bool {
        false
    }
    /// Tests each one for real and asks the user nothing; empty where the system has none. May run a
    /// process, so not on the UI thread; nor the four below.
    fn permissions(&self) -> Vec<(Perm, Grant)> {
        vec![]
    }
    /// One of them, tested alone; for other apps those that `permission_settings` was opened for.
    fn permission(&self, which: Perm) -> Grant {
        self.permissions().into_iter().find(|r| r.0 == which).map_or(Grant::Unknown, |r| r.1)
    }
    /// Shows the system's own question, where it still has one. May wait for the answer.
    fn ask_permission(&self, which: Perm) -> Res<()> {
        no()
    }
    /// Forgets what the system holds about Alfred (and only him) for this one, then asks again.
    fn repair_permission(&self, which: Perm) -> Res<()> {
        no()
    }
    /// Opens the page of the system settings that has the switch.
    fn permission_settings(&self, which: Perm) -> Res<()> {
        no()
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
    /// The text that is on the screen now, with the numbers of the controls in it.
    pub screen: String,
    /// The beginning of what comes below the screen.
    pub below: String,
    /// How far the page is scrolled: "2 of 5" screens.
    pub at: String,
    /// The dialog or pop-up in front of the page; "" when there is none.
    pub front: String,
    /// The control that has the keyboard cursor.
    pub cursor: String,
    /// One line for each control: `[12] button "Add" (disabled) near "Milk"`. Those on the screen
    /// come first.
    pub controls: Vec<String>,
    /// How many of `controls` are on the screen.
    pub seen: usize,
    /// How many controls are not listed.
    pub rest: usize,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct TabInfo {
    /// Stays the same while the tab is open. Safari has no such number: there it is "window:place", and
    /// another tab has it once one before it is closed.
    pub id: String,
    pub title: String,
    pub url: String,
    /// The tab the user is looking at: the active one of the front window.
    pub active: bool,
}

/// Drives the front tab of the user's own browser (Python: platform/mac_page.py). `target` is
/// `[12]` (control 12 of the last snapshot; an error when that is another control by now), visible
/// text, or a CSS selector. Returned strings are short facts; those of an action also say what it
/// changed on the page, in the page's own words.
pub trait PageDriver: Send + Sync {
    fn pick_browser(&self, name: &str) -> Res<String>;
    fn goto(&self, app: &str, url: &str) -> Res<String>;
    fn new_tab(&self, app: &str) -> Res<String>;
    fn close_tab(&self, app: &str, query: &str) -> Res<String>;
    fn switch_tab(&self, app: &str, direction: &str) -> Res<String>;
    /// The open tabs of every window, front window first. Never starts the browser.
    fn list_tabs(&self, app: &str) -> Res<Vec<TabInfo>>;
    /// Brings forward the open tab whose title or address contains `query`. No match and several
    /// matches are errors that name the tabs; of several, the one in front is the one meant.
    fn focus_tab(&self, app: &str, query: &str) -> Res<String>;
    /// Brings forward exactly this one of `list_tabs`.
    #[allow(unused_variables)]
    fn show_tab(&self, app: &str, tab: &TabInfo) -> Res<String> {
        no()
    }
    fn reopen_tab(&self, app: &str) -> Res<String>;
    fn close_window(&self, app: &str) -> Res<String>;
    fn snapshot(&self, app: &str) -> Res<PageSnap>;
    /// One part of the page text, counted from 1.
    fn read_text(&self, app: &str, part: usize) -> Res<String>;
    fn click(&self, app: &str, target: &str) -> Res<String>;
    /// Puts the pointer on something, for menus and notes that show only then.
    fn hover(&self, app: &str, target: &str) -> Res<String>;
    /// target "" = the focused or first text field. In a list, text is the option to choose. `add`
    /// keeps what the field has. Password fields are refused (NeedsUser).
    fn type_text(&self, app: &str, target: &str, text: &str, submit: bool, add: bool) -> Res<String>;
    /// "up" | "down" (most of a screen) | "top" | "bottom"
    fn scroll(&self, app: &str, direction: &str) -> Res<String>;
    /// Scrolls to text on the page; the same text again goes to the next place that has it.
    fn find(&self, app: &str, text: &str) -> Res<String>;
    /// Waits until `text` is on the page (or `gone` from it); with no text, until the page changes.
    fn wait(&self, app: &str, text: &str, gone: bool, secs: f64) -> Res<String>;
    /// "back" | "forward" | "reload"
    fn history(&self, app: &str, how: &str) -> Res<String>;
    fn press(&self, app: &str, key: &str) -> Res<String>;
    /// Scrolls to `target` as click does and says where it is on the screen; `at` is empty when that
    /// is not certain. Starts nothing on the page.
    #[allow(unused_variables)]
    fn locate(&self, app: &str, target: &str) -> Res<Spot> {
        no()
    }
    /// All text and controls of the page, on the screen or not.
    #[allow(unused_variables)]
    fn bits(&self, app: &str) -> Res<Vec<Bit>> {
        no()
    }
    /// Where these of the last `bits` are, as one place; `words` narrows a text to them. `scroll` brings
    /// the first one into view when none can be seen.
    #[allow(unused_variables)]
    fn place(&self, app: &str, of: &[usize], words: &str, scroll: bool) -> Res<Spot> {
        no()
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct AxSnap {
    /// Which look this was: see `AxDriver::current`.
    pub id: u64,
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
    /// Whether the numbers still are those of snapshot `id`: all callers share the last one.
    #[allow(unused_variables)]
    fn current(&self, id: u64) -> bool {
        true
    }
    /// The number of the only control of the last snapshot that is called `words`, and nothing more:
    /// "Save" is not "Don't Save".
    #[allow(unused_variables)]
    fn named(&self, words: &str) -> Res<usize> {
        no()
    }
    /// Reads the field back: an error when it does not hold `text` afterwards. Keys are sent only while
    /// the app of the last snapshot is in front.
    fn set_text(&self, n: usize, text: &str, submit: bool) -> Res<String>;
    fn key(&self, combo: &str) -> Res<String>;
    /// path "File > New Window"
    fn menu(&self, app: &str, path: &str) -> Res<String>;
    fn list_windows(&self) -> Res<Vec<WindowInfo>>;
    fn move_window(&self, id: &str, x: i32, y: i32, w: i32, h: i32) -> Res<()>;
    fn set_window_state(&self, id: &str, state: WinState) -> Res<()>;
    /// Element `n`, when it can be seen; `at` is empty when something lies over it. Its name never holds what the user typed.
    #[allow(unused_variables)]
    fn spot(&self, n: usize) -> Option<Spot> {
        None
    }
    /// All text and controls of the front window, and the names of the menus. `page`: also what is inside
    /// web pages. Leaves the numbers of the last snapshot alone.
    #[allow(unused_variables)]
    fn bits(&self, app: &str, page: bool) -> Res<Vec<Bit>> {
        no()
    }
    /// Where these of the last `bits` are, as one place; `at` is empty when all are out of view or covered.
    fn place(&self, _of: &[usize]) -> Res<Spot> {
        no()
    }
    /// The items one level inside the menus of `app` that fit `words` best, each at its menu's name.
    #[allow(unused_variables)]
    fn menu_items(&self, app: &str, words: &str) -> Res<Vec<Spot>> {
        no()
    }
}
