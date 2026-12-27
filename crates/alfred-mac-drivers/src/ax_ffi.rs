//! The Accessibility C calls.
use std::ptr::{self, NonNull};

use objc2::MainThreadMarker;
use objc2::rc::autoreleasepool;
use objc2_app_kit::{
    NSApplicationActivationOptions, NSApplicationActivationPolicy, NSRunningApplication, NSScreen,
    NSWorkspace,
};
use objc2_application_services::{AXError, AXIsProcessTrusted, AXUIElement, AXValue, AXValueType};
use objc2_core_foundation::{CFArray, CFBoolean, CFRetained, CFString, CFType, CGPoint, CGSize};
use objc2_core_graphics::{CGEvent, CGEventFlags, CGEventTapLocation, CGEventType, CGMouseButton};
use objc2_foundation::{NSBundle, NSString};

use crate::ax::{App, Native, Val};

#[derive(Clone, PartialEq)]
pub(crate) struct El(CFRetained<AXUIElement>);
// SAFETY: an AXUIElement is an immutable token (pid and element id); CFRetain/CFRelease are atomic
// and each call on it is a message to the other process, allowed from any thread.
unsafe impl Send for El {}
// SAFETY: as above.
unsafe impl Sync for El {}

/// The AppKit calls run in an autorelease pool: worker threads have none of their own.
pub(crate) struct Mac;

fn read(value: &CFType) -> Option<Val<El>> {
    if let Some(s) = value.downcast_ref::<CFString>() {
        return Some(Val::Text(s.to_string()));
    }
    if let Some(b) = value.downcast_ref::<CFBoolean>() {
        return Some(Val::Bool(b.as_bool()));
    }
    if let Some(el) = value.downcast_ref::<AXUIElement>() {
        return Some(Val::El(El(el.into())));
    }
    if let Some(list) = value.downcast_ref::<CFArray>() {
        // SAFETY: the arrays Accessibility returns hold CF objects, and every one is a CFType.
        let list = unsafe { list.cast_unchecked::<CFType>() };
        let els = list.iter().filter_map(|v| v.downcast_ref::<AXUIElement>().map(|e| El(e.into())));
        return Some(Val::Els(els.collect()));
    }
    let v = value.downcast_ref::<AXValue>()?;
    let (mut point, mut size) = (CGPoint::default(), CGSize::default());
    // SAFETY: the pointer is to a CGPoint, which is what this type writes.
    if unsafe { v.value(AXValueType::CGPoint, NonNull::from(&mut point).cast()) } {
        return Some(Val::Point(point.x, point.y));
    }
    // SAFETY: the pointer is to a CGSize, which is what this type writes.
    if unsafe { v.value(AXValueType::CGSize, NonNull::from(&mut size).cast()) } {
        return Some(Val::Size(size.width, size.height));
    }
    None
}

fn write(el: &El, name: &str, value: &CFType) -> bool {
    // SAFETY: the element and both CF objects are alive for the call.
    unsafe { el.0.set_attribute_value(&CFString::from_str(name), value) == AXError::Success }
}

fn describe(app: &NSRunningApplication) -> App {
    App { pid: app.processIdentifier(), name: app.localizedName().map(|n| n.to_string()).unwrap_or_default() }
}

impl Native for Mac {
    type El = El;

    fn trusted(&self) -> bool {
        // SAFETY: takes nothing and only reads the permission.
        unsafe { AXIsProcessTrusted() }
    }

    fn running(&self, name: &str) -> Option<App> {
        autoreleasepool(|_| {
            // runningApplications goes stale without a run loop; the query by bundle id does not
            let space = NSWorkspace::sharedWorkspace();
            #[allow(deprecated)] // the only lookup by name
            let path = space.fullPathForApplication(&NSString::from_str(name));
            let id = path.and_then(|p| NSBundle::bundleWithPath(&p)).and_then(|b| b.bundleIdentifier());
            if let Some(id) = id {
                let found = NSRunningApplication::runningApplicationsWithBundleIdentifier(&id).firstObject();
                // on a worker thread it says "none" now and then for an app that runs, so ask the list too
                let listed =
                    || space.runningApplications().iter().find(|a| a.bundleIdentifier() == Some(id.clone()));
                return found.or_else(listed).filter(|a| !a.isTerminated()).map(|a| describe(&a));
            }
            let want = name.to_lowercase();
            let want = want.strip_suffix(".app").unwrap_or(&want);
            let apps = space.runningApplications();
            apps.iter().map(|a| describe(&a)).find(|a| a.name.to_lowercase() == want)
        })
    }

    fn regular_apps(&self) -> Vec<App> {
        autoreleasepool(|_| {
            let apps = NSWorkspace::sharedWorkspace().runningApplications();
            let regular =
                apps.iter().filter(|a| a.activationPolicy() == NSApplicationActivationPolicy::Regular);
            regular.map(|a| describe(&a)).collect()
        })
    }

    fn activate(&self, pid: i32) {
        autoreleasepool(|_| {
            if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
                #[allow(deprecated)] // still needed before macOS 14
                app.activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);
            }
        })
    }

    fn app_element(&self, pid: i32) -> El {
        // SAFETY: any pid is allowed; a dead one gives an element whose calls fail.
        El(unsafe { AXUIElement::new_application(pid) })
    }

    fn attr(&self, el: &El, name: &str) -> Option<Val<El>> {
        let mut out: *const CFType = ptr::null();
        // SAFETY: `out` is a valid place for one pointer.
        let err = unsafe { el.0.copy_attribute_value(&CFString::from_str(name), NonNull::from(&mut out)) };
        let value = NonNull::new(out.cast_mut())?;
        // SAFETY: a Copy function hands over one retain, released when this drops.
        let value = unsafe { CFRetained::from_raw(value) };
        if err == AXError::Success { read(&value) } else { None }
    }

    fn hit(&self, app: &El, x: f64, y: f64) -> Option<El> {
        let mut out: *const AXUIElement = ptr::null();
        // SAFETY: `out` is a valid place for one pointer.
        let err = unsafe { app.0.copy_element_at_position(x as f32, y as f32, NonNull::from(&mut out)) };
        // SAFETY: a Copy function hands over one retain, released when this drops.
        let el = El(unsafe { CFRetained::from_raw(NonNull::new(out.cast_mut())?) });
        (err == AXError::Success).then_some(el)
    }

    fn set(&self, el: &El, name: &str, value: &Val<El>) -> bool {
        let boxed = match value {
            Val::Text(s) => return write(el, name, &CFString::from_str(s)),
            Val::Bool(b) => return write(el, name, CFBoolean::new(*b)),
            Val::Point(x, y) => {
                let mut p = CGPoint { x: *x, y: *y };
                // SAFETY: the pointer is to a CGPoint, as the type says; the value is copied.
                unsafe { AXValue::new(AXValueType::CGPoint, NonNull::from(&mut p).cast()) }
            }
            Val::Size(w, h) => {
                let mut s = CGSize { width: *w, height: *h };
                // SAFETY: the pointer is to a CGSize, as the type says; the value is copied.
                unsafe { AXValue::new(AXValueType::CGSize, NonNull::from(&mut s).cast()) }
            }
            Val::El(_) | Val::Els(_) => None, // nothing here sets an element
        };
        boxed.is_some_and(|v| write(el, name, &v))
    }

    fn act(&self, el: &El, action: &str) -> bool {
        // SAFETY: the element and the string are alive for the call.
        unsafe { el.0.perform_action(&CFString::from_str(action)) == AXError::Success }
    }

    fn post_key(&self, code: u16, flags: u64, down: bool) -> bool {
        let Some(event) = CGEvent::new_keyboard_event(None, code, down) else { return false };
        CGEvent::set_flags(Some(&event), CGEventFlags::from_bits_retain(flags));
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
        true
    }

    fn click(&self, x: f64, y: f64) -> bool {
        let steps = [CGEventType::MouseMoved, CGEventType::LeftMouseDown, CGEventType::LeftMouseUp];
        steps.into_iter().all(|step| {
            let event = CGEvent::new_mouse_event(None, step, CGPoint { x, y }, CGMouseButton::Left);
            CGEvent::post(CGEventTapLocation::HIDEventTap, event.as_deref());
            event.is_some()
        })
    }

    fn visible_frame(&self) -> Option<(f64, f64, f64, f64)> {
        autoreleasepool(|_| {
            // SAFETY: only reads two rectangles; the Python remake reads them on worker threads too.
            let mtm = unsafe { MainThreadMarker::new_unchecked() };
            // AppKit counts y from the bottom of the first screen, Accessibility from its top
            let height = NSScreen::screens(mtm).firstObject()?.frame().size.height;
            let vis = NSScreen::mainScreen(mtm)?.visibleFrame();
            let top = height - (vis.origin.y + vis.size.height);
            Some((vis.origin.x, top, vis.size.width, vis.size.height))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_convert() {
        assert_eq!(
            read(&CFString::from_str("héllo")).map(|v| matches!(v, Val::Text(s) if s == "héllo")),
            Some(true)
        );
        assert!(matches!(read(CFBoolean::new(false)), Some(Val::Bool(false))));
        let el = Mac.app_element(1);
        let list = CFArray::from_retained_objects(&[el.0.clone(), el.0.clone()]);
        assert!(matches!(read(list.as_opaque()), Some(Val::Els(v)) if v.len() == 2));
        assert!(matches!(read(&el.0), Some(Val::El(_))));
        let mut p = CGPoint { x: 1.5, y: 2.0 };
        // SAFETY: the pointer is to a CGPoint, as the type says.
        let v = unsafe { AXValue::new(AXValueType::CGPoint, NonNull::from(&mut p).cast()) }.unwrap();
        assert!(matches!(read(&v), Some(Val::Point(1.5, 2.0))));
        let mut s = CGSize { width: 3.0, height: 4.0 };
        // SAFETY: the pointer is to a CGSize, as the type says.
        let v = unsafe { AXValue::new(AXValueType::CGSize, NonNull::from(&mut s).cast()) }.unwrap();
        assert!(matches!(read(&v), Some(Val::Size(3.0, 4.0))));
    }

    #[test]
    fn an_app_that_is_not_there() {
        assert_eq!(Mac.running("Alfred No Such App"), None);
        // a pid that cannot exist answers with nothing
        assert!(Mac.attr(&Mac.app_element(i32::MAX), "AXRole").is_none());
    }
}
