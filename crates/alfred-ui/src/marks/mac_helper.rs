//! The panel of the card beside System Settings, and the drag of ALFRED's icon onto the list there. It only
//! looks at where that window is: nothing in System Settings is ever clicked or changed from here. The timer
//! runs only while the card is up.
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use alfred_core::bus::{Event, EventKind, Subscription};
use alfred_core::platform::{Grant, Perm};
use alfred_core::{Core, Res};
use block2::RcBlock;
use dispatch2::DispatchQueue;
use egui::{Rect, pos2, vec2};
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAccessibility, NSBackingStoreType, NSDragOperation, NSDraggingContext, NSDraggingItem,
    NSDraggingSession, NSDraggingSource, NSEvent, NSGraphicsContext, NSImage, NSRunningApplication, NSScreen,
    NSView, NSWindow, NSWindowStyleMask, NSWorkspace,
};
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGRect};
use objc2_core_graphics::{
    CGContext, CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, CGWindowListOption,
    kCGWindowBounds, kCGWindowLayer, kCGWindowOwnerPID,
};
use objc2_foundation::{
    NSArray, NSBundle, NSPoint, NSRect, NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer, NSURL,
};

use super::draw::Prim;
use super::helper::{Helper, Page, Step, place};
use super::mac::{Glazing, bare_app, draw, glazing, ns, pump, text_width, unavailable, unflip};

const SETTINGS: &str = "com.apple.systempreferences";
/// Between two tests of the permission.
const TEST_S: f64 = 1.0;

/// Tests one permission; on a worker.
pub(crate) type Test = Arc<dyn Fn(Perm) -> Grant + Send + Sync>;

thread_local! {
    /// Main thread only. Never borrowed while AppKit may call back into it.
    static DESK: RefCell<Option<Desk>> = const { RefCell::new(None) };
}

/// Listens until dropped.
pub(crate) struct Host {
    _sub: Subscription,
}
impl Host {
    /// Main thread only. `photographed` as for the marks.
    pub(crate) fn start(core: &Arc<Core>, test: Test, photographed: bool) -> Option<Self> {
        MainThreadMarker::new()?;
        let photographed = photographed || std::env::var_os("ALFRED_MARKS_PHOTO").is_some_and(|v| v == "1");
        let (tell, pages) = channel();
        let hand_off = move |e: &Event| {
            if let Event::PermissionPage { which } = e {
                let _ = tell.send(*which);
                later();
            }
        };
        let app = PathBuf::from(NSBundle::mainBundle().bundlePath().to_string());
        let app = app.extension().is_some_and(|e| e == "app").then_some(app);
        DESK.set(Some(Desk {
            core: core.clone(),
            test,
            pages,
            app,
            up: None,
            timer: None,
            photographed,
            stand_in: false,
        }));
        Some(Self { _sub: core.bus.subscribe(&[EventKind::PermissionPage], Arc::new(hand_off)) })
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        drop(DESK.take());
    }
}

/// Now could be inside a call from AppKit into the card.
fn later() {
    DispatchQueue::main().exec_async(tick);
}
fn tick() {
    with(|d, mtm| d.tick(mtm));
}
fn with<R>(f: impl FnOnce(&mut Desk, MainThreadMarker) -> R) -> Option<R> {
    let mtm = MainThreadMarker::new()?;
    DESK.with(|d| d.try_borrow_mut().ok()?.as_mut().map(|d| f(d, mtm)))
}

/// One visit to a page of System Settings.
struct Visit {
    helper: Helper,
    /// Of this visit only: what an older test says is no news.
    answers: (Sender<Grant>, Receiver<Grant>),
    testing: bool,
    test_at: f64,
    panel: Option<(Retained<Glazing>, Retained<HelperView>)>,
}
impl Drop for Visit {
    fn drop(&mut self) {
        if let Some((panel, _)) = self.panel.take() {
            panel.close();
        }
    }
}
struct Desk {
    core: Arc<Core>,
    test: Test,
    pages: Receiver<Perm>,
    /// The app bundle this process runs from.
    app: Option<PathBuf>,
    up: Option<Visit>,
    timer: Option<Retained<NSTimer>>,
    photographed: bool,
    /// The demo: a window of this process stands for System Settings.
    stand_in: bool,
}
impl Drop for Desk {
    fn drop(&mut self) {
        self.stop_timer();
    }
}
impl Desk {
    fn stop_timer(&mut self) {
        if let Some(t) = self.timer.take() {
            t.invalidate();
        }
    }
    /// Where the window is, and whether the user is at it or at ALFRED.
    fn page(&self) -> (Page, bool) {
        let me = std::process::id() as i32;
        if self.stand_in {
            return (window_of(me).map_or(Page::Closed, Page::At), true);
        }
        let running =
            NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(SETTINGS));
        let Some(pid) = running.firstObject().map(|a| a.processIdentifier()) else {
            return (Page::Closed, false);
        };
        let front = NSWorkspace::sharedWorkspace().frontmostApplication().map(|a| a.processIdentifier());
        (window_of(pid).map_or(Page::Away, Page::At), front.is_some_and(|f| f == pid || f == me))
    }
    fn tick(&mut self, mtm: MainThreadMarker) {
        let now = self.core.clock.mono();
        if let Some(which) = self.pages.try_iter().last() {
            let app = self.app.as_deref().and_then(|p| p.file_stem()).unwrap_or_default().to_string_lossy();
            let helper = Helper::new(which, &app, now);
            self.up = Some(Visit { helper, answers: channel(), testing: false, test_at: now, panel: None });
        }
        self.stop_timer();
        let (page, front) = if self.up.is_some() { self.page() } else { return };
        let Some(up) = &mut self.up else { return };
        for grant in up.answers.1.try_iter() {
            up.testing = false;
            up.helper.told(grant, now);
        }
        // Not behind the back of the user: on a locked screen macOS can leave a test hanging.
        if up.helper.waits() && front && !up.testing && now >= up.test_at {
            (up.testing, up.test_at) = (true, now + TEST_S);
            let (test, which, tell) = (self.test.clone(), up.helper.which, up.answers.0.clone());
            let job = move || {
                let _ = tell.send(test(which));
                later();
            };
            self.core.workers.spawn("permission", Box::new(job));
        }
        up.helper.still = NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
        let step = up.helper.step(page, now);
        let next = up.helper.next(step, now);
        // While the icon is on its way the card stays: it is where the drag comes from.
        let dragging = up.panel.as_ref().is_some_and(|p| p.1.ivars().dragging.get());
        match step {
            _ if dragging => {}
            Step::Over => return self.up = None,
            Step::Hidden => {
                if let Some((panel, _)) = &up.panel {
                    panel.orderOut(None);
                }
            }
            Step::Beside(window) => {
                let at = place(up.helper.size(&text_width), window, room(window, mtm));
                show(up, at, now, self.app.as_deref(), self.photographed, mtm);
            }
        }
        let block = RcBlock::new(|_| tick());
        // SAFETY: the block takes the timer and captures nothing.
        unsafe {
            let timer = NSTimer::timerWithTimeInterval_repeats_block(next, false, &block);
            NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
            self.timer = Some(timer);
        }
    }
}
fn show(
    up: &mut Visit,
    at: Rect,
    now: f64,
    app: Option<&std::path::Path>,
    photographed: bool,
    mtm: MainThreadMarker,
) {
    let frame = unflip(at, mtm);
    let (panel, view) = up.panel.get_or_insert_with(|| {
        let panel = glazing(mtm, frame, true, photographed);
        panel.setIgnoresMouseEvents(false);
        let app = app.map(|p| p.to_string_lossy().into_owned());
        let icon = app.as_ref().map(|p| NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(p)));
        let view = HelperView::alloc(mtm).set_ivars(Face {
            at: Cell::new(at),
            picture: RefCell::default(),
            icon,
            app,
            waits: Cell::new(false),
            drags: Cell::new(false),
            pressed: Cell::new(false),
            dragging: Cell::new(false),
        });
        let inner = NSRect::new(NSPoint::ZERO, frame.size);
        // SAFETY: NSView's initialiser.
        let view: Retained<HelperView> = unsafe { msg_send![super(view), initWithFrame: inner] };
        view.setAccessibilityElement(true);
        panel.setContentView(Some(&view));
        (panel, view)
    });
    if panel.frame() != frame {
        panel.setFrame_display(frame, false);
    }
    if !panel.isVisible() {
        panel.orderFrontRegardless();
    }
    let face = view.ivars();
    let picture = up.helper.paint(at, now);
    let moved = face.at.replace(at) != at;
    if moved || *face.picture.borrow() != picture {
        face.picture.replace(picture);
        face.waits.set(up.helper.waits());
        face.drags.set(up.helper.drags());
        view.setAccessibilityLabel(Some(&NSString::from_str(&up.helper.spoken())));
        view.setNeedsDisplay(true);
    }
}

/// The largest ordinary window of `pid` that is on the screen now, in points of the desktop. Needs no
/// permission.
fn window_of(pid: i32) -> Option<Rect> {
    let which = CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let list = CGWindowListCopyWindowInfo(which, 0)?;
    // SAFETY: documented as an array of dictionaries with CFString keys.
    let list: CFRetained<CFArray<CFDictionary<CFString, CFType>>> =
        unsafe { CFRetained::cast_unchecked(list) };
    // SAFETY: constants of the system, valid for the life of the process.
    let (owner, layer, bounds) = unsafe { (kCGWindowOwnerPID, kCGWindowLayer, kCGWindowBounds) };
    let number = |w: &CFDictionary<CFString, CFType>, key: &CFString| {
        w.get(key).and_then(|v| v.downcast_ref::<CFNumber>().and_then(CFNumber::as_i64))
    };
    let place = |w: CFRetained<CFDictionary<CFString, CFType>>| {
        if number(&w, owner) != Some(pid.into()) || number(&w, layer) != Some(0) {
            return None;
        }
        let at = w.get(bounds)?;
        let mut r = CGRect::default();
        // SAFETY: the value is the dictionary this function is made for, and `r` is ours.
        let ok = unsafe { CGRectMakeWithDictionaryRepresentation(at.downcast_ref::<CFDictionary>(), &mut r) };
        let (min, size) = (r.origin, r.size);
        ok.then(|| {
            let min = pos2(min.x as f32, min.y as f32);
            Rect::from_min_size(min, vec2(size.width as f32, size.height as f32))
        })
    };
    list.iter().filter_map(place).max_by(|a, b| a.area().total_cmp(&b.area()))
}
/// The display that has most of `window`, without its menu bar and Dock.
fn room(window: Rect, mtm: MainThreadMarker) -> Rect {
    let all = NSScreen::screens(mtm);
    let top = all.firstObject().map_or(0.0, |s| s.frame().size.height);
    let flip = |r: NSRect| {
        let min = pos2(r.origin.x as f32, (top - r.origin.y - r.size.height) as f32);
        Rect::from_min_size(min, vec2(r.size.width as f32, r.size.height as f32))
    };
    let shared = |r: &Rect| {
        let both = r.intersect(window);
        if both.is_positive() { both.area() } else { 0.0 }
    };
    let rooms = all.iter().map(|s| flip(s.visibleFrame()));
    rooms.max_by(|a, b| shared(a).total_cmp(&shared(b))).unwrap_or(window)
}

/// What goes to the other app: the app bundle as a file.
fn cargo(app: &str) -> Retained<NSURL> {
    NSURL::fileURLWithPath(&NSString::from_str(app))
}

struct Face {
    at: Cell<Rect>,
    picture: RefCell<Vec<Prim>>,
    icon: Option<Retained<NSImage>>,
    app: Option<String>,
    /// The icon is there; afterwards a tick is.
    waits: Cell<bool>,
    /// It can be dragged.
    drags: Cell<bool>,
    pressed: Cell<bool>,
    dragging: Cell<bool>,
}
define_class!(
    // SAFETY: NSView may be subclassed; there is no Drop.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Face]
    struct HelperView;
    impl HelperView {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let face = self.ivars();
            let Some(ctx) = NSGraphicsContext::currentContext().map(|c| c.CGContext()) else { return };
            let corner = face.at.get().min;
            CGContext::translate_ctm(Some(&ctx), (-corner.x).into(), (-corner.y).into());
            face.picture.borrow().iter().for_each(draw);
            if let Some(icon) = face.icon.as_ref().filter(|_| face.waits.get()) {
                icon.drawInRect(ns(Helper::icon(face.at.get())));
            }
        }
        /// The panel never has the keyboard, so every click is a "first" one.
        #[unsafe(method(acceptsFirstMouse:))]
        fn first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }
        #[unsafe(method(mouseDown:))]
        fn down(&self, event: &NSEvent) {
            let (at, r) = (event.locationInWindow(), self.ivars().at.get());
            let at = pos2(r.min.x + at.x as f32, r.max.y - at.y as f32);
            self.ivars().pressed.set(self.ivars().drags.get() && Helper::icon(r).contains(at));
            if Helper::shut(r).contains(at) {
                with(|d, _| d.up.as_mut().map(|up| up.helper.close()));
                later();
            }
        }
        #[unsafe(method(mouseDragged:))]
        fn dragged(&self, event: &NSEvent) {
            let face = self.ivars();
            if !face.pressed.replace(false) {
                return;
            }
            let (Some(app), Some(icon)) = (&face.app, &face.icon) else { return };
            let url = cargo(app);
            let item =
                NSDraggingItem::initWithPasteboardWriter(NSDraggingItem::alloc(), ProtocolObject::from_ref(&*url));
            let place = Helper::icon(face.at.get()).translate(-face.at.get().min.to_vec2());
            // SAFETY: an image is what this call takes.
            unsafe { item.setDraggingFrame_contents(ns(place), Some(icon)) };
            face.dragging.set(true);
            let items = NSArray::from_retained_slice(&[item]);
            self.beginDraggingSessionWithItems_event_source(&items, event, ProtocolObject::from_ref(self));
        }
    }
    // SAFETY: NSView conforms to it.
    unsafe impl NSObjectProtocol for HelperView {}
    // SAFETY: the signatures are those of the protocol.
    unsafe impl NSDraggingSource for HelperView {
        /// A copy, so that no place it is dropped on can move or delete the app.
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn operations(&self, _session: &NSDraggingSession, context: NSDraggingContext) -> NSDragOperation {
            if context == NSDraggingContext::OutsideApplication {
                NSDragOperation::Copy
            } else {
                NSDragOperation::None
            }
        }
        #[unsafe(method(draggingSession:endedAtPoint:operation:))]
        fn ended(&self, _session: &NSDraggingSession, _at: NSPoint, _done: NSDragOperation) {
            self.ivars().dragging.set(false);
            later();
        }
    }
);

/// Shows the card beside a window of its own that stands for System Settings; about 6 s. Main thread.
pub(crate) fn demo(core: &Arc<Core>) -> Res<String> {
    let mtm = MainThreadMarker::new().ok_or_else(unavailable)?;
    let app = bare_app(mtm);
    let grant = Arc::new(parking_lot::Mutex::new(Grant::Denied));
    let answer = grant.clone();
    let _host = Host::start(core, Arc::new(move |_| *answer.lock()), true).ok_or_else(unavailable)?;
    with(|d, _| d.stand_in = true);
    let mut said = String::new();
    let mut check = |name: &str, ok: bool| said += &format!("{} {name}\n", if ok { "PASS" } else { "FAIL" });

    let screen = crate::mac::screens().first().copied().unwrap_or(Rect::ZERO);
    let at = |x: f32, y: f32| unflip(Rect::from_min_size(screen.min + vec2(x, y), vec2(560.0, 260.0)), mtm);
    // SAFETY: Rust owns the window, so closing must not release it.
    let window = unsafe {
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            at(80.0, 120.0),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        );
        window.setReleasedWhenClosed(false);
        window
    };
    window.setTitle(&NSString::from_str("Stands for System Settings"));
    window.orderFrontRegardless();
    let open = |which| core.bus.publish(Event::PermissionPage { which });
    let card = || {
        with(|d, _| {
            let up = d.up.as_ref()?;
            let (panel, view) = up.panel.as_ref().filter(|p| p.0.isVisible())?;
            Some((panel.clone(), view.clone(), up.helper.spoken()))
        })
        .flatten()
    };
    open(Perm::Accessibility);
    pump(&app, 1.5);
    let up = card();
    let below = |r: NSRect| r.origin.y + r.size.height <= window.frame().origin.y;
    check("the card is under the window", up.as_ref().is_some_and(|c| below(c.0.frame())));
    let bundle = with(|d, _| d.app.is_some()) == Some(true);
    let dragged = up.as_ref().is_some_and(|c| c.1.ivars().drags.get());
    check("the icon can be dragged when ALFRED runs from an app bundle", dragged == bundle);
    check("the card takes clicks and has no keyboard", {
        up.as_ref().is_some_and(|c| !c.0.ignoresMouseEvents() && !c.0.isKeyWindow())
    });
    let first = up.map(|c| c.0.frame());
    window.setFrame_display(at(240.0, 180.0), true);
    pump(&app, 0.7);
    check("it follows the window", card().is_some_and(|c| Some(c.0.frame()) != first && below(c.0.frame())));
    *grant.lock() = Grant::Granted;
    pump(&app, 1.6);
    check("it says so when the permission is there", card().is_some_and(|c| c.2.starts_with("All set!")));
    pump(&app, 2.2);
    let gone = || with(|d, _| d.up.is_none() && d.timer.is_none()) == Some(true);
    check("then it goes, and nothing runs any more", gone());
    *grant.lock() = Grant::Denied;
    open(Perm::Microphone);
    pump(&app, 0.8);
    let again = card().is_some_and(|c| c.2.contains("Turn on the switch") && !c.1.ivars().drags.get());
    check("a list that takes no icon gets words", again);
    window.close();
    pump(&app, 0.6);
    check("it goes with the window", gone());
    Ok(said)
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeFileURL};

    #[test]
    fn the_icon_carries_the_app_as_a_file() {
        let app = "/Applications/Al fred.app";
        // SAFETY: a pasteboard of our own, given back below; the user's clipboard is not touched.
        unsafe {
            let board = NSPasteboard::pasteboardWithUniqueName();
            board.clearContents();
            let url = cargo(app);
            let all: Retained<NSArray<ProtocolObject<dyn objc2_app_kit::NSPasteboardWriting>>> =
                NSArray::from_retained_slice(&[ProtocolObject::from_retained(url)]);
            assert!(board.writeObjects(&all));
            let text = board.stringForType(NSPasteboardTypeFileURL).unwrap().to_string();
            let _: () = msg_send![&*board, releaseGlobally];
            assert_eq!(
                NSURL::URLWithString(&NSString::from_str(&text)).unwrap().path().unwrap().to_string(),
                app
            );
        }
    }

    #[test]
    fn a_process_without_a_window_has_no_place() {
        assert_eq!(window_of(-1), None);
    }
}
