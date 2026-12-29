//! The AppKit calls eframe does not make: blur, screens, and the Dock's reopen and quit events.
use std::ffi::{c_int, c_void};
use std::ptr::NonNull;

use alfred_core::bus::{Bus, Event};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, define_class, msg_send, sel};
use objc2_app_kit::{NSColor, NSScreen, NSView};
use objc2_foundation::NSAppleEventManager;

/// 30 blurs what is behind the window, 0 stops it. False when the private call is missing or fails.
pub(crate) fn blur(view: NonNull<c_void>, enabled: bool) -> bool {
    type Connection = unsafe extern "C" fn() -> *mut c_void;
    type SetRadius = unsafe extern "C" fn(*mut c_void, c_int, c_int) -> c_int;
    if MainThreadMarker::new().is_none() {
        return false;
    }
    // SAFETY: eframe hands out its live NSView, and this is the main thread.
    let view = unsafe { view.cast::<NSView>().as_ref() };
    let Some(window) = view.window() else { return false };
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
    // SAFETY: both names are NUL-terminated; a missing symbol gives null, checked below.
    let (connection, radius) = unsafe {
        (
            libc::dlsym(libc::RTLD_DEFAULT, c"CGSDefaultConnectionForThread".as_ptr()),
            libc::dlsym(libc::RTLD_DEFAULT, c"CGSSetWindowBackgroundBlurRadius".as_ptr()),
        )
    };
    if connection.is_null() || radius.is_null() {
        return false;
    }
    // SAFETY: the signatures CoreGraphics has used since 10.5, as the Python app calls them.
    unsafe {
        let connection: Connection = std::mem::transmute(connection);
        let set_radius: SetRadius = std::mem::transmute(radius);
        set_radius(connection(), window.windowNumber() as c_int, if enabled { 30 } else { 0 }) == 0
    }
}

/// Every screen, with y growing downwards from the top of the main one.
pub(crate) fn screens() -> Vec<egui::Rect> {
    let Some(mtm) = MainThreadMarker::new() else { return vec![] };
    let frames: Vec<_> = NSScreen::screens(mtm).iter().map(|s| s.frame()).collect();
    let top = frames.first().map_or(0.0, |f| f.size.height);
    let flip = |f: &objc2_foundation::NSRect| {
        let y = top - f.origin.y - f.size.height;
        egui::Rect::from_min_size(
            egui::pos2(f.origin.x as f32, y as f32),
            egui::vec2(f.size.width as f32, f.size.height as f32),
        )
    };
    frames.iter().map(flip).collect()
}

define_class!(
    /// winit does not handle a click on the Dock icon, and its Quit would end the process
    /// without the goodbye.
    // SAFETY: NSObject has no subclassing rules, and there is no Drop.
    #[unsafe(super(NSObject))]
    #[ivars = Bus]
    pub(crate) struct DockEvents;

    impl DockEvents {
        #[unsafe(method(reopen:reply:))]
        fn reopen(&self, _event: &AnyObject, _reply: &AnyObject) {
            self.ivars().publish(Event::ShowWindow);
        }
        #[unsafe(method(quit:reply:))]
        fn quit(&self, event: &AnyObject, _reply: &AnyObject) {
            log::info!("quit: macOS asked, sent by {}", sender(event));
            self.ivars().publish(Event::QuitRequested);
        }
    }
);

/// The program that sent an Apple event: its process id and path (no path when it has gone).
fn sender(event: &AnyObject) -> String {
    // SAFETY: the event manager hands its handlers an NSAppleEventDescriptor.
    let pid: i32 = unsafe {
        let from: Option<Retained<AnyObject>> =
            msg_send![event, attributeDescriptorForKeyword: u32::from_be_bytes(*b"spid")];
        from.map_or(0, |from| msg_send![&*from, int32Value])
    };
    let mut path = [0u8; 4096];
    // SAFETY: the buffer is as long as the length passed.
    let len = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    format!("pid {pid} {}", String::from_utf8_lossy(&path[..len.max(0) as usize]))
}

impl DockEvents {
    /// Keep the result: the event manager does not.
    pub(crate) fn listen(bus: Bus) -> Retained<Self> {
        let this = Self::alloc().set_ivars(bus);
        // SAFETY: NSObject's init.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        let core = u32::from_be_bytes(*b"aevt");
        let manager = NSAppleEventManager::sharedAppleEventManager();
        for (id, action) in [(b"rapp", sel!(reopen:reply:)), (b"quit", sel!(quit:reply:))] {
            // SAFETY: the selectors exist above with the (event, reply) shape the manager calls.
            // msg_send because the typed method needs a crate feature the workspace leaves off.
            unsafe {
                let _: () = msg_send![
                    &*manager,
                    setEventHandler: &*this,
                    andSelector: action,
                    forEventClass: core,
                    andEventID: u32::from_be_bytes(*id)
                ];
            }
        }
        this
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::bus::EventKind;

    #[test]
    fn the_dock_asks_for_the_window_and_for_quit() {
        let bus = Bus::new();
        let (seen, _keep) = bus.channel(EventKind::ALL);
        let dock = DockEvents::listen(bus);
        let any: &AnyObject = &dock;
        // SAFETY: both take two objects and return nothing.
        unsafe {
            let _: () = msg_send![&*dock, reopen: any, reply: any];
            let _: () = msg_send![&*dock, quit: any, reply: any];
        }
        assert_eq!(seen.try_iter().collect::<Vec<_>>(), [Event::ShowWindow, Event::QuitRequested]);
    }

    #[test]
    fn the_blur_calls_exist() {
        for name in [c"CGSDefaultConnectionForThread", c"CGSSetWindowBackgroundBlurRadius"] {
            // SAFETY: a NUL-terminated name; the result is only compared.
            assert!(!unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) }.is_null());
        }
    }
}
