//! The panel of the capsule at the notch. It hangs below the notch; a second one lies behind the notch, so
//! that no gap shows at its round corners and the pointer can be pushed up against it. Nothing polls: the
//! timer runs only while something moves.
use std::cell::RefCell;
use std::collections::VecDeque;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::mpsc::Receiver;

use alfred_core::Core;
use alfred_core::bus::{Event, EventKind, Subscription};
use alfred_core::config::Config;
use block2::RcBlock;
use dispatch2::DispatchQueue;
use egui::{Color32, Pos2, Rect, pos2, vec2};
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplicationDidChangeScreenParametersNotification, NSBezierPath, NSColor, NSEvent, NSGraphicsContext,
    NSScreen, NSStatusWindowLevel, NSTrackingArea, NSTrackingAreaOptions, NSView, NSWorkspace,
};
use objc2_core_graphics::{CGContext, CGDisplayIsBuiltin};
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSNumber, NSPoint, NSRect, NSRunLoop, NSRunLoopCommonModes,
    NSString, NSTimer,
};

use super::mac::{Glazing, draw, glazing, ns, pointer, text_width, unflip};
use super::mac_game;
use super::notch::{Capsule, Display, Look, gap, home, widest};

const LEVELS: usize = 12;

thread_local! {
    /// Main thread only. Never borrowed while AppKit may call back into it.
    static NOTCH: RefCell<Option<Notch>> = const { RefCell::new(None) };
}

/// Listens until dropped.
pub(crate) struct Host {
    _sub: Subscription,
    watch: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}
impl Host {
    /// Main thread only. `photographed`: screenshots show it (the demo).
    pub(crate) fn start(core: &Arc<Core>, photographed: bool) -> Option<Self> {
        MainThreadMarker::new()?;
        let (tell, events) = std::sync::mpsc::channel();
        let kinds = [
            EventKind::StateChanged,
            EventKind::LinkStatus,
            EventKind::Transcript,
            EventKind::Toast,
            EventKind::MicMuted,
            EventKind::SetMuted,
            EventKind::ChatCleared,
            EventKind::ConfigChanged,
            EventKind::Marks,
            EventKind::Job,
            EventKind::JobParts,
            EventKind::Interrupt,
        ];
        let hand_off = move |e: &Event| {
            let _ = tell.send(e.clone());
            later();
        };
        NOTCH.set(Some(Notch {
            core: core.clone(),
            events,
            capsule: Capsule::new(),
            levels: VecDeque::from(vec![0.0; LEVELS]),
            level_at: 0.0,
            panels: vec![],
            timer: None,
            photographed,
            stand_in: None,
        }));
        let moved = RcBlock::new(|_: NonNull<NSNotification>| later());
        // SAFETY: AppKit's constant; the block captures nothing.
        let watch = unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(NSApplicationDidChangeScreenParametersNotification),
                None,
                None,
                &moved,
            )
        };
        later();
        Some(Self { _sub: core.bus.subscribe(&kinds, Arc::new(hand_off)), watch })
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        // SAFETY: the centre gave out this token.
        unsafe { NSNotificationCenter::defaultCenter().removeObserver((*self.watch).as_ref()) };
        drop(NOTCH.take());
    }
}

/// Now could be inside a call from AppKit into one of the panels.
pub(super) fn later() {
    DispatchQueue::main().exec_async(tick);
}
pub(super) fn tick() {
    with(|n, mtm| n.tick(mtm));
}
pub(super) fn with<R>(f: impl FnOnce(&mut Notch, MainThreadMarker) -> R) -> Option<R> {
    let mtm = MainThreadMarker::new()?;
    NOTCH.with(|n| n.try_borrow_mut().ok()?.as_mut().map(|n| f(n, mtm)))
}

/// Every display, the main one first.
pub(super) fn displays(mtm: MainThreadMarker) -> Vec<Display> {
    let all = NSScreen::screens(mtm);
    let top = all.firstObject().map_or(0.0, |s| s.frame().size.height);
    let flip = |r: NSRect| {
        let at = pos2(r.origin.x as f32, (top - r.origin.y - r.size.height) as f32);
        Rect::from_min_size(at, vec2(r.size.width as f32, r.size.height as f32))
    };
    let display = |s: Retained<NSScreen>| {
        let frame = flip(s.frame());
        let (left, right) = (flip(s.auxiliaryTopLeftArea()), flip(s.auxiliaryTopRightArea()));
        let number = s.deviceDescription().objectForKey(&NSString::from_str("NSScreenNumber"));
        let id = number.and_then(|n| n.downcast::<NSNumber>().ok()).map(|n| n.unsignedIntValue());
        Display {
            frame,
            menu: flip(s.visibleFrame()).min.y - frame.min.y,
            notch: gap(frame, s.safeAreaInsets().top as f32, left, right),
            built_in: id.is_some_and(|id| CGDisplayIsBuiltin(id)),
        }
    };
    all.iter().map(display).collect()
}

/// Where no card goes: None while the capsule is off.
pub(super) fn keep_out(config: &Config) -> Option<Rect> {
    let mtm = MainThreadMarker::new().filter(|_| config.flag("notch_capsule"))?;
    home(&displays(mtm)).map(|on| widest(&on))
}

pub(super) struct Panel {
    pub(super) panel: Retained<Glazing>,
    pub(super) face: Retained<Face>,
}
pub(super) struct Notch {
    core: Arc<Core>,
    events: Receiver<Event>,
    pub(super) capsule: Capsule,
    levels: VecDeque<f32>,
    level_at: f64,
    /// The capsule, and what lies behind the notch where there is one.
    pub(super) panels: Vec<Panel>,
    timer: Option<Retained<NSTimer>>,
    photographed: bool,
    /// The demo's own pointer: it must not move the user's.
    pub(super) stand_in: Option<Pos2>,
}
impl Drop for Notch {
    fn drop(&mut self) {
        self.stop_timer();
        self.keep(0);
    }
}
impl Notch {
    fn stop_timer(&mut self) {
        if let Some(t) = self.timer.take() {
            t.invalidate();
        }
    }
    /// Closes the panels after the first `count`.
    fn keep(&mut self, count: usize) {
        self.panels.drain(count.min(self.panels.len())..).for_each(|p| p.panel.close());
    }
    pub(super) fn body(&self) -> Option<Rect> {
        self.panels.first().map(|p| p.face.ivars().borrow().body)
    }
    fn tick(&mut self, mtm: MainThreadMarker) {
        let now = self.core.clock.mono();
        while let Ok(event) = self.events.try_recv() {
            self.capsule.event(&event, now);
        }
        self.stop_timer();
        let all = displays(mtm);
        let Some(on) = home(&all).filter(|_| self.core.config.flag("notch_capsule")) else {
            return self.keep(0);
        };
        let frames: Vec<Rect> = all.iter().map(|d| d.frame).collect();
        let pointer = self.stand_in.unwrap_or_else(|| pointer(&frames));
        let is_on = |r: Option<Rect>| r.is_some_and(|r| r.contains(pointer));
        self.capsule.game = mac_game::is_on();
        let over = !self.capsule.game && (is_on(self.body()) || is_on(on.notch));
        self.capsule.hover(over, pointer, now);
        self.capsule.still = NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
        if now >= self.level_at + 0.03 {
            let meter = &self.core.meter;
            let level = if self.capsule.speaks() { meter.out() } else { meter.mic() };
            self.levels.pop_front();
            self.levels.push_back(if level.is_finite() { level.clamp(0.0, 1.0) } else { 0.0 });
            self.level_at = now;
        }
        let (body, next) = self.capsule.step(now, &on, &text_width);
        let hangs = on.notch.is_some() && !self.capsule.game;
        let levels = self.levels.make_contiguous();
        let look = self.capsule.paint(now, (body, hangs), pointer, levels, &text_width);
        let through = self.capsule.game || self.capsule.lets_through(now);
        self.show(0, look, through, mtm);
        match on.notch {
            Some(body) => {
                self.show(1, Look { body, hangs: true, keys: vec![], prims: vec![] }, through, mtm);
            }
            None => self.keep(1),
        }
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
    fn show(&mut self, i: usize, look: Look, through: bool, mtm: MainThreadMarker) {
        let frame = unflip(look.body, mtm);
        if i == self.panels.len() {
            let panel = glazing(mtm, frame, false, self.photographed);
            panel.setLevel(NSStatusWindowLevel); // over the menu bar, under open menus
            let face = face(mtm, look.clone(), frame);
            panel.setContentView(Some(&face));
            panel.orderFrontRegardless();
            self.panels.push(Panel { panel, face });
        }
        let Panel { panel, face } = &self.panels[i];
        if panel.ignoresMouseEvents() != through {
            panel.setIgnoresMouseEvents(through);
        }
        if panel.frame() != frame {
            panel.setFrame_display(frame, false);
        }
        if *face.ivars().borrow() != look {
            face.ivars().replace(look);
            face.setNeedsDisplay(true);
        }
    }
}

fn round(r: Rect, radius: f32, colour: Color32) -> Retained<NSBezierPath> {
    let radius = f64::from(radius);
    let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(ns(r), radius, radius);
    NSColor::colorWithSRGBRed_green_blue_alpha(
        f64::from(colour.r()) / 255.0,
        f64::from(colour.g()) / 255.0,
        f64::from(colour.b()) / 255.0,
        1.0,
    )
    .setFill();
    path.fill();
    path
}
/// Into the current context, in points of the desktop.
pub(super) fn draw_look(look: &Look) {
    let radius = (look.body.height() / 2.0).min(12.0);
    // The part above the panel is cut off, and the round corners with it.
    let shape = if look.hangs { look.body.with_min_y(look.body.min.y - radius) } else { look.body };
    round(shape, radius, Color32::BLACK).addClip();
    for (r, colour) in &look.keys {
        round(*r, 7.0, *colour);
    }
    look.prims.iter().for_each(draw);
}

fn face(mtm: MainThreadMarker, look: Look, frame: NSRect) -> Retained<Face> {
    let face = Face::alloc(mtm).set_ivars(RefCell::new(look));
    let frame = NSRect::new(NSPoint::ZERO, frame.size);
    // SAFETY: NSView's initialiser.
    let face: Retained<Face> = unsafe { msg_send![super(face), initWithFrame: frame] };
    let options = NSTrackingAreaOptions::MouseEnteredAndExited
        | NSTrackingAreaOptions::MouseMoved
        | NSTrackingAreaOptions::InVisibleRect
        | NSTrackingAreaOptions::ActiveAlways;
    // SAFETY: the owner is the view that keeps the area.
    let area = unsafe {
        let area = NSTrackingArea::alloc();
        NSTrackingArea::initWithRect_options_owner_userInfo(area, frame, options, Some(&face), None)
    };
    face.addTrackingArea(&area);
    face
}
define_class!(
    // SAFETY: NSView may be subclassed; there is no Drop.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RefCell<Look>]
    pub(super) struct Face;
    impl Face {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let look = self.ivars().borrow();
            let Some(ctx) = NSGraphicsContext::currentContext().map(|c| c.CGContext()) else { return };
            let corner = look.body.min;
            CGContext::translate_ctm(Some(&ctx), (-corner.x).into(), (-corner.y).into());
            draw_look(&look);
        }
        /// The panel never has the keyboard, so every click is a "first" one.
        #[unsafe(method(acceptsFirstMouse:))]
        fn first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }
        #[unsafe(method(mouseDown:))]
        fn down(&self, event: &NSEvent) {
            let (at, r) = (event.locationInWindow(), self.ivars().borrow().body);
            let at = pos2(r.min.x + at.x as f32, r.max.y - at.y as f32);
            // Told after the borrow: whoever hears it may publish.
            let press = |n: &mut Notch| n.capsule.press(at, n.body()?, n.core.clock.mono());
            if let Some((bus, Some(event))) = with(|n, _| (n.core.bus.clone(), press(n))) {
                bus.publish(event);
            }
            later();
        }
        #[unsafe(method(mouseMoved:))]
        fn moved(&self, _event: &NSEvent) {
            later();
        }
        #[unsafe(method(mouseEntered:))]
        fn entered(&self, _event: &NSEvent) {
            later();
        }
        #[unsafe(method(mouseExited:))]
        fn exited(&self, _event: &NSEvent) {
            later();
        }
    }
);
