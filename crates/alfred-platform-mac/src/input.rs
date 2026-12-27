//! Keys, mouse, paste and clipboard.
use std::sync::Arc;

use alfred_core::platform::Button;
use alfred_core::time::{TimerSlot, Timers};
use alfred_core::tool::Cancel;
use alfred_core::{AlfredError, Res, bail};
use objc2_core_graphics::CGEventFlags as Flags;
use parking_lot::Mutex;

use crate::MacPlatform;

/// One input event.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Act {
    Key { code: u16, down: bool, flags: Flags },
    Move { x: i32, y: i32 },
    Button { x: i32, y: i32, button: Button, down: bool, nth: i64 },
    Wheel { up: i32, left: i32 },
}

/// Pause after each event: apps drop events that come faster.
const PAUSE_S: f64 = 0.01;
/// The app reads the clipboard a moment after the keystroke; the old text comes back after that.
const RESTORE_S: f64 = 0.5;

/// Virtual key code, and whether the character needs shift.
// shortcut: ANSI positions, so letters move on AZERTY or Dvorak; use UCKeyTranslate if that matters.
fn key_code(name: &str) -> Option<(u16, bool)> {
    let plain = |code| Some((code, false));
    // A space, tab or return is also a key by itself, so no trim here.
    let name = name.to_lowercase();
    if let Some(i) = "!@#$^%+(&_*)}{\":|<?>~".find(name.as_str()).filter(|_| name.len() == 1) {
        let base = "123465=97-80][';\\,/.`".get(i..=i)?;
        return key_code(base).map(|(code, _)| (code, true));
    }
    plain(match name.as_str() {
        "a" => 0,
        "s" => 1,
        "d" => 2,
        "f" => 3,
        "h" => 4,
        "g" => 5,
        "z" => 6,
        "x" => 7,
        "c" => 8,
        "v" => 9,
        "b" => 11,
        "q" => 12,
        "w" => 13,
        "e" => 14,
        "r" => 15,
        "y" => 16,
        "t" => 17,
        "1" => 18,
        "2" => 19,
        "3" => 20,
        "4" => 21,
        "6" => 22,
        "5" => 23,
        "=" => 24,
        "9" => 25,
        "7" => 26,
        "-" => 27,
        "8" => 28,
        "0" => 29,
        "]" => 30,
        "o" => 31,
        "u" => 32,
        "[" => 33,
        "i" => 34,
        "p" => 35,
        "\r" | "\n" | "enter" | "return" => 36,
        "l" => 37,
        "j" => 38,
        "'" => 39,
        "k" => 40,
        ";" => 41,
        "\\" => 42,
        "," => 43,
        "/" => 44,
        "n" => 45,
        "m" => 46,
        "." => 47,
        "\t" | "tab" => 48,
        " " | "space" | "spacebar" => 49,
        "`" => 50,
        "\u{8}" | "backspace" => 51,
        "esc" | "escape" => 53,
        "mod" | "cmd" | "command" | "meta" | "super" | "win" => 55,
        "shift" | "shiftleft" => 56,
        "capslock" => 57,
        "alt" | "option" | "opt" | "altleft" | "optionleft" => 58,
        "ctrl" | "control" | "ctrlleft" => 59,
        "shiftright" => 60,
        "altright" | "optionright" => 61,
        "ctrlright" => 62,
        "fn" => 63,
        "volumeup" => 72,
        "volumedown" => 73,
        "volumemute" => 74,
        "f1" => 122,
        "f2" => 120,
        "f3" => 99,
        "f4" => 118,
        "f5" => 96,
        "f6" => 97,
        "f7" => 98,
        "f8" => 100,
        "f9" => 101,
        "f10" => 109,
        "f11" => 103,
        "f12" => 111,
        "f13" => 105,
        "f14" => 107,
        "f15" => 113,
        "f16" => 106,
        "f17" => 64,
        "f18" => 79,
        "f19" => 80,
        "f20" => 90,
        "help" => 114,
        "home" => 115,
        "pageup" | "pgup" | "page_up" | "page up" => 116,
        "delete" | "del" => 117, // forward delete, as in pyautogui
        "end" => 119,
        "pagedown" | "pgdn" | "page_down" | "page down" => 121,
        "left" => 123,
        "right" => 124,
        "down" => 125,
        "up" => 126,
        _ => return None,
    })
}

fn modifier(code: u16) -> Flags {
    match code {
        55 => Flags::MaskCommand,
        56 | 60 => Flags::MaskShift,
        58 | 61 => Flags::MaskAlternate,
        59 | 62 => Flags::MaskControl,
        63 => Flags::MaskSecondaryFn,
        _ => Flags::empty(),
    }
}

/// All keys down in order, then up in reverse.
fn strokes(keys: &[&str]) -> Res<Vec<Act>> {
    let mut codes = vec![];
    for key in keys {
        let Some((code, shift)) = key_code(key) else { bail!("I do not know the key {}.", key.trim()) };
        if shift && !codes.contains(&56) {
            codes.push(56);
        }
        codes.push(code);
    }
    let flags = |held: &[u16]| held.iter().fold(Flags::empty(), |all, c| all | modifier(*c));
    let down = (0..codes.len()).map(|i| Act::Key { code: codes[i], down: true, flags: flags(&codes[..=i]) });
    let up =
        (0..codes.len()).rev().map(|i| Act::Key { code: codes[i], down: false, flags: flags(&codes[..i]) });
    Ok(down.chain(up).collect())
}

/// Lines, at most ten in one event.
pub(crate) fn wheel(amount: i32, horizontal: bool) -> Vec<Act> {
    let mut left = amount;
    let mut acts = vec![];
    while left != 0 {
        let step = left.clamp(-10, 10);
        left -= step;
        acts.push(if horizontal {
            Act::Wheel { up: 0, left: step }
        } else {
            Act::Wheel { up: step, left: 0 }
        });
    }
    acts
}

/// What paste_text has put on the clipboard and what was there before.
pub(crate) struct Paste {
    pending: Arc<Mutex<Option<Borrowed>>>,
    timer: TimerSlot,
}
struct Borrowed {
    old: String,
    pasted: String,
}
impl Paste {
    pub(crate) fn new(timers: Arc<dyn Timers>) -> Self {
        Self { pending: Arc::default(), timer: TimerSlot::new(timers) }
    }
}

impl MacPlatform {
    /// macOS drops events of an app without the permission and reports nothing, so ask first.
    fn may_control(&self) -> Res<()> {
        if self.ax.trusted() { Ok(()) } else { Err(AlfredError::needs_user(self.ax.permission_hint())) }
    }

    pub(crate) fn post(&self, acts: &[Act]) -> Res<()> {
        self.may_control()?;
        self.core.may_send_input()?;
        for act in acts {
            if !self.os.post(act) {
                bail!("I could not control the keyboard or mouse.");
            }
            self.core.clock.wait(PAUSE_S, &Cancel::default());
        }
        Ok(())
    }

    pub(crate) fn hotkey(&self, keys: &[&str]) -> Res<()> {
        self.post(&strokes(keys)?)
    }

    pub(crate) fn click(&self, x: i32, y: i32, button: Button, count: u8) -> Res<()> {
        let mut acts = vec![Act::Move { x, y }];
        for nth in 1..=i64::from(count.max(1)) {
            acts.extend([true, false].map(|down| Act::Button { x, y, button, down, nth }));
        }
        self.post(&acts)
    }

    pub(crate) fn clipboard_set(&self, text: &str) -> Res<()> {
        if !self.os.set_clipboard(text) {
            bail!("I could not reach the clipboard.");
        }
        Ok(())
    }

    pub(crate) fn paste_text(&self, text: &str) -> Res<()> {
        self.may_control()?;
        self.core.may_send_input()?; // before the clipboard changes
        // Taken before the clipboard is read, or the restore could run in between and the first
        // paste would count as the user's text.
        let earlier = self.paste.pending.lock().take();
        let now = self.os.clipboard().unwrap_or_default();
        // A second paste within the delay must not take the first one for the user's text.
        let old = match earlier {
            Some(b) if b.pasted == now => b.old,
            _ => now.clone(),
        };
        if let Err(e) = self.clipboard_set(text) {
            // The timer of an earlier paste still has to bring the user's text back.
            *self.paste.pending.lock() = Some(Borrowed { old, pasted: now });
            return Err(e);
        }
        *self.paste.pending.lock() = Some(Borrowed { old, pasted: text.to_owned() });
        let sent = self.hotkey(&["mod", "v"]);
        let (pending, os) = (self.paste.pending.clone(), self.os.clone());
        self.paste.timer.arm(RESTORE_S, move || {
            let borrowed = pending.lock().take();
            // Something copied in the meantime stays.
            if let Some(b) = borrowed.filter(|b| os.clipboard().as_deref() == Some(&b.pasted)) {
                os.set_clipboard(&b.old);
            }
        });
        sent
    }
}

#[cfg(test)]
mod tests {
    use alfred_core::ErrorKind;

    use super::*;
    use crate::testing::Rig;

    fn key(code: u16, down: bool, flags: Flags) -> Act {
        Act::Key { code, down, flags }
    }

    #[test]
    fn hotkeys_hold_the_modifiers() {
        let r = Rig::new();
        r.p().hotkey(&["mod", "shift", "3"]).unwrap();
        let (cmd, both) = (Flags::MaskCommand, Flags::MaskCommand | Flags::MaskShift);
        let want = [
            key(55, true, cmd),
            key(56, true, both),
            key(20, true, both),
            key(20, false, both),
            key(56, false, cmd),
            key(55, false, Flags::empty()),
        ];
        assert_eq!(*r.os.posted.lock(), want);
    }

    #[test]
    fn single_keys() {
        let none = Flags::empty();
        assert_eq!(strokes(&["Enter"]).unwrap(), [key(36, true, none), key(36, false, none)]);
        for (shifted, base) in "!@#$^%+(&_*)}{\":|<?>~".chars().zip("123465=97-80][';\\,/.`".chars()) {
            let (code, _) = key_code(&base.to_string()).unwrap();
            assert_eq!(key_code(&shifted.to_string()), Some((code, true)), "{shifted}");
        }
        assert_eq!(strokes(&["?"]).unwrap()[1], key(44, true, Flags::MaskShift));
        for unknown in ["", "nosuchkey", "é", "!@"] {
            assert!(strokes(&["ctrl", unknown]).is_err(), "{unknown}");
        }
        let r = Rig::new();
        assert_eq!(r.p().press("hyper").unwrap_err().say, "I do not know the key hyper.");
        r.p().press("a").unwrap();
        assert_eq!(r.os.posted.lock().len(), 2);
    }

    #[test]
    fn mouse_events() {
        let r = Rig::new();
        r.p().click(3, 4, Button::Left, 2).unwrap();
        let b = |down, nth| Act::Button { x: 3, y: 4, button: Button::Left, down, nth };
        let want = [Act::Move { x: 3, y: 4 }, b(true, 1), b(false, 1), b(true, 2), b(false, 2)];
        assert_eq!(*r.os.posted.lock(), want);
        let steps: Vec<_> = [10, 10, 3].map(|up| Act::Wheel { up, left: 0 }).into();
        assert_eq!(wheel(23, false), steps);
        assert_eq!(wheel(-4, true), [Act::Wheel { up: 0, left: -4 }]);
        assert!(wheel(0, false).is_empty());
    }

    #[test]
    fn nothing_is_sent_while_the_box_to_type_in_has_the_keyboard() {
        let r = Rig::new();
        r.bed.core.ask_box.set(true);
        for e in [
            r.p().press("enter"),
            r.p().hotkey(&["mod", "a"]),
            r.p().paste_text("x"),
            r.p().click(1, 1, Button::Left, 1),
            r.p().scroll(3, false),
        ] {
            assert!(e.unwrap_err().say.contains("question box"));
        }
        assert!(r.os.posted.lock().is_empty());
        assert_eq!(r.p().clipboard_get().unwrap(), "mine");
        r.bed.core.ask_box.set(false);
        r.p().press("enter").unwrap();
    }

    #[test]
    fn without_the_permission_nothing_happens() {
        let r = Rig::new();
        *r.ax.trusted.lock() = false;
        for e in [r.p().press("a"), r.p().paste_text("x"), r.p().click(1, 1, Button::Right, 1)] {
            assert_eq!(e.unwrap_err().kind, ErrorKind::NeedsUser);
        }
        assert!(r.os.posted.lock().is_empty());
        assert_eq!(r.p().clipboard_get().unwrap(), "mine");
    }

    #[test]
    fn a_failed_paste_keeps_the_restore_of_the_one_before() {
        let r = Rig::new();
        r.p().paste_text("one").unwrap();
        *r.os.works.lock() = false;
        assert!(r.p().paste_text("two").is_err());
        *r.os.works.lock() = true;
        r.bed.time.advance(1.0);
        assert_eq!(r.p().clipboard_get().unwrap(), "mine");
    }

    #[test]
    fn paste_gives_the_clipboard_back() {
        let r = Rig::new();
        let clip = || r.p().clipboard_get().unwrap();
        r.p().paste_text("one").unwrap();
        assert_eq!(clip(), "one");
        r.bed.time.advance(0.2);
        r.p().paste_text("two").unwrap(); // before the first came back
        r.bed.time.advance(0.4);
        assert_eq!(clip(), "two");
        r.bed.time.advance(0.2);
        assert_eq!((clip().as_str(), r.bed.time.armed()), ("mine", 0));
        r.p().paste_text("three").unwrap();
        r.p().clipboard_set("copied by the user").unwrap();
        r.bed.time.advance(1.0);
        assert_eq!(clip(), "copied by the user");
        *r.os.works.lock() = false;
        assert_eq!(r.p().paste_text("x").unwrap_err().say, "I could not reach the clipboard.");
    }
}
