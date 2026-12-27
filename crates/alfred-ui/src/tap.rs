//! Shortcuts with the right Command key. The usual registration cannot tell it from the left one, so these
//! come from an event tap, which macOS allows only with Accessibility. It exists once one is wanted.
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use alfred_core::keys::KEYS;
use alfred_core::platform::Perm;
use alfred_core::time::Workers;
use alfred_core::{AlfredError, Res, user};
use global_hotkey::hotkey::{Code, Modifiers};
use objc2_application_services::AXIsProcessTrusted;
use objc2_core_foundation::{CFMachPort, CFRetained, CFRunLoop, kCFRunLoopCommonModes};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
    CGEventTapProxy, CGEventType,
};
use parking_lot::Mutex;

use crate::hotkey::{Combo, Shared};

/// IOKit's bits for the two Command keys.
const LEFT: u64 = 0x08;
const RIGHT: u64 = 0x10;

/// The virtual key code.
pub(crate) fn code(combo: &Combo) -> Option<u16> {
    let name = match combo.key.key {
        Code::ArrowUp => "up".to_owned(),
        Code::ArrowDown => "down".to_owned(),
        Code::ArrowLeft => "left".to_owned(),
        Code::ArrowRight => "right".to_owned(),
        other => other.to_string().trim_start_matches("Key").trim_start_matches("Digit").to_lowercase(),
    };
    KEYS.iter().find(|k| k.0 == name).map(|k| k.1)
}

#[derive(Debug, PartialEq)]
enum Answer {
    /// Not ours: the app in front gets it.
    Pass,
    /// Nobody gets it. (id, down) is to be told.
    Take(Option<(u32, bool)>),
}
#[derive(Default)]
struct Keys {
    /// (id, key code, Ctrl/Alt/Shift that must be down)
    wanted: Vec<(u32, u16, CGEventFlags)>,
    /// The one that is down: its repeats and its release are ours too.
    held: Option<(u32, u16)>,
}
impl Keys {
    fn key(&mut self, down: bool, code: u16, flags: CGEventFlags) -> Answer {
        if let Some((id, _)) = self.held.filter(|h| h.1 == code) {
            if down {
                return Answer::Take(None);
            }
            self.held = None;
            return Answer::Take(Some((id, false)));
        }
        let others =
            flags & (CGEventFlags::MaskControl | CGEventFlags::MaskAlternate | CGEventFlags::MaskShift);
        let right = flags.0 & (LEFT | RIGHT) == RIGHT;
        let hit = self.wanted.iter().find(|w| down && right && w.1 == code && w.2 == others);
        let Some(&(id, ..)) = hit else { return Answer::Pass };
        self.held = Some((id, code));
        Answer::Take(Some((id, true)))
    }
}

/// A tap at work on a thread of its own. Dropping it ends both.
struct Live {
    port: CFRetained<CFMachPort>,
    run_loop: CFRetained<CFRunLoop>,
}
// SAFETY: a Mach port may be switched and invalidated, and a run loop stopped, from any thread.
unsafe impl Send for Live {}
impl Drop for Live {
    fn drop(&mut self) {
        CGEvent::tap_enable(&self.port, false);
        self.port.invalidate(); // before the stop: a loop that has not begun finds nothing to do
        self.run_loop.stop();
    }
}

struct Tap {
    keys: Mutex<Keys>,
    shared: Arc<Shared>,
    /// Only while a shortcut wants it: no key press comes here for nothing.
    live: Mutex<Option<Live>>,
}

unsafe extern "C-unwind" fn on_key(
    _proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    tap: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: serve() passes its Tap and keeps it until no call can come; the event lives for this call.
    let (tap, e) = unsafe { (&*tap.cast::<Tap>(), event.as_ref()) };
    if kind == CGEventType::TapDisabledByTimeout || kind == CGEventType::TapDisabledByUserInput {
        if let Some(live) = &*tap.live.lock() {
            CGEvent::tap_enable(&live.port, true);
        }
        return event.as_ptr();
    }
    let code = CGEvent::integer_value_field(Some(e), CGEventField::KeyboardEventKeycode) as u16;
    let answer = tap.keys.lock().key(kind == CGEventType::KeyDown, code, CGEvent::flags(Some(e)));
    match answer {
        Answer::Pass => event.as_ptr(),
        Answer::Take(what) => {
            if let Some((id, down)) = what {
                tap.shared.event(id, down);
            }
            std::ptr::null_mut()
        }
    }
}

/// Its own thread: a busy window must never hold up the user's typing. Returns when the Live is dropped.
fn serve(tap: Arc<Tap>, tell: mpsc::Sender<Option<Live>>) {
    let mask = (1u64 << CGEventType::KeyDown.0) | (1u64 << CGEventType::KeyUp.0);
    // SAFETY: the callback has the right shape, and `tap` outlives the run loop that calls it.
    let port = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::SessionEventTap,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            mask,
            Some(on_key),
            Arc::as_ptr(&tap).cast_mut().cast::<c_void>(),
        )
    };
    let source = port.as_ref().and_then(|p| CFMachPort::new_run_loop_source(None, Some(p), 0));
    let (Some(port), Some(source), Some(run_loop)) = (port, source, CFRunLoop::current()) else {
        let _ = tell.send(None);
        return;
    };
    // SAFETY: a constant of CoreFoundation.
    run_loop.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
    // When nobody waits any more, the Live comes back in the error and ends here.
    let _ = tell.send(Some(Live { port: port.clone(), run_loop }));
    CFRunLoop::run();
    port.invalidate(); // whatever ended the loop: no call may come after `tap` is gone
}

pub(crate) struct RightKeys {
    workers: Arc<dyn Workers>,
    tap: Arc<Tap>,
}
impl RightKeys {
    pub(crate) fn new(workers: Arc<dyn Workers>, shared: Arc<Shared>) -> Self {
        Self { workers, tap: Arc::new(Tap { keys: Mutex::default(), shared, live: Mutex::default() }) }
    }
    /// A tap that works, or why there is none.
    fn ready(&self) -> Res<()> {
        // Asked first: creating a tap without the permission could make macOS put up a question.
        // SAFETY: takes nothing.
        if !unsafe { AXIsProcessTrusted() } {
            *self.tap.live.lock() = None;
            let say = format!(
                "Shortcuts with the right Command key need a permission. {}",
                Perm::Accessibility.fix()
            );
            return Err(AlfredError::needs_user(say));
        }
        if self.tap.live.lock().is_some() {
            return Ok(());
        }
        let (tell, told) = mpsc::channel();
        let tap = self.tap.clone();
        self.workers.spawn("right-command", Box::new(move || serve(tap, tell)));
        let live = told.recv_timeout(Duration::from_secs(1)).ok().flatten();
        let live = live.filter(|l| CGEvent::tap_is_enabled(&l.port));
        *self.tap.live.lock() =
            Some(live.ok_or_else(|| user!("macOS did not let me watch the right Command key."))?);
        Ok(())
    }
    pub(crate) fn register(&self, combo: Combo) -> Res<()> {
        let code =
            code(&combo).ok_or_else(|| user!("That key cannot be used with the right Command key."))?;
        self.ready()?;
        let mods = combo.key.mods;
        let mut flags = CGEventFlags(0);
        for (held, flag) in [
            (Modifiers::CONTROL, CGEventFlags::MaskControl),
            (Modifiers::ALT, CGEventFlags::MaskAlternate),
            (Modifiers::SHIFT, CGEventFlags::MaskShift),
        ] {
            if mods.contains(held) {
                flags |= flag;
            }
        }
        self.tap.keys.lock().wanted.push((combo.id(), code, flags));
        Ok(())
    }
    pub(crate) fn unregister(&self, combo: Combo) {
        let mut keys = self.tap.keys.lock();
        keys.wanted.retain(|w| w.0 != combo.id());
        keys.held = None;
        let idle = keys.wanted.is_empty();
        drop(keys);
        if idle {
            *self.tap.live.lock() = None;
        }
    }
    /// A new tap for the old one, which may be dead without saying so once Accessibility was switched off
    /// and on. False when there can be none.
    pub(crate) fn refresh(&self) -> bool {
        if self.tap.keys.lock().wanted.is_empty() {
            return true;
        }
        *self.tap.live.lock() = None;
        self.ready().is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_right_command_key_counts() {
        const DOWN: u16 = 0x7d;
        let command = CGEventFlags::MaskCommand.0 | CGEventFlags::MaskNumericPad.0;
        let (left, right) = (CGEventFlags(command | LEFT), CGEventFlags(command | RIGHT));
        let both = CGEventFlags(command | LEFT | RIGHT);
        let shifted = CGEventFlags(right.0 | CGEventFlags::MaskShift.0);
        let mut k = Keys { wanted: vec![(7, DOWN, CGEventFlags(0))], held: None };
        for flags in [left, both, shifted, CGEventFlags(command), CGEventFlags(0)] {
            assert_eq!(k.key(true, DOWN, flags), Answer::Pass, "{flags:?}");
            assert_eq!(k.key(false, DOWN, flags), Answer::Pass);
        }
        assert_eq!(k.key(true, DOWN + 1, right), Answer::Pass);
        assert_eq!(k.key(true, DOWN, right), Answer::Take(Some((7, true))));
        assert_eq!(k.key(true, DOWN, right), Answer::Take(None), "a repeat");
        assert_eq!(k.key(true, 0, right), Answer::Pass, "another key meanwhile");
        // Command is often let go first.
        assert_eq!(k.key(false, DOWN, CGEventFlags(0)), Answer::Take(Some((7, false))));
        assert_eq!(k.key(false, DOWN, right), Answer::Pass);
    }
}
