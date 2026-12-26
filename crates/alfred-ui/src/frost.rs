//! The blur behind the window, and the grey tints over it.
use alfred_ui_kit::theme;
use egui::Color32;
use raw_window_handle::HasWindowHandle;

/// (colour, alpha over the blur). Without the blur the colour is solid.
pub(crate) const CENTRAL: (Color32, f32) = (theme::BG, 0.45);
pub(crate) const HEADER: (Color32, f32) = (theme::BG, 0.25);
pub(crate) const FOOTER: (Color32, f32) = (theme::BG, 0.25);
pub(crate) const INPUT: (Color32, f32) = (theme::PANEL2, 0.55);

pub(crate) struct Frost {
    on: bool,
    /// Passes that still have to set the blur: the OS drops it when the window is shown, which
    /// happens after the pass that asked for it.
    due: u8,
}
impl Default for Frost {
    fn default() -> Self {
        Self { on: false, due: 2 }
    }
}
impl Frost {
    pub(crate) fn fill(&self, (colour, alpha): (Color32, f32)) -> Color32 {
        theme::tint(colour, alpha, self.on)
    }
    pub(crate) fn again(&mut self) {
        self.due = 2;
    }
    /// Once per drawn pass. `set` blurs or clears and says whether that worked. True while
    /// another pass is needed.
    pub(crate) fn apply(&mut self, enabled: bool, set: impl FnOnce(bool) -> bool) -> bool {
        if self.due == 0 {
            return false;
        }
        self.due -= 1;
        if enabled || self.on {
            let ok = set(enabled);
            if enabled && !ok && self.due == 0 {
                log::warn!("the window blur failed; using the solid background");
            }
            self.on = enabled && ok;
        }
        true
    }
}

/// The native call for this OS.
pub(crate) fn native(window: &impl HasWindowHandle, enabled: bool) -> bool {
    #[cfg(target_os = "macos")]
    {
        use raw_window_handle::RawWindowHandle::AppKit;
        match window.window_handle().map(|h| h.as_raw()) {
            Ok(AppKit(h)) => crate::mac::blur(h.ns_view, enabled),
            _ => false,
        }
    }
    #[cfg(windows)]
    {
        if enabled {
            window_vibrancy::apply_acrylic(window, Some((11, 11, 11, 115))).is_ok()
        } else {
            window_vibrancy::clear_acrylic(window).is_ok()
        }
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (window, enabled);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tints_over_the_blur_and_solid_without_it() {
        let mut f = Frost::default();
        assert_eq!(f.fill(CENTRAL), theme::BG);
        assert!(f.apply(true, |on| on));
        assert_eq!([CENTRAL, HEADER, FOOTER, INPUT].map(|t| t.1), [0.45, 0.25, 0.25, 0.55]);
        assert_eq!(f.fill(CENTRAL).a(), 115);
        assert_eq!(f.fill(INPUT).a(), 140);
        assert!(f.apply(true, |_| false)); // the OS refuses: solid
        assert!(!f.on && f.fill(INPUT) == theme::PANEL2);
    }

    #[test]
    fn applied_twice_after_a_show_and_then_left_alone() {
        let mut f = Frost::default();
        let mut calls = vec![];
        for _ in 0..4 {
            f.apply(true, |on| {
                calls.push(on);
                true
            });
        }
        f.again(); // ui_frosted off: the blur is removed once, then nothing is left to remove
        for _ in 0..4 {
            f.apply(false, |on| {
                calls.push(on);
                true
            });
        }
        assert_eq!(calls, [true, true, false]);
        assert!(!f.on);
    }
}
