//! The panels the marks are drawn on, never in the way of the mouse and never with the keyboard. Each
//! display has a high one over everything, for what is small, and a low one under menus and system
//! windows, for cards and the spotlight. They exist only while something is up.
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::mpsc::Receiver;

use alfred_core::bus::{Event, EventKind, Role, Subscription};
use alfred_core::marks::{Area, Mark, MarkOp};
use alfred_core::{Core, Res};
use block2::RcBlock;
use dispatch2::DispatchQueue;
use egui::{Color32, Pos2, Rect, pos2, vec2};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSEvent, NSEventMask,
    NSEventModifierFlags, NSFloatingWindowLevel, NSFont, NSFontAttributeName, NSFontWeightBold,
    NSFontWeightRegular, NSForegroundColorAttributeName, NSGraphicsContext, NSPanel, NSPopUpMenuWindowLevel,
    NSScreen, NSStringDrawing, NSTrackingArea, NSTrackingAreaOptions, NSView, NSWindow,
    NSWindowCollectionBehavior, NSWindowSharingType, NSWindowStyleMask, NSWorkspace,
    NSWorkspaceActiveSpaceDidChangeNotification, NSWorkspaceDidActivateApplicationNotification,
};
use objc2_core_graphics::{CGColor, CGContext};
use objc2_foundation::{
    NSDate, NSDefaultRunLoopMode, NSDictionary, NSNotification, NSPoint, NSRect, NSRunLoop,
    NSRunLoopCommonModes, NSSize, NSString, NSTimer,
};

use super::draw::{CELL, Prim};
use super::scene::{COLUMNS, Scene, View, from_event};

/// How far the light of a cell reaches, in points.
const GLOW: f64 = 7.5;

thread_local! {
    /// Main thread only. Never borrowed while AppKit may call back into it.
    static GLASS: RefCell<Option<Glass>> = const { RefCell::new(None) };
}

/// Listens until dropped.
pub(crate) struct Host {
    _sub: Subscription,
    watch: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
}
impl Host {
    /// Main thread only. `photographed`: screenshots show the marks (the demo); ALFRED_MARKS_PHOTO=1
    /// in the environment does the same, for tests.
    pub(crate) fn start(core: &Arc<Core>, photographed: bool) -> Option<Self> {
        MainThreadMarker::new()?;
        let photographed = photographed || std::env::var_os("ALFRED_MARKS_PHOTO").is_some_and(|v| v == "1");
        let (tell, events) = std::sync::mpsc::channel();
        let kinds = [
            EventKind::Marks,
            EventKind::Transcript,
            EventKind::StateChanged,
            EventKind::ConfigChanged,
            EventKind::Interrupt,
            EventKind::ShuttingDown,
            EventKind::ConfirmRequested,
        ];
        let hand_off = move |e: &Event| {
            let _ = tell.send(e.clone());
            DispatchQueue::main().exec_async(tick);
        };
        let glass = Glass {
            core: core.clone(),
            events,
            scene: Scene::default(),
            levels: VecDeque::from(vec![0.0; COLUMNS]),
            screens: vec![],
            panes: vec![],
            close: None,
            timer: None,
            photographed,
        };
        GLASS.set(Some(glass));
        let moved = RcBlock::new(|_: NonNull<NSNotification>| DispatchQueue::main().exec_async(moved));
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        // SAFETY: AppKit's constants; the block captures nothing.
        let watch = unsafe {
            [NSWorkspaceDidActivateApplicationNotification, NSWorkspaceActiveSpaceDidChangeNotification]
                .map(|name| center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &moved))
        };
        Some(Self { _sub: core.bus.subscribe(&kinds, Arc::new(hand_off)), watch: watch.into() })
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        for token in self.watch.drain(..) {
            // SAFETY: the centre gave out this token.
            unsafe { center.removeObserver((*token).as_ref()) };
        }
        drop(GLASS.take());
    }
}

/// From the bus and from the timer.
fn tick() {
    with(|glass, mtm| glass.tick(mtm));
}
/// Another app or Space came to the front.
fn moved() {
    with(|glass, mtm| {
        glass.tick(mtm); // what was sent before the change
        glass.scene.moved(glass.core.clock.mono());
        glass.tick(mtm);
    });
}
fn with<R>(f: impl FnOnce(&mut Glass, MainThreadMarker) -> R) -> Option<R> {
    let mtm = MainThreadMarker::new()?;
    // A second borrow would abort the process inside an AppKit callback; losing one pass is harmless.
    GLASS.with(|g| g.try_borrow_mut().ok()?.as_mut().map(|g| f(g, mtm)))
}

struct Pane {
    screen: Rect,
    low: bool,
    panel: Retained<Glazing>,
    canvas: Retained<Canvas>,
}
struct Glass {
    core: Arc<Core>,
    events: Receiver<Event>,
    scene: Scene,
    levels: VecDeque<f32>,
    screens: Vec<Rect>,
    panes: Vec<Pane>,
    /// The only part that takes clicks: the x of the card.
    close: Option<(Rect, Retained<Glazing>)>,
    timer: Option<Retained<NSTimer>>,
    photographed: bool,
}
impl Drop for Glass {
    fn drop(&mut self) {
        self.clear();
    }
}
impl Glass {
    fn clear(&mut self) {
        if let Some(t) = self.timer.take() {
            t.invalidate();
        }
        for panel in self.panes.drain(..).map(|p| p.panel).chain(self.close.take().map(|c| c.1)) {
            panel.close();
        }
    }

    fn tick(&mut self, mtm: MainThreadMarker) {
        let (now, screens) = (self.core.clock.mono(), crate::mac::screens());
        let pointer = pointer(&screens);
        self.scene.screens.clone_from(&screens);
        self.scene.still = NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
        while let Ok(event) = self.events.try_recv() {
            let on = self.core.config.flag("screen_marks");
            if !on && matches!(event, Event::ConfigChanged { .. }) {
                self.scene.apply(MarkOp::Clear { group: String::new() }, now, pointer);
            }
            let allowed = on && !NSApplication::sharedApplication(mtm).isActive();
            if let Some(op) = from_event(event, self.scene.heard(now), allowed) {
                self.scene.apply(op, now, pointer);
            }
        }
        if let Some(t) = self.timer.take() {
            t.invalidate();
        }
        let next = self.scene.next(now);
        if self.scene.is_empty() {
            return self.clear();
        }
        if self.screens != screens {
            self.clear();
        }
        for low in [true, false] {
            let has = self.scene.has(low);
            if !has {
                self.panes.extract_if(.., |p| p.low == low).for_each(|p| p.panel.close());
            } else if !self.panes.iter().any(|p| p.low == low) {
                let all = NSScreen::screens(mtm);
                let new =
                    all.iter().zip(&screens).map(|(s, at)| pane(mtm, s.frame(), *at, low, self.photographed));
                self.panes.extend(new);
            }
        }
        self.screens = screens;
        if self.scene.heard(now) {
            let mic = self.core.meter.mic();
            self.levels.pop_front();
            self.levels.push_back(if mic.is_finite() { mic.clamp(0.0, 1.0) } else { 0.0 });
        }
        let levels = self.levels.make_contiguous();
        let mut close = None;
        for p in &self.panes {
            let view = View {
                screen: p.screen,
                active: p.screen.contains(pointer),
                levels,
                text_width: &text_width,
            };
            p.canvas.show(self.scene.paint(now, &view, p.low));
            close = close.or(self.scene.close_box(now, &view));
        }
        self.place_close(close, mtm);
        if let Some(wait) = next {
            let block = RcBlock::new(|_| tick());
            // SAFETY: the block takes the timer and captures nothing.
            unsafe {
                let timer = NSTimer::timerWithTimeInterval_repeats_block(wait.max(0.001), false, &block);
                NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
                self.timer = Some(timer);
            }
        }
    }

    fn place_close(&mut self, at: Option<Rect>, mtm: MainThreadMarker) {
        if self.close.as_ref().map(|c| c.0) == at {
            return;
        }
        if let Some((_, panel)) = self.close.take() {
            panel.close();
        }
        self.scene.hot = false;
        self.close = at.map(|at| {
            let panel = glazing(mtm, unflip(at, mtm), true, self.photographed);
            // Clicks go through a window that is fully clear.
            panel.setBackgroundColor(Some(&NSColor::colorWithWhite_alpha(0.0, 0.02)));
            panel.setIgnoresMouseEvents(false);
            let size = NSSize::new(at.width().into(), at.height().into());
            let button = CloseButton::alloc(mtm).set_ivars(());
            // SAFETY: NSView's initialiser; the button lives as long as its tracking area.
            let button: Retained<CloseButton> =
                unsafe { msg_send![super(button), initWithFrame: NSRect::new(NSPoint::ZERO, size)] };
            let options = NSTrackingAreaOptions::MouseEnteredAndExited | NSTrackingAreaOptions::ActiveAlways;
            let area = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(
                    NSTrackingArea::alloc(),
                    button.bounds(),
                    options,
                    Some(&button),
                    None,
                )
            };
            button.addTrackingArea(&area);
            panel.setContentView(Some(&button));
            panel.orderFrontRegardless();
            (at, panel)
        });
    }
}

/// The pointer, in points of the desktop.
pub(super) fn pointer(screens: &[Rect]) -> Pos2 {
    let (p, top) = (NSEvent::mouseLocation(), screens.first().map_or(0.0, |s| s.height()));
    pos2(p.x as f32, top - p.y as f32)
}
/// Desktop points to AppKit's, whose origin is the bottom left of the main display.
pub(super) fn unflip(r: Rect, mtm: MainThreadMarker) -> NSRect {
    let top = NSScreen::screens(mtm).firstObject().map_or(0.0, |s| s.frame().size.height);
    let size = NSSize::new(r.width().into(), r.height().into());
    NSRect::new(NSPoint::new(r.min.x.into(), top - f64::from(r.max.y)), size)
}

pub(super) fn glazing(
    mtm: MainThreadMarker,
    frame: NSRect,
    low: bool,
    photographed: bool,
) -> Retained<Glazing> {
    let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
    let this = Glazing::alloc(mtm).set_ivars(Cell::new(false));
    // SAFETY: NSPanel's designated initialiser; Rust owns the panel, so closing must not release it.
    let panel: Retained<Glazing> = unsafe {
        let panel: Retained<Glazing> = msg_send![
            super(this),
            initWithContentRect: frame,
            styleMask: style,
            backing: NSBackingStoreType::Buffered,
            defer: false
        ];
        panel.setReleasedWhenClosed(false);
        panel
    };
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setHasShadow(false);
    // High: over open menus, whose items are ringed. Low: under any question macOS asks.
    panel.setLevel(if low { NSFloatingWindowLevel } else { NSPopUpMenuWindowLevel + 1 });
    panel.setHidesOnDeactivate(false);
    panel.setIgnoresMouseEvents(true);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    if !photographed {
        // shortcut: a newer capture path may ignore this and see the marks; they live seconds.
        panel.setSharingType(NSWindowSharingType::None);
    }
    panel
}
fn pane(mtm: MainThreadMarker, frame: NSRect, screen: Rect, low: bool, photographed: bool) -> Pane {
    let panel = glazing(mtm, frame, low, photographed);
    let canvas = Canvas::alloc(mtm).set_ivars((screen, RefCell::default()));
    // SAFETY: NSView's initialiser.
    let canvas: Retained<Canvas> =
        unsafe { msg_send![super(canvas), initWithFrame: NSRect::new(NSPoint::ZERO, frame.size)] };
    panel.setContentView(Some(&canvas));
    panel.orderFrontRegardless();
    Pane { screen, low, panel, canvas }
}

fn font(size: f32, bold: bool) -> Retained<NSFont> {
    // SAFETY: AppKit's constants.
    let weight = unsafe { if bold { NSFontWeightBold } else { NSFontWeightRegular } };
    NSFont::monospacedSystemFontOfSize_weight(size.into(), weight)
}
fn text_width(text: &str, size: f32, bold: bool) -> f32 {
    let font = font(size, bold);
    if text.is_ascii() {
        return text.len() as f32 * font.maximumAdvancement().width as f32;
    }
    // SAFETY: the attribute has the type AppKit expects.
    let size = unsafe {
        let attributes = NSDictionary::from_slices(&[NSFontAttributeName], &[&*font as &AnyObject]);
        NSString::from_str(text).sizeWithAttributes(Some(&attributes))
    };
    size.width as f32
}
/// (red, green, blue, alpha), not premultiplied.
pub(super) fn parts(c: Color32) -> [f64; 4] {
    c.to_srgba_unmultiplied().map(|v| f64::from(v) / 255.0)
}
pub(super) fn draw(prim: &Prim) {
    let Some(ctx) = NSGraphicsContext::currentContext().map(|c| c.CGContext()) else { return };
    let c = Some(&*ctx);
    let fill = |colour: Color32| {
        let [r, g, b, a] = parts(colour);
        CGContext::set_rgb_fill_color(c, r, g, b, a);
    };
    match prim {
        Prim::Fill { rect, colour } => {
            fill(*colour);
            CGContext::fill_rect(c, ns(*rect));
        }
        Prim::Cells { at, size, colour, glow } => {
            CGContext::save_g_state(c);
            fill(*colour);
            if *glow {
                let light = CGColor::new_srgb(1.0, 1.0, 1.0, 0.5);
                // Past the dark bed. The blur is in pixels, whatever the scale of the display.
                let blur = GLOW * CGContext::ctm(c).a.abs();
                CGContext::set_shadow_with_color(c, NSSize::ZERO, blur, Some(&light));
            }
            let square = |k: &(i32, i32)| {
                let at = pos2(k.0 as f32 * CELL, k.1 as f32 * CELL);
                ns(Rect::from_min_size(at, vec2(*size, *size)))
            };
            let squares: Vec<NSRect> = at.iter().map(square).collect();
            // SAFETY: the pointer and the count are of one live vector.
            unsafe { CGContext::fill_rects(c, squares.as_ptr(), squares.len()) };
            CGContext::restore_g_state(c);
        }
        Prim::Text { at, text, size, colour, bold } => {
            let [r, g, b, a] = parts(*colour);
            let colour = NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a);
            // SAFETY: both attributes have the types AppKit expects.
            unsafe {
                let attributes = NSDictionary::from_slices(
                    &[NSFontAttributeName, NSForegroundColorAttributeName],
                    &[&*font(*size, *bold) as &AnyObject, &colour],
                );
                let at = NSPoint::new(at.x.into(), at.y.into());
                NSString::from_str(text).drawAtPoint_withAttributes(at, Some(&attributes));
            }
        }
    }
}
pub(super) fn ns(r: Rect) -> NSRect {
    NSRect::new(
        NSPoint::new(r.min.x.into(), r.min.y.into()),
        NSSize::new(r.width().into(), r.height().into()),
    )
}
/// Everything `prim` touches, its glow included.
fn reach(prim: &Prim) -> Rect {
    match prim {
        Prim::Fill { rect, .. } => *rect,
        Prim::Cells { at, .. } => {
            let mut r = Rect::NOTHING;
            for (x, y) in at {
                r.extend_with(pos2(*x as f32, *y as f32) * CELL);
            }
            Rect::from_min_max(r.min, r.max + vec2(CELL, CELL)).expand(GLOW as f32 + CELL)
        }
        Prim::Text { at, text, size, bold, .. } => {
            Rect::from_min_size(*at, vec2(text_width(text, *size, *bold), size * 1.5)).expand(4.0)
        }
    }
}

define_class!(
    /// A panel that takes the keyboard only when told to, and never the front from the user's app.
    // SAFETY: NSPanel may be subclassed; the overrides answer a question or pass the event on.
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Cell<bool>]
    pub(super) struct Glazing;
    impl Glazing {
        #[unsafe(method(canBecomeKeyWindow))]
        fn key(&self) -> bool {
            self.ivars().get()
        }
        #[unsafe(method(canBecomeMainWindow))]
        fn main(&self) -> bool {
            false
        }
        /// Alfred's menu has no Edit commands, so a text field here gets them this way.
        #[unsafe(method(performKeyEquivalent:))]
        fn key_equivalent(&self, event: &NSEvent) -> bool {
            let command = event.modifierFlags().contains(NSEventModifierFlags::Command);
            let key = event.charactersIgnoringModifiers().filter(|_| command).map(|k| k.to_string());
            let action = match key.as_deref() {
                Some("v") => sel!(paste:),
                Some("c") => sel!(copy:),
                Some("x") => sel!(cut:),
                Some("a") => sel!(selectAll:),
                // SAFETY: NSPanel's own method, with its argument.
                _ => return unsafe { msg_send![super(self), performKeyEquivalent: event] },
            };
            // SAFETY: all four take the sender and return nothing.
            unsafe { NSApplication::sharedApplication(self.mtm()).sendAction_to_from(action, None, None) }
        }
    }
);
define_class!(
    /// Shows one picture: the display it covers, and what is on it.
    // SAFETY: NSView may be subclassed; there is no Drop.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = (Rect, RefCell<Vec<Prim>>)]
    struct Canvas;
    impl Canvas {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let (screen, picture) = self.ivars();
            let Some(ctx) = NSGraphicsContext::currentContext().map(|c| c.CGContext()) else { return };
            CGContext::translate_ctm(Some(&ctx), (-screen.min.x).into(), (-screen.min.y).into());
            picture.borrow().iter().for_each(draw);
        }
    }
);
impl Canvas {
    /// Redraws only what differs from the last picture.
    fn show(&self, picture: Vec<Prim>) {
        let (screen, old) = self.ivars();
        let old = old.replace(picture);
        let new = self.ivars().1.borrow();
        let changed = old.iter().filter(|p| !new.contains(p)).chain(new.iter().filter(|p| !old.contains(p)));
        let dirty = changed.map(reach).fold(Rect::NOTHING, |a, b| a.union(b));
        if dirty.is_positive() {
            self.setNeedsDisplayInRect(ns(dirty.translate(-screen.min.to_vec2())));
        }
    }
}
define_class!(
    // SAFETY: NSView may be subclassed; there is no Drop.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    struct CloseButton;
    impl CloseButton {
        /// The panel never has the keyboard, so every click is a "first" one.
        #[unsafe(method(acceptsFirstMouse:))]
        fn first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }
        #[unsafe(method(mouseDown:))]
        fn down(&self, _event: &NSEvent) {
            with(|glass, _| glass.scene.close_card(glass.core.clock.mono()));
            // Later: this view is inside the panel that the next pass closes.
            DispatchQueue::main().exec_async(tick);
        }
        #[unsafe(method(mouseEntered:))]
        fn entered(&self, _event: &NSEvent) {
            with(|glass, _| glass.scene.hot = true);
            DispatchQueue::main().exec_async(tick);
        }
        #[unsafe(method(mouseExited:))]
        fn exited(&self, _event: &NSEvent) {
            with(|glass, _| glass.scene.hot = false);
            DispatchQueue::main().exec_async(tick);
        }
    }
);

pub(super) fn unavailable() -> alfred_core::AlfredError {
    alfred_core::AlfredError::internal("The overlay needs the main thread.")
}
/// This process as an app without a Dock icon, for a run without Alfred's window.
pub(super) fn bare_app(mtm: MainThreadMarker) -> Retained<NSApplication> {
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.finishLaunching();
    app
}
/// Handles events for `secs`: by hand, so the card's x works without a window too.
pub(super) fn pump(app: &NSApplication, secs: f64) {
    let end = NSDate::dateWithTimeIntervalSinceNow(secs);
    // SAFETY: Foundation's constant.
    let mode = unsafe { NSDefaultRunLoopMode };
    while let Some(e) =
        app.nextEventMatchingMask_untilDate_inMode_dequeue(NSEventMask::Any, Some(&end), mode, true)
    {
        app.sendEvent(&e);
    }
}

/// Shows the marks that `job` makes on a worker thread; they stay for `hold` seconds after it, or as long
/// as they live.
pub(crate) fn during(core: &Arc<Core>, hold: f64, job: Box<dyn FnOnce() + Send>) -> Res<()> {
    let mtm = MainThreadMarker::new().ok_or_else(unavailable)?;
    let app = bare_app(mtm);
    let _host = Host::start(core, false).ok_or_else(unavailable)?;
    let (tell, done) = std::sync::mpsc::channel::<()>();
    let work = move || {
        let _tell = tell; // dropped at the end of the job, also when it panics
        job();
    };
    core.workers.spawn("marks-job", Box::new(work));
    while matches!(done.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) {
        pump(&app, 0.05);
    }
    pump(&app, hold);
    Ok(())
}

/// Shows every mark once, about 13 s, through the real channel. Says what it found out about focus and
/// clicks.
pub(crate) fn demo(core: &Arc<Core>) -> Res<String> {
    let mtm = MainThreadMarker::new().ok_or_else(unavailable)?;
    let app = bare_app(mtm);
    let front = || NSWorkspace::sharedWorkspace().frontmostApplication().map(|a| a.processIdentifier());
    let before = front();
    let _host = Host::start(core, true).ok_or_else(unavailable)?;

    let screen = crate::mac::screens().first().copied().unwrap_or(Rect::ZERO);
    let actor = core.clone();
    core.workers.spawn("overlay-demo", Box::new(move || play(&actor, screen)));

    // Every window a click at `p` could go to, from the top; the lock screen may lie over all.
    let under = |p: Pos2| {
        let p = unflip(Rect::from_min_size(p, vec2(0.0, 0.0)), mtm).origin;
        let below = |n: &isize| {
            let n = NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(p, *n, mtm);
            (n > 0).then_some(n)
        };
        std::iter::successors(below(&0), below).take(64).collect::<Vec<_>>()
    };
    let mut said = String::new();
    let mut check = |name: &str, ok: bool| said += &format!("{} {name}\n", if ok { "PASS" } else { "FAIL" });
    pump(&app, 1.5);
    let seen = with(|g, _| {
        let panels: Vec<_> = g.panes.iter().map(|p| p.panel.clone()).collect();
        let painted = g.panes.first().and_then(|p| p.canvas.ivars().1.borrow().first().map(reach));
        (panels, painted.map(|r| r.left_center() + vec2(12.0, 0.0)))
    });
    let (mut panels, painted) = seen.unwrap_or_default();
    check("a panel is on the screen", !panels.is_empty() && panels.iter().all(|p| p.isVisible()));
    check("the panels ignore the mouse", panels.iter().all(|p| p.ignoresMouseEvents()));
    check(
        "a click on a mark reaches the window below",
        painted.is_some_and(|p| panels.iter().all(|w| !under(p).contains(&w.windowNumber()))),
    );
    pump(&app, 9.5);
    panels
        .extend(with(|g, _| g.panes.iter().map(|p| p.panel.clone()).collect::<Vec<_>>()).unwrap_or_default());
    let close =
        with(|g, _| g.close.as_ref().map(|(at, panel)| (at.center(), panel.windowNumber()))).flatten();
    check("the card's x takes the click", close.is_some_and(|(at, number)| under(at).contains(&number)));
    check("no panel has the keyboard", panels.iter().all(|p| !p.isKeyWindow()) && !app.isActive());
    pump(&app, 2.2);
    check(
        "everything is gone at the end",
        with(|g, _| g.panes.is_empty() && g.close.is_none()) == Some(true),
    );
    check("the app in front did not change", front() == before);
    Ok(said)
}

/// (seconds to wait first, id, mark, seconds to show)
fn play(core: &Core, screen: Rect) {
    let c = screen.center();
    let area = |x: f32, y: f32, w: f32, h: f32| Area { x: c.x + x, y: c.y + y, w, h };
    let put = |wait: f64, id: &str, mark: Mark, secs: f32| {
        core.clock.wait(wait, &Default::default());
        core.bus.publish(Event::Marks { op: MarkOp::Put { id: id.into(), mark, secs } });
    };
    let text = String::from;
    let button = area(-420.0, -250.0, 96.0, 30.0);
    put(0.0, "demo/ring", Mark::Ring { at: button, tag: text("Format") }, 4.0);
    put(0.5, "demo/caption", Mark::Caption { text: text("First, open the Format menu.") }, 5.5);
    let sentence = "How do I turn this into a table?";
    let ends: Vec<usize> = sentence.match_indices(' ').map(|(i, _)| i).chain([sentence.len()]).collect();
    for (i, end) in ends.iter().enumerate() {
        let is_final = i + 1 == ends.len();
        let heard = Event::Transcript { role: Role::User, text: sentence[..*end].into(), is_final };
        core.bus.publish(heard);
        for _ in 0..8 {
            let t = core.clock.mono() as f32;
            core.meter.set_mic(0.5 + 0.3 * (t * 9.0).sin() + 0.2 * (t * 23.0).sin());
            core.clock.wait(0.033, &Default::default());
        }
    }
    core.meter.set_mic(0.0);
    // 2.6 s so far.
    put(0.0, "demo/hover", Mark::Hover { at: area(-180.0, -250.0, 120.0, 30.0), tag: text("Table") }, 3.4);
    put(0.6, "demo/frame", Mark::Frame { at: area(60.0, -260.0, 240.0, 120.0), tag: text("Preview") }, 2.8);
    put(0.1, "demo/under", Mark::Underline { at: area(-420.0, -130.0, 230.0, 20.0) }, 2.7);
    put(0.1, "demo/high", Mark::Highlight { at: area(-420.0, -70.0, 330.0, 24.0) }, 2.6);
    for n in 1..=3u8 {
        let at = area(-420.0 + 130.0 * f32::from(n - 1), 10.0, 90.0, 30.0);
        put(0.1, &format!("demo/number{n}"), Mark::Number { at, n }, 2.2);
    }
    let arrow = Mark::Arrow { at: area(60.0, -90.0, 90.0, 30.0) };
    put(0.1, "demo/arrow", arrow, 2.1);
    let word = area(-420.0, -100.0, 300.0, 60.0);
    put(3.0, "demo/spot", Mark::Spotlight { at: word }, 4.6);
    let lines = [
        "A pivot table groups rows that share a value.",
        "Drag a column to Rows, another to Values.",
        "Nothing in your sheet changes.",
    ];
    let card = Mark::Card {
        title: text("What a pivot table does"),
        lines: lines.map(text).to_vec(),
        beside: Some(word),
    };
    put(0.6, "demo/card", card, 30.0);
    core.clock.wait(3.9, &Default::default());
    core.bus.publish(Event::Marks { op: MarkOp::Clear { group: "demo/".into() } });
}

#[cfg(test)]
mod tests {
    use alfred_core::bus::EventKind;
    use alfred_core::testkit::TestBed;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSDeviceRGBColorSpace};

    use super::*;

    /// Draws the marks of the demo with the real CoreGraphics code, but into pictures: no window. With
    /// ALFRED_MARKS_OUT set to a folder they are kept there as PNG, to be looked at.
    #[test]
    fn the_demo_draws_into_a_picture() {
        let bed = TestBed::new();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1710.0, 1112.0));
        play(&bed.core, screen);
        let marks = bed.seen(EventKind::Marks).into_iter().filter_map(|e| match e {
            Event::Marks { op: MarkOp::Put { id, mark, .. } } => Some((id, mark)),
            _ => None,
        });
        let marks: Vec<_> = marks.collect();
        let levels: Vec<f32> = (0..COLUMNS).map(|i| 0.5 + 0.5 * (i as f32 * 0.8).sin()).collect();
        let view = View { screen, active: true, levels: &levels, text_width: &text_width };
        let late = |id: &str| id.ends_with("spot") || id.ends_with("card");
        for (name, now, second) in [
            ("glide", 0.25, false),
            ("draw", 0.5, false),
            ("marks", 1.6, false),
            ("fade", 20.1, false),
            ("answer", 2.5, true),
        ] {
            let mut scene = Scene::default();
            for (id, mark) in marks.iter().filter(|(id, _)| late(id) == second) {
                let op = MarkOp::Put { id: id.clone(), mark: mark.clone(), secs: 20.0 };
                scene.apply(op, 0.0, pos2(1200.0, 900.0));
            }
            if !second {
                let text = "How do I turn this into a table?".into();
                let op =
                    MarkOp::Put { id: "heard".into(), mark: Mark::Heard { text, done: false }, secs: 20.0 };
                scene.apply(op, 0.0, Pos2::ZERO);
            }
            let picture_of = [true, false].map(|low| scene.paint(now, &view, low)).concat();
            let changed = picture(&picture_of, screen, name);
            assert!(changed > 1000, "{name}: only {changed} pixels were drawn");
        }
    }

    /// Paints at 2x over a page that is white on its left half (the caption is on both); returns how many pixels changed.
    fn picture(prims: &[Prim], screen: Rect, name: &str) -> usize {
        let (w, h) = (screen.width() as isize * 2, screen.height() as isize * 2);
        // SAFETY: null planes let AppKit allocate; the sizes match 8-bit RGBA.
        let rep = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(), std::ptr::null_mut(), w, h, 8, 4, true, false,
                NSDeviceRGBColorSpace, w * 4, 32,
            )
        }
        .unwrap();
        let plain = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep).unwrap().CGContext();
        CGContext::translate_ctm(Some(&plain), 0.0, h as f64);
        CGContext::scale_ctm(Some(&plain), 2.0, -2.0);
        NSGraphicsContext::saveGraphicsState_class();
        let flipped = NSGraphicsContext::graphicsContextWithCGContext_flipped(&plain, true);
        NSGraphicsContext::setCurrentContext(Some(&flipped));
        let left = Rect::from_min_max(screen.min, pos2(screen.center().x, screen.max.y));
        draw(&Prim::Fill { rect: screen, colour: Color32::from_gray(40) });
        draw(&Prim::Fill { rect: left, colour: Color32::WHITE });
        // SAFETY: the picture is w * h * 4 bytes and lives in `rep`.
        let bytes = || unsafe { std::slice::from_raw_parts(rep.bitmapData(), (w * h * 4) as usize) }.to_vec();
        let before = bytes();
        prims.iter().for_each(draw);
        let after = bytes();
        NSGraphicsContext::restoreGraphicsState_class();
        if let Some(folder) = std::env::var_os("ALFRED_MARKS_OUT") {
            // SAFETY: no properties are passed.
            let png = unsafe {
                rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
            };
            let file = std::path::Path::new(&folder).join(format!("{name}.png"));
            std::fs::write(file, png.unwrap().to_vec()).unwrap();
        }
        before.chunks(4).zip(after.chunks(4)).filter(|(a, b)| a != b).count()
    }
}
