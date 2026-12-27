//! Every call into macOS that is not a process. No decisions here: those are tested above it.
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{NonNull, null};
use std::sync::mpsc;
use std::time::Duration;

use alfred_core::platform::{Button, FrontFn, Grant, Guarded};
use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{Bool, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::*;
use objc2_application_services::{AXIsProcessTrustedWithOptions, kAXTrustedCheckOptionPrompt};
use objc2_av_foundation::*;
use objc2_core_audio::*;
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint,
};
use objc2_core_graphics::*;
use objc2_foundation::{NSBundle, NSDictionary, NSNotification, NSNotificationCenter, NSString, NSURL};
use trash::TrashContext;
use trash::macos::{DeleteMethod, TrashContextExtMacos};

use crate::input::Act;

/// Yes or no answers: bool is "it worked".
pub(crate) trait Native: Send + Sync {
    fn front(&self) -> Option<(i32, String)>;
    /// Front window title of a process; needs Screen Recording, else "".
    fn title(&self, pid: i32) -> String;
    fn watch_front(&self, f: FrontFn) -> Guarded;
    /// Apps with a Dock icon: pid and name.
    fn apps(&self) -> Vec<(i32, String)>;
    fn is_running(&self, bundle: &str) -> bool;
    fn quit(&self, pid: i32) -> bool;
    fn activate(&self, pid: i32) -> bool;
    /// SIGTERM. The caller has checked the pid.
    fn terminate_pid(&self, pid: i32) -> bool;
    /// Path of the app that opens web addresses.
    fn default_browser(&self) -> Option<String>;
    fn screen_size(&self) -> (i32, i32);
    fn on_a_display(&self, x: f32, y: f32) -> bool;
    /// A CoreAudio property of four bytes (u32 or f32), main element.
    fn audio_get(&self, object: u32, property: u32, scope: u32) -> Option<[u8; 4]>;
    fn audio_set(&self, object: u32, property: u32, scope: u32, value: [u8; 4]) -> bool;
    fn post(&self, act: &Act) -> bool;
    /// None when it holds no text.
    fn clipboard(&self) -> Option<String>;
    fn set_clipboard(&self, text: &str) -> bool;
    fn lock_screen(&self) -> bool;
    fn set_wallpaper(&self, path: &str) -> bool;
    fn set_app_icon(&self, path: &str) -> bool;
    fn trash(&self, path: &str) -> bool;
    // Permissions: these ask the user nothing.
    /// Whether Alfred may script this app; only `ask` shows a question, and then waits for the answer.
    fn automation(&self, bundle: &str, ask: bool) -> Grant;
    fn capture(&self, camera: bool) -> Grant;
    fn screen_allowed(&self) -> bool;
    // And these do ask, unless the user has answered before.
    fn ask_capture(&self, camera: bool);
    fn ask_screen(&self);
    fn ask_accessibility(&self);
    /// Of the app this process runs in; "" for a bare binary.
    fn bundle_id(&self) -> String;
}

pub(crate) struct Mac;

fn name_and_pid(app: &NSRunningApplication) -> (i32, String) {
    (app.processIdentifier(), app.localizedName().map(|n| n.to_string()).unwrap_or_default())
}

fn window_title(pid: i32) -> String {
    let which = CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let Some(list) = CGWindowListCopyWindowInfo(which, 0) else { return String::new() };
    // SAFETY: documented as an array of dictionaries with CFString keys.
    let list: CFRetained<CFArray<CFDictionary<CFString, CFType>>> =
        unsafe { CFRetained::cast_unchecked(list) };
    // SAFETY: constants of the system, valid for the life of the process.
    let (owner, layer, name) = unsafe { (kCGWindowOwnerPID, kCGWindowLayer, kCGWindowName) };
    let number = |w: &CFDictionary<CFString, CFType>, key: &CFString| {
        w.get(key).and_then(|v| v.downcast_ref::<CFNumber>().and_then(CFNumber::as_i64))
    };
    let hit =
        list.iter().find(|w| number(w, owner) == Some(i64::from(pid)) && number(w, layer).unwrap_or(0) == 0);
    hit.and_then(|w| w.get(name))
        .and_then(|v| v.downcast_ref::<CFString>().map(|s| s.to_string()))
        .unwrap_or_default()
}

struct Token(Retained<NSNotificationCenter>, Retained<ProtocolObject<dyn NSObjectProtocol>>);
// SAFETY: NSNotificationCenter is thread-safe, and the token is only handed back to it.
unsafe impl Send for Token {}
// SAFETY: as above; nothing reads the token through a shared reference.
unsafe impl Sync for Token {}
impl Token {
    fn remove(self) {
        // SAFETY: the token came from this center.
        unsafe { self.0.removeObserver((*self.1).as_ref()) }
    }
}

/// Runs f on the main thread and waits for it, but not for ever: None when the main loop does not
/// run (command line, shutdown) or is stuck.
// shortcut: after a time-out f still runs if the loop comes back; add a cancel flag if that matters.
fn on_main<R: Send + 'static>(
    wait: Duration,
    f: impl FnOnce(MainThreadMarker) -> R + Send + 'static,
) -> Option<R> {
    if let Some(mtm) = MainThreadMarker::new() {
        return Some(f(mtm));
    }
    let (tx, rx) = mpsc::channel();
    DispatchQueue::main().exec_async(move || {
        if let Some(mtm) = MainThreadMarker::new() {
            let _ = tx.send(f(mtm)); // nobody waits any more
        }
    });
    rx.recv_timeout(wait).ok()
}

fn load_image(path: &str) -> Option<Retained<NSImage>> {
    NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(path))
}

fn text_of(board: &NSPasteboard) -> Option<String> {
    // SAFETY: a constant of the system.
    board.stringForType(unsafe { NSPasteboardTypeString }).map(|s| s.to_string())
}
fn put_text(board: &NSPasteboard, text: &str) -> bool {
    board.clearContents();
    // SAFETY: a constant of the system.
    board.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString })
}

fn event(act: &Act) -> Option<CFRetained<CGEvent>> {
    let point = |x: i32, y: i32| CGPoint { x: x.into(), y: y.into() };
    match *act {
        Act::Key { code, down, flags } => {
            let e = CGEvent::new_keyboard_event(None, code, down)?;
            // Arrows and function keys carry flags of their own that shortcuts look for.
            let own =
                CGEvent::flags(Some(&e)) & (CGEventFlags::MaskSecondaryFn | CGEventFlags::MaskNumericPad);
            CGEvent::set_flags(Some(&e), own | flags);
            Some(e)
        }
        Act::Move { x, y } => {
            CGEvent::new_mouse_event(None, CGEventType::MouseMoved, point(x, y), CGMouseButton::Left)
        }
        Act::Button { x, y, button, down, nth } => {
            let (kind, button) = match (button, down) {
                (Button::Left, true) => (CGEventType::LeftMouseDown, CGMouseButton::Left),
                (Button::Left, false) => (CGEventType::LeftMouseUp, CGMouseButton::Left),
                (Button::Right, true) => (CGEventType::RightMouseDown, CGMouseButton::Right),
                (Button::Right, false) => (CGEventType::RightMouseUp, CGMouseButton::Right),
                (Button::Middle, true) => (CGEventType::OtherMouseDown, CGMouseButton::Center),
                (Button::Middle, false) => (CGEventType::OtherMouseUp, CGMouseButton::Center),
            };
            let e = CGEvent::new_mouse_event(None, kind, point(x, y), button)?;
            CGEvent::set_integer_value_field(Some(&e), CGEventField::MouseEventClickState, nth);
            Some(e)
        }
        Act::Wheel { up, left } => {
            CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Line, 2, up, left, 0)
        }
    }
}

fn address(property: u32, scope: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: property,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    }
}

impl Native for Mac {
    fn front(&self) -> Option<(i32, String)> {
        autoreleasepool(|_| NSWorkspace::sharedWorkspace().frontmostApplication().map(|a| name_and_pid(&a)))
    }
    fn title(&self, pid: i32) -> String {
        window_title(pid)
    }
    fn watch_front(&self, f: FrontFn) -> Guarded {
        let block = RcBlock::new(move |note: NonNull<NSNotification>| {
            // SAFETY: AppKit passes a valid notification for the length of the call.
            let info = unsafe { note.as_ref() }.userInfo();
            // SAFETY: a constant of the system.
            let app = info.and_then(|i| i.objectForKey(unsafe { NSWorkspaceApplicationKey }));
            let Some(app) = app.and_then(|a| a.downcast::<NSRunningApplication>().ok()) else { return };
            let (pid, name) = name_and_pid(&app);
            // never let a listener's panic unwind into AppKit
            if catch_unwind(AssertUnwindSafe(|| f(&name, &window_title(pid)))).is_err() {
                log::error!("frontmost listener failed");
            }
        });
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        // SAFETY: the block captures only a Send + Sync closure; without a queue it runs on the
        // thread that posts.
        let token = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceDidActivateApplicationNotification),
                None,
                None,
                &block,
            )
        };
        let token = Token(center, token);
        Guarded { undo: Some(Box::new(move || token.remove())) }
    }
    fn apps(&self) -> Vec<(i32, String)> {
        autoreleasepool(|_| {
            let all = NSWorkspace::sharedWorkspace().runningApplications();
            all.iter()
                .filter(|a| a.activationPolicy() == NSApplicationActivationPolicy::Regular)
                .map(|a| name_and_pid(&a))
                .collect()
        })
    }
    fn is_running(&self, bundle: &str) -> bool {
        autoreleasepool(|_| {
            let id = NSString::from_str(bundle);
            !NSRunningApplication::runningApplicationsWithBundleIdentifier(&id).is_empty()
        })
    }
    fn quit(&self, pid: i32) -> bool {
        NSRunningApplication::runningApplicationWithProcessIdentifier(pid).is_some_and(|a| a.terminate())
    }
    fn activate(&self, pid: i32) -> bool {
        // NSApplicationActivateIgnoringOtherApps: Alfred is often not the active app.
        let options = NSApplicationActivationOptions(2);
        NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
            .is_some_and(|a| a.activateWithOptions(options))
    }
    fn terminate_pid(&self, pid: i32) -> bool {
        // SAFETY: kill takes no pointers.
        unsafe { libc::kill(pid, libc::SIGTERM) == 0 }
    }
    fn default_browser(&self) -> Option<String> {
        autoreleasepool(|_| {
            let url = NSURL::URLWithString(&NSString::from_str("https://example.com"))?;
            let app = NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&url)?;
            Some(app.path()?.to_string())
        })
    }
    fn screen_size(&self) -> (i32, i32) {
        let size = CGDisplayBounds(CGMainDisplayID()).size;
        (size.width as i32, size.height as i32)
    }
    fn on_a_display(&self, x: f32, y: f32) -> bool {
        let (at, mut count) = (CGPoint { x: x.into(), y: y.into() }, 0);
        // SAFETY: with room for none it only counts, into a live local.
        let status = unsafe { CGGetDisplaysWithPoint(at, 0, std::ptr::null_mut(), &mut count) };
        status != CGError::Success || count > 0
    }
    fn audio_get(&self, object: u32, property: u32, scope: u32) -> Option<[u8; 4]> {
        let (mut address, mut size, mut value) = (address(property, scope), 4u32, [0u8; 4]);
        // SAFETY: all pointers are to live locals, and size is the room in value.
        let status = unsafe {
            AudioObjectGetPropertyData(
                object,
                NonNull::from(&mut address),
                0,
                null(),
                NonNull::from(&mut size),
                NonNull::from(&mut value).cast(),
            )
        };
        (status == 0 && size == 4).then_some(value)
    }
    fn audio_set(&self, object: u32, property: u32, scope: u32, mut value: [u8; 4]) -> bool {
        let mut address = address(property, scope);
        // SAFETY: both pointers are to live locals, and 4 is the size of value.
        let status = unsafe {
            AudioObjectSetPropertyData(
                object,
                NonNull::from(&mut address),
                0,
                null(),
                4,
                NonNull::from(&mut value).cast(),
            )
        };
        status == 0
    }
    fn post(&self, act: &Act) -> bool {
        let Some(e) = event(act) else { return false };
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&e));
        true
    }
    fn clipboard(&self) -> Option<String> {
        autoreleasepool(|_| text_of(&NSPasteboard::generalPasteboard()))
    }
    fn set_clipboard(&self, text: &str) -> bool {
        autoreleasepool(|_| put_text(&NSPasteboard::generalPasteboard(), text))
    }
    fn lock_screen(&self) -> bool {
        let library = c"/System/Library/PrivateFrameworks/login.framework/Versions/Current/login";
        // SAFETY: both names are C strings; the function takes nothing and returns a C int.
        unsafe {
            let login = libc::dlopen(library.as_ptr(), libc::RTLD_LAZY);
            if login.is_null() {
                return false;
            }
            let lock = libc::dlsym(login, c"SACLockScreenImmediate".as_ptr());
            if lock.is_null() {
                return false;
            }
            std::mem::transmute::<*mut c_void, extern "C" fn() -> i32>(lock)() == 0
        }
    }
    fn set_wallpaper(&self, path: &str) -> bool {
        // NSScreen is for the main thread only; tools call this from a worker.
        let path = path.to_owned();
        let done = on_main(Duration::from_secs(10), move |mtm| {
            let url = NSURL::fileURLWithPath(&NSString::from_str(&path));
            let workspace = NSWorkspace::sharedWorkspace();
            NSScreen::screens(mtm).iter().all(|screen| {
                // SAFETY: the options are empty, so none has a wrong type.
                let done = unsafe {
                    workspace.setDesktopImageURL_forScreen_options_error(&url, &screen, &NSDictionary::new())
                };
                done.is_ok()
            })
        });
        done.unwrap_or(false)
    }
    fn set_app_icon(&self, path: &str) -> bool {
        if autoreleasepool(|_| load_image(path).is_none()) {
            return false;
        }
        // Not waited for, as in Python: the caller may hold up the main thread.
        let path = path.to_owned();
        let show = move |mtm| {
            if let Some(image) = load_image(&path) {
                // SAFETY: a valid image, on the main thread.
                unsafe { NSApplication::sharedApplication(mtm).setApplicationIconImage(Some(&image)) };
            }
        };
        match MainThreadMarker::new() {
            Some(mtm) => show(mtm),
            None => DispatchQueue::main().exec_async(move || {
                if let Some(mtm) = MainThreadMarker::new() {
                    show(mtm);
                }
            }),
        }
        true
    }
    fn trash(&self, path: &str) -> bool {
        let mut context = TrashContext::new();
        // The Finder method would need the Automation permission.
        context.set_delete_method(DeleteMethod::NsFileManager);
        context.delete(path).inspect_err(|e| log::warn!("trash failed: {e}")).is_ok()
    }
    fn automation(&self, bundle: &str, ask: bool) -> Grant {
        match automation_status(bundle, ask) {
            0 => Grant::Granted,
            -1743 => Grant::Denied,   // errAEEventNotPermitted
            -1744 => Grant::NotAsked, // errAEEventWouldRequireUserConsent
            _ => Grant::Unknown,      // -600: it is not running
        }
    }
    fn capture(&self, camera: bool) -> Grant {
        let Some(kind) = media(camera) else { return Grant::Unknown };
        // SAFETY: one of the two media types it accepts.
        match unsafe { AVCaptureDevice::authorizationStatusForMediaType(kind) } {
            AVAuthorizationStatus::Authorized => Grant::Granted,
            AVAuthorizationStatus::NotDetermined => Grant::NotAsked,
            _ => Grant::Denied,
        }
    }
    fn screen_allowed(&self) -> bool {
        CGPreflightScreenCaptureAccess()
    }
    fn ask_capture(&self, camera: bool) {
        if let Some(kind) = media(camera) {
            let answered = RcBlock::new(|_: Bool| {});
            // SAFETY: as in capture(); the block does nothing, so any queue may call it.
            unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(kind, &answered) };
        }
    }
    fn ask_screen(&self) {
        CGRequestScreenCaptureAccess();
    }
    fn ask_accessibility(&self) {
        // SAFETY: a constant of the system, and the dictionary has the documented types.
        unsafe {
            let ask = CFDictionary::from_slices(&[kAXTrustedCheckOptionPrompt], &[CFBoolean::new(true)]);
            AXIsProcessTrustedWithOptions(Some(ask.as_opaque()));
        }
    }
    fn bundle_id(&self) -> String {
        NSBundle::mainBundle().bundleIdentifier().map(|id| id.to_string()).unwrap_or_default()
    }
}

fn media(camera: bool) -> Option<&'static AVMediaType> {
    // SAFETY: constants of the system.
    unsafe { if camera { AVMediaTypeVideo } else { AVMediaTypeAudio } }
}

/// AEDesc; the C header packs it to 2 bytes.
#[repr(C, packed(2))]
struct AEDesc {
    kind: u32,
    data: *mut c_void,
}
#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn AECreateDesc(kind: u32, data: *const c_void, size: isize, out: *mut AEDesc) -> i16;
    fn AEDisposeDesc(desc: *mut AEDesc) -> i16;
    fn AEDeterminePermissionToAutomateTarget(target: *const AEDesc, class: u32, id: u32, ask_user: u8)
    -> i32;
}

fn automation_status(target: &str, ask: bool) -> i32 {
    let any = u32::from_be_bytes(*b"****");
    let mut desc = AEDesc { kind: 0, data: std::ptr::null_mut() };
    // SAFETY: the pointers are to live values of the stated size, and desc is disposed once.
    unsafe {
        let kind = u32::from_be_bytes(*b"bund");
        if AECreateDesc(kind, target.as_ptr().cast(), target.len() as isize, &mut desc) != 0 {
            return -1;
        }
        let status = AEDeterminePermissionToAutomateTarget(&desc, any, any, ask.into());
        AEDisposeDesc(&mut desc);
        status
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use objc2::runtime::AnyObject;
    use parking_lot::Mutex;

    use super::*;

    #[test]
    fn events_are_built_but_not_posted() {
        let up = Act::Key { code: 126, down: true, flags: CGEventFlags::MaskControl };
        let flags = CGEvent::flags(event(&up).as_deref());
        assert!(flags.contains(CGEventFlags::MaskControl | CGEventFlags::MaskSecondaryFn));
        let click = Act::Button { x: 30, y: 40, button: Button::Right, down: true, nth: 2 };
        let e = event(&click).unwrap();
        let at = CGEvent::location(Some(&e));
        assert_eq!((at.x, at.y, CGEvent::r#type(Some(&e))), (30.0, 40.0, CGEventType::RightMouseDown));
        let clicks = CGEvent::integer_value_field(Some(&e), CGEventField::MouseEventClickState);
        assert_eq!(clicks, 2);
        let e = event(&Act::Wheel { up: -3, left: 2 }).unwrap();
        let axis = |f| CGEvent::integer_value_field(Some(&e), f);
        assert_eq!(axis(CGEventField::ScrollWheelEventDeltaAxis1), -3);
        assert_eq!(axis(CGEventField::ScrollWheelEventDeltaAxis2), 2);
    }

    #[test]
    fn text_on_a_private_pasteboard() {
        let board = NSPasteboard::pasteboardWithUniqueName();
        assert_eq!(text_of(&board), None);
        assert!(put_text(&board, "grüße\n2"));
        assert_eq!(text_of(&board).as_deref(), Some("grüße\n2"));
    }

    /// The notification is posted by hand, inside this process only.
    #[test]
    fn activation_reaches_the_listener_until_dropped() {
        let seen = Arc::new(Mutex::new(0));
        let count = seen.clone();
        let guard = Mac.watch_front(Arc::new(move |_, _| {
            *count.lock() += 1;
            panic!("contained");
        }));
        let app = NSRunningApplication::currentApplication();
        // SAFETY: constants of the system, and the value has the documented type.
        let post = || unsafe {
            let info = NSDictionary::<NSString, AnyObject>::from_slices(
                &[NSWorkspaceApplicationKey],
                &[(*app).as_ref()],
            );
            let info = Retained::cast_unchecked::<NSDictionary>(info);
            NSWorkspace::sharedWorkspace().notificationCenter().postNotificationName_object_userInfo(
                NSWorkspaceDidActivateApplicationNotification,
                None,
                Some(&info),
            );
        };
        post();
        assert_eq!(*seen.lock(), 1);
        drop(guard);
        post();
        assert_eq!(*seen.lock(), 1);
    }

    /// The test process runs no main loop, as with a command line start: no answer, no hang.
    #[test]
    fn a_main_thread_that_does_not_answer_is_not_waited_for() {
        let here = MainThreadMarker::new().is_some();
        assert_eq!(on_main(Duration::from_millis(20), |_| ()).is_some(), here);
        assert!(!Mac.set_app_icon("/no/such/picture.png"));
    }

    /// Reads only. The values depend on the machine, so this checks that the calls are sound.
    #[test]
    fn queries_answer() {
        assert!(Mac.audio_get(1, u32::from_be_bytes(*b"none"), 0).is_none());
        assert_eq!(Mac.title(-1), "");
        assert!(!Mac.is_running("com.alfred.no-such-app"));
        Mac.front();
        Mac.apps();
        Mac.default_browser();
        let (w, h) = Mac.screen_size();
        assert!(w >= 0 && h >= 0);
        assert!(w == 0 || Mac.on_a_display(1.0, 1.0));
        assert!(!Mac.on_a_display(-9e5, 9e5));
        Mac.automation("com.apple.systemevents", false);
        assert_eq!(Mac.automation("com.alfred.no-such-app", false), Grant::Unknown);
        Mac.capture(false);
        Mac.capture(true);
        Mac.screen_allowed();
    }
}
