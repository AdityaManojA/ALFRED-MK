//! Shortcuts with the right Command key. The usual registration cannot tell it from the left one, so these
//! come from an event tap, which macOS allows only with Accessibility. It exists once one is wanted.
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::{Arc, OnceLock, mpsc};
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

struct Port(CFRetained<CFMachPort>);
// SAFETY: a Mach port is only switched on and off, which CoreGraphics allows from any thread.
unsafe impl Send for Port {}
// SAFETY: as above.
unsafe impl Sync for Port {}

struct Tap {
    keys: Mutex<Keys>,
    shared: Arc<Shared>,
    port: OnceLock<Port>,
}
impl Tap {
    fn enable(&self, on: bool) {
        if let Some(port) = self.port.get() {
            CGEvent::tap_enable(&port.0, on);
        }
    }
}

unsafe extern "C-unwind" fn on_key(
    _proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    tap: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: serve() passes its Tap, which it never frees; the event lives for this call.
    let (tap, e) = unsafe { (&*tap.cast::<Tap>(), event.as_ref()) };
    if kind == CGEventType::TapDisabledByTimeout || kind == CGEventType::TapDisabledByUserInput {
        let wanted = !tap.keys.lock().wanted.is_empty();
        tap.enable(wanted);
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

/// Runs for the life of the process, on its own thread: a busy window must never hold up the user's typing.
fn serve(tap: Arc<Tap>, tell: mpsc::Sender<bool>) {
    let mask = (1u64 << CGEventType::KeyDown.0) | (1u64 << CGEventType::KeyUp.0);
    let info = Arc::into_raw(tap.clone()).cast_mut().cast::<c_void>(); // kept for ever
    // SAFETY: the callback has the right shape and `info` stays valid.
    let port = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::SessionEventTap,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            mask,
            Some(on_key),
            info,
        )
    };
    let source = port.as_ref().and_then(|p| CFMachPort::new_run_loop_source(None, Some(p), 0));
    let (Some(port), Some(source), Some(run_loop)) = (port, source, CFRunLoop::current()) else {
        // SAFETY: no tap was made, so nothing else holds this reference.
        drop(unsafe { Arc::from_raw(info.cast::<Tap>()) });
        let _ = tell.send(false);
        return;
    };
    // SAFETY: a constant of CoreFoundation.
    run_loop.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
    let _ = tap.port.set(Port(port));
    let _ = tell.send(true);
    CFRunLoop::run();
}

pub(crate) struct RightKeys {
    workers: Arc<dyn Workers>,
    tap: Arc<Tap>,
}
impl RightKeys {
    pub(crate) fn new(workers: Arc<dyn Workers>, shared: Arc<Shared>) -> Self {
        Self { workers, tap: Arc::new(Tap { keys: Mutex::default(), shared, port: OnceLock::new() }) }
    }
    pub(crate) fn register(&self, combo: Combo) -> Res<()> {
        let code =
            code(&combo).ok_or_else(|| user!("That key cannot be used with the right Command key."))?;
        // Asked first: creating a tap without the permission could make macOS put up a question.
        // SAFETY: takes nothing.
        if !unsafe { AXIsProcessTrusted() } {
            let say = format!(
                "Shortcuts with the right Command key need a permission. {}",
                Perm::Accessibility.fix()
            );
            return Err(AlfredError::needs_user(say));
        }
        if self.tap.port.get().is_none() {
            let (tell, told) = mpsc::channel();
            let tap = self.tap.clone();
            self.workers.spawn("right-command", Box::new(move || serve(tap, tell)));
            if told.recv_timeout(Duration::from_secs(1)) != Ok(true) {
                return Err(user!("macOS did not let me watch the right Command key."));
            }
        }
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
        self.tap.enable(true);
        Ok(())
    }
    pub(crate) fn unregister(&self, combo: Combo) {
        let mut keys = self.tap.keys.lock();
        keys.wanted.retain(|w| w.0 != combo.id());
        keys.held = None;
        let idle = keys.wanted.is_empty();
        drop(keys);
        if idle {
            self.tap.enable(false); // no key press comes here for nothing
        }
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
