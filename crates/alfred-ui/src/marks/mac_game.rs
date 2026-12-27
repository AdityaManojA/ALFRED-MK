//! Looks whether a game fills a display. Window places need no permission, names are not read.
use std::cell::Cell;

use alfred_core::config::Config;
use egui::{Rect, pos2, vec2};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSScreen, NSWorkspace};
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGRect};
use objc2_core_graphics::{
    CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, CGWindowListOption, kCGWindowBounds,
    kCGWindowOwnerPID,
};
use objc2_foundation::{NSBundle, NSString, NSURL};

use super::game::Front;
use super::mac::Glass;
use super::mac_notch;

/// While a game is in front: how often it looks whether that still fills the display.
const GAME_S: f64 = 2.0;

thread_local! {
    /// Told by the marks, read by the capsule. Main thread only.
    static ON: Cell<bool> = const { Cell::new(false) };
}
pub(super) fn is_on() -> bool {
    ON.get()
}
/// True when it was different before.
pub(super) fn turn(on: bool) -> bool {
    ON.replace(on) != on
}

impl Glass {
    /// Seconds until it looks again, only while a game is in front.
    pub(super) fn sync_game(&mut self, now: f64, mtm: MainThreadMarker) -> Option<f64> {
        if now >= self.game_at + GAME_S {
            (self.game_near, self.game) = match self.pretend {
                Some(on) => (true, Some(on)),
                None => look(&self.core.config, &self.scene.screens, mtm),
            };
            self.game_at = now;
            self.scene.play(self.game.is_some());
            if turn(self.game.is_some()) {
                mac_notch::later();
            }
        }
        self.game_near.then_some(self.game_at + GAME_S - now)
    }
}

/// Whether a game is in front, and the display it fills. Without the setting nothing is looked at.
fn look(config: &Config, screens: &[Rect], mtm: MainThreadMarker) -> (bool, Option<Rect>) {
    if !config.flag("game_mode") {
        return (false, None);
    }
    let Some(app) = NSWorkspace::sharedWorkspace().frontmostApplication() else { return (false, None) };
    let name = app.localizedName().map(|n| n.to_string()).unwrap_or_default();
    let mut front = Front { name, category: category(app.bundleURL().as_deref()), windows: vec![] };
    if !front.is_game(&config.str("game_apps")) {
        return (false, None);
    }
    front.windows = windows(app.processIdentifier());
    let notches = NSScreen::screens(mtm).iter().map(|s| s.safeAreaInsets().top as f32).collect::<Vec<_>>();
    let screens: Vec<_> = screens.iter().copied().zip(notches).collect();
    (true, front.fills(&screens))
}
fn category(bundle: Option<&NSURL>) -> String {
    let value = bundle
        .and_then(NSBundle::bundleWithURL)
        .and_then(|b| b.objectForInfoDictionaryKey(&NSString::from_str("LSApplicationCategoryType")));
    value.and_then(|v| v.downcast::<NSString>().ok()).map(|s| s.to_string()).unwrap_or_default()
}
/// The windows of a process that are on the screen, in points of the desktop.
fn windows(pid: i32) -> Vec<Rect> {
    let which = CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let Some(list) = CGWindowListCopyWindowInfo(which, 0) else { return vec![] };
    // SAFETY: documented as an array of dictionaries with CFString keys.
    let list: CFRetained<CFArray<CFDictionary<CFString, CFType>>> =
        unsafe { CFRetained::cast_unchecked(list) };
    // SAFETY: constants of the system, valid for the life of the process.
    let (owner, bounds) = unsafe { (kCGWindowOwnerPID, kCGWindowBounds) };
    let place = |w: CFRetained<CFDictionary<CFString, CFType>>| {
        let of = w.get(owner)?.downcast_ref::<CFNumber>()?.as_i64()?;
        if of != i64::from(pid) {
            return None;
        }
        let (at, mut r) = (w.get(bounds)?, CGRect::default());
        // SAFETY: the dictionary is the system's own, and `r` lives through the call.
        let read = unsafe { CGRectMakeWithDictionaryRepresentation(at.downcast_ref(), &mut r) };
        let (min, size) = (pos2(r.origin.x as f32, r.origin.y as f32), (r.size.width, r.size.height));
        read.then(|| Rect::from_min_size(min, vec2(size.0 as f32, size.1 as f32)))
    };
    list.iter().filter_map(place).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_tells_what_is_a_game_and_where_windows_are() {
        let app = |path: &str| category(Some(&NSURL::fileURLWithPath(&NSString::from_str(path))));
        let game = |category| Front { category, ..Front::default() }.is_game("");
        assert!(!game(app("/System/Applications/Calculator.app")) && !game(app("/no/such.app")));
        // Not every Mac has it.
        if std::path::Path::new("/System/Applications/Chess.app").exists() {
            assert!(game(app("/System/Applications/Chess.app")));
        }
        assert_eq!(windows(-1), []);
        let all = NSWorkspace::sharedWorkspace().runningApplications();
        let found: Vec<Rect> = all.iter().flat_map(|a| windows(a.processIdentifier())).collect();
        assert!(found.iter().all(|r| r.is_finite() && !r.is_negative()));
        println!("{} windows", found.len());
    }
}
