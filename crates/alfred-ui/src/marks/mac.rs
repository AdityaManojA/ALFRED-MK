//! The panels the marks are drawn on, never in the way of the mouse and never with the keyboard. Each
//! display has a high one over everything, for what is small, and a low one under menus and system
//! windows, for cards and the spotlight. They exist only while something is up.
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::mpsc::Receiver;

use alfred_core::bus::{Event, EventKind, Role, Subscription};
use alfred_core::keys::shown;
use alfred_core::marks::{Area, Mark, MarkOp};
use alfred_core::{Core, Res};
use block2::RcBlock;
use dispatch2::DispatchQueue;
use egui::{Color32, Pos2, Rect, pos2, vec2};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSEvent, NSEventMask,
    NSEventModifierFlags, NSFloatingWindowLevel, NSFont, NSFontAttributeName, NSFontWeightBold,
    NSFontWeightRegular, NSForegroundColorAttributeName, NSGraphicsContext, NSPanel, NSPopUpMenuWindowLevel,
    NSScreen, NSStringDrawing, NSView, NSWindow, NSWindowCollectionBehavior, NSWindowSharingType,
    NSWindowStyleMask, NSWorkspace, NSWorkspaceActiveSpaceDidChangeNotification,
    NSWorkspaceDidActivateApplicationNotification,
};
use objc2_core_graphics::{CGColor, CGContext};
use objc2_foundation::{
    NSDate, NSDefaultRunLoopMode, NSDictionary, NSNotification, NSPoint, NSRect, NSRunLoop,
    NSRunLoopCommonModes, NSSize, NSString, NSTimer,
};

use super::cards::Button;
use super::draw::{CELL, Prim};
use super::jobs::Jobs;
use super::mac_cards::{CardPanel, pictures};
use super::mac_demo::demo_cards;
use super::mac_notch::keep_out;
use super::mac_orb::Small;
use super::mac_orb_demo::demo_orb;
use super::orb::{Companion, radius};
use super::scene::{COLUMNS, Scene, View, from_event};

/// How far the light of a cell reaches, in points.
const GLOW: f64 = 7.5;

thread_local! {
    /// Main thread only. Never borrowed while AppKit may call back into it.
    static GLASS: RefCell<Option<Glass>> = const { RefCell::new(None) };
    /// This process was the active app during `pump`.
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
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
            EventKind::ConfirmClosed,
            EventKind::Job,
        ];
        let hand_off = move |e: &Event| {
            let _ = tell.send(e.clone());
            DispatchQueue::main().exec_async(tick);
        };
        let mut glass = Glass {
            core: core.clone(),
            events,
            scene: Scene::default(),
            levels: VecDeque::from(vec![0.0; COLUMNS]),
            screens: vec![],
            panes: vec![],
            cards: vec![],
            pictures: pictures(core),
            timer: None,
            photographed,
            on: core.config.flag("screen_marks"),
            orb: Companion::default(),
            orb_panel: None,
            hint: String::new(),
            jobs: Jobs::default(),
            jobs_panel: None,
            asking: false,
            level_at: 0.0,
            stand_in: None,
        };
        glass.settings();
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
pub(super) fn tick() {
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
pub(super) fn with<R>(f: impl FnOnce(&mut Glass, MainThreadMarker) -> R) -> Option<R> {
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
pub(super) struct Glass {
    pub(super) core: Arc<Core>,
    events: Receiver<Event>,
    pub(super) scene: Scene,
    pub(super) levels: VecDeque<f32>,
    pub(super) screens: Vec<Rect>,
    panes: Vec<Pane>,
    /// The only panels that take clicks.
    pub(super) cards: Vec<CardPanel>,
    /// Where pictures of cards go.
    pub(super) pictures: PathBuf,
    timer: Option<Retained<NSTimer>>,
    pub(super) photographed: bool,
    /// The setting `screen_marks`: without it nothing is drawn.
    pub(super) on: bool,
    pub(super) orb: Companion,
    pub(super) orb_panel: Option<Small>,
    pub(super) hint: String,
    pub(super) jobs: Jobs,
    pub(super) jobs_panel: Option<Small>,
    /// A question waits for its Yes or No.
    pub(super) asking: bool,
    level_at: f64,
    /// The demo's own pointer: it must not move the user's.
    pub(super) stand_in: Option<Pos2>,
}
impl Drop for Glass {
    fn drop(&mut self) {
        self.close_small();
        self.clear();
    }
}
impl Glass {
    fn settings(&mut self) {
        let config = &self.core.config;
        self.scene.capsule = keep_out(config);
        self.orb.radius = radius(&config.str("pointer_orb"));
        let key = config.str("global_hotkey");
        self.hint = if key.is_empty() {
            "say \"go to sleep\" to end".into()
        } else {
            format!("{} ends this", shown(&key))
        };
    }
    fn stop_timer(&mut self) {
        if let Some(t) = self.timer.take() {
            t.invalidate();
        }
    }
    fn clear(&mut self) {
        self.stop_timer();
        for panel in self.panes.drain(..).map(|p| p.panel).chain(self.cards.drain(..).map(|c| c.panel)) {
            panel.close();
        }
    }

    fn tick(&mut self, mtm: MainThreadMarker) {
        let (now, screens) = (self.core.clock.mono(), crate::mac::screens());
        let pointer = self.stand_in.unwrap_or_else(|| pointer(&screens));
        let active = NSApplication::sharedApplication(mtm).isActive();
        self.scene.screens.clone_from(&screens);
        self.scene.still = NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
        while let Ok(event) = self.events.try_recv() {
            let on = self.core.config.flag("screen_marks");
            self.on = on;
            self.jobs.event(&event, now);
            self.orb.event(&event, now, &text_width);
            match &event {
                Event::ConfirmRequested { .. } => self.asking = true,
                Event::ConfirmClosed { .. } => self.asking = false,
                Event::ConfigChanged { keys } => {
                    self.settings();
                    if on && keys.iter().any(|k| k == "pointer_orb") {
                        self.orb.preview(now);
                    }
                }
                _ => {}
            }
            if !on && matches!(event, Event::ConfigChanged { .. }) {
                self.scene.apply(MarkOp::Clear { group: String::new() }, now, pointer);
            }
            if matches!(event, Event::Interrupt) {
                self.scene.stop(now);
                continue;
            }
            // With the orb the words show beside it.
            let allowed = on && !active && self.orb.radius.is_none();
            if let Some(op) = from_event(event, self.scene.heard(now), allowed) {
                // The orb itself goes to work.
                let start =
                    if self.orb.is_up(now) && self.orb.radius.is_some() { self.orb.at } else { pointer };
                self.scene.apply(op, now, start);
            }
        }
        self.stop_timer();
        if now >= self.level_at + 0.03 {
            let mic = self.core.meter.mic();
            self.levels.pop_front();
            self.levels.push_back(if mic.is_finite() { mic.clamp(0.0, 1.0) } else { 0.0 });
            self.level_at = now;
        }
        if self.screens != screens {
            self.settings(); // the capsule may be elsewhere now
        }
        self.scene.arrange(now, pointer, &text_width);
        let next = self.scene.next(now);
        if self.screens != screens {
            self.clear();
        }
        self.screens = screens;
        let orb = self.sync_orb(now, pointer, !active, mtm);
        let jobs = self.sync_jobs(now, mtm);
        self.sync_marks(now, pointer, mtm);
        if let Some(wait) = next.into_iter().chain(orb).chain(jobs).min_by(f64::total_cmp) {
            let block = RcBlock::new(|_| tick());
            // SAFETY: the block takes the timer and captures nothing.
            unsafe {
                let timer = NSTimer::timerWithTimeInterval_repeats_block(wait.max(0.001), false, &block);
                NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
                self.timer = Some(timer);
            }
        }
    }
    fn sync_marks(&mut self, now: f64, pointer: Pos2, mtm: MainThreadMarker) {
        if self.scene.is_empty() {
            for p in self.panes.drain(..) {
                p.panel.close();
            }
            return self.sync_cards(now, mtm); // it tells which ones ended
        }
        for low in [true, false] {
            let has = self.scene.has(low);
            if !has {
                self.panes.extract_if(.., |p| p.low == low).for_each(|p| p.panel.close());
            } else if !self.panes.iter().any(|p| p.low == low) {
                let all = NSScreen::screens(mtm);
                let new = all
                    .iter()
                    .zip(&self.screens)
                    .map(|(s, at)| pane(mtm, s.frame(), *at, low, self.photographed));
                self.panes.extend(new);
                // A new low panel must not lie over the cards.
                self.cards.iter().for_each(|c| c.panel.orderFrontRegardless());
            }
        }
        let levels = self.levels.make_contiguous();
        for p in &self.panes {
            let view = View {
                screen: p.screen,
                active: p.screen.contains(pointer),
                levels,
                text_width: &text_width,
            };
            p.canvas.show(self.scene.paint(now, &view, p.low));
        }
        self.sync_cards(now, mtm);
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
    let canvas = canvas(mtm, screen, frame.size);
    panel.setContentView(Some(&canvas));
    panel.orderFrontRegardless();
    Pane { screen, low, panel, canvas }
}
/// A view of `size` that shows the part `screen` of a picture.
pub(super) fn canvas(mtm: MainThreadMarker, screen: Rect, size: NSSize) -> Retained<Canvas> {
    let canvas = Canvas::alloc(mtm).set_ivars((Cell::new(screen), RefCell::default()));
    // SAFETY: NSView's initialiser.
    unsafe { msg_send![super(canvas), initWithFrame: NSRect::new(NSPoint::ZERO, size)] }
}

fn font(size: f32, bold: bool) -> Retained<NSFont> {
    // SAFETY: AppKit's constants.
    let weight = unsafe { if bold { NSFontWeightBold } else { NSFontWeightRegular } };
    NSFont::monospacedSystemFontOfSize_weight(size.into(), weight)
}
pub(super) fn text_width(text: &str, size: f32, bold: bool) -> f32 {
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
        Prim::Clip { rect, of } => {
            CGContext::save_g_state(c);
            CGContext::clip_to_rect(c, ns(*rect));
            of.iter().for_each(draw);
            CGContext::restore_g_state(c);
        }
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
        Prim::Fill { rect, .. } | Prim::Clip { rect, .. } => *rect,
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
    #[ivars = (Cell<Rect>, RefCell<Vec<Prim>>)]
    pub(super) struct Canvas;
    impl Canvas {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let (screen, picture) = self.ivars();
            let Some(ctx) = NSGraphicsContext::currentContext().map(|c| c.CGContext()) else { return };
            let corner = screen.get().min;
            CGContext::translate_ctm(Some(&ctx), (-corner.x).into(), (-corner.y).into());
            picture.borrow().iter().for_each(draw);
        }
        // Only the panel of the jobs lets the mouse get here.
        #[unsafe(method(acceptsFirstMouse:))]
        fn first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }
        #[unsafe(method(mouseDown:))]
        fn down(&self, event: &NSEvent) {
            let (at, r) = (event.locationInWindow(), self.ivars().0.get());
            let at = pos2(r.min.x + at.x as f32, r.max.y - at.y as f32);
            // Told after the borrow: whoever hears it may publish.
            if let Some((bus, event)) = with(|g, _| (g.core.bus.clone(), g.press_job(at))) {
                event.into_iter().for_each(|e| bus.publish(e));
                DispatchQueue::main().exec_async(tick);
            }
        }
    }
);
impl Canvas {
    /// Another part of the picture: all of it is drawn again.
    pub(super) fn place(&self, screen: Rect) {
        if self.ivars().0.replace(screen) != screen {
            self.setNeedsDisplay(true);
        }
    }
    /// For the demo.
    pub(super) fn picture(&self) -> Vec<Prim> {
        self.ivars().1.borrow().clone()
    }
    /// All its text, for the demo.
    pub(super) fn words(&self) -> String {
        fn all(prims: &[Prim]) -> Vec<String> {
            let text = |p: &Prim| match p {
                Prim::Text { text, .. } => vec![text.clone()],
                Prim::Clip { of, .. } => all(of),
                _ => vec![],
            };
            prims.iter().flat_map(text).collect()
        }
        all(&self.ivars().1.borrow()).join(" ")
    }
    /// Redraws only what differs from the last picture.
    pub(super) fn show(&self, picture: Vec<Prim>) {
        let (screen, old) = self.ivars();
        let old = old.replace(picture);
        let new = self.ivars().1.borrow();
        let changed = old.iter().filter(|p| !new.contains(p)).chain(new.iter().filter(|p| !old.contains(p)));
        let dirty = changed.map(reach).fold(Rect::NOTHING, |a, b| a.union(b));
        if dirty.is_positive() {
            self.setNeedsDisplayInRect(ns(dirty.translate(-screen.get().min.to_vec2())));
        }
    }
}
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
        ACTIVE.set(ACTIVE.get() || app.isActive());
    }
    ACTIVE.set(ACTIVE.get() || app.isActive());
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

/// Shows every mark, card and control once, then the orb and a job. Says what it found out about focus and clicks.
pub(crate) fn demo(core: &Arc<Core>) -> Res<String> {
    let mtm = MainThreadMarker::new().ok_or_else(unavailable)?;
    let app = bare_app(mtm);
    let _host = Host::start(core, true).ok_or_else(unavailable)?;

    let screen = crate::mac::screens().first().copied().unwrap_or(Rect::ZERO);
    // Every window a click at `p` could go to, from the top; the lock screen may lie over all.
    let under = |p: Pos2| -> Vec<isize> {
        let p = unflip(Rect::from_min_size(p, vec2(0.0, 0.0)), mtm).origin;
        let below = |n: &isize| {
            let n = NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(p, *n, mtm);
            (n > 0).then_some(n)
        };
        std::iter::successors(below(&0), below).take(64).collect::<Vec<_>>()
    };
    let mut said = String::new();
    let mut check = |name: &str, ok: bool| said += &format!("{} {name}\n", if ok { "PASS" } else { "FAIL" });
    if std::env::var_os("ALFRED_DEMO").is_some_and(|v| v == "orb") {
        demo_orb(core, &app, &under, &mut check); // 20 s of the user's screen, not 50
        check("ALFRED never became the app in front", !ACTIVE.get());
        return Ok(said);
    }
    let actor = core.clone();
    core.workers.spawn("overlay-demo", Box::new(move || play(&actor, screen)));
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
    let close = with(|g, _| {
        let at = g.scene.button("demo/card", Button::Close, g.core.clock.mono(), &text_width)?;
        Some((at, g.cards.first()?.panel.windowNumber()))
    });
    check("the card's x takes the click", close.flatten().is_some_and(|(at, n)| under(at).contains(&n)));
    check("no panel has the keyboard", panels.iter().all(|p| !p.isKeyWindow()) && !app.isActive());
    pump(&app, 2.2);
    check(
        "everything is gone at the end",
        with(|g, _| g.panes.is_empty() && g.cards.is_empty()) == Some(true),
    );
    demo_cards(core, &app, &under, &mut check);
    demo_orb(core, &app, &under, &mut check);
    check("ALFRED never became the app in front", !ACTIVE.get());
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

    use super::super::mac_cards::{bitmap, png};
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
            scene.screens = vec![screen];
            scene.arrange(now, Pos2::ZERO, &text_width);
            let mut picture_of = [true, false].map(|low| scene.paint(now, &view, low)).concat();
            picture_of.extend(scene.frames(now, &text_width).into_iter().flat_map(|f| f.prims));
            let changed = picture(&picture_of, screen, name);
            assert!(changed > 1000, "{name}: only {changed} pixels were drawn");
        }
    }

    /// Paints over a page that is white on its left half (the caption is on both); returns how many
    /// pixels changed.
    fn picture(prims: &[Prim], screen: Rect, name: &str) -> usize {
        let left = Rect::from_min_max(screen.min, pos2(screen.center().x, screen.max.y));
        let page = [(screen, Color32::from_gray(40)), (left, Color32::WHITE)];
        let page = page.map(|(rect, colour)| Prim::Fill { rect, colour });
        let whole = [&page[..], prims].concat();
        let bytes = |prims: &[Prim]| {
            let rep = bitmap(prims, screen).unwrap();
            let size = (rep.pixelsWide() * rep.pixelsHigh() * 4) as usize;
            // SAFETY: the picture has that many bytes and lives in `rep`.
            unsafe { std::slice::from_raw_parts(rep.bitmapData(), size) }.to_vec()
        };
        if let Some(folder) = std::env::var_os("ALFRED_MARKS_OUT") {
            let file = std::path::Path::new(&folder).join(format!("{name}.png"));
            std::fs::write(file, png(&whole, screen).unwrap()).unwrap();
        }
        let (before, after) = (bytes(&page), bytes(&whole));
        before.chunks(4).zip(after.chunks(4)).filter(|(a, b)| a != b).count()
    }
}
