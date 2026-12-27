//! The panels of the cards: one for each, just as large as it, so everything around it stays
//! click-through. And a card as a picture file.
use std::cell::{Cell, RefCell};
use std::path::PathBuf;

use alfred_core::bus::{Event, Level};
use alfred_core::marks::{self, MarkOp};
use alfred_core::store::atomic_write;
use alfred_core::{AlfredError, Res};
use dispatch2::DispatchQueue;
use egui::{Pos2, Rect, pos2, vec2};
use objc2::rc::Retained;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSDeviceRGBColorSpace, NSEvent, NSGraphicsContext,
    NSTrackingArea, NSTrackingAreaOptions, NSView, NSWindowDidChangeOcclusionStateNotification,
    NSWindowOcclusionState, NSWorkspace,
};
use objc2_core_graphics::CGContext;
use objc2_foundation::{
    NSDictionary, NSNotification, NSNotificationCenter, NSPoint, NSRect, NSString, NSURL,
};

use super::cards::Act;
use super::draw::Prim;
use super::mac::{Glass, Glazing, draw, glazing, pointer, text_width, tick, unflip, with};

pub(super) struct CardPanel {
    pub(super) id: String,
    pub(super) panel: Retained<Glazing>,
    view: Retained<CardView>,
}

impl Glass {
    /// One panel for each card that is up, where it is now.
    pub(super) fn sync_cards(&mut self, now: f64, mtm: MainThreadMarker) {
        let frames = self.scene.frames(now, &text_width);
        let through = !self.scene.takes_clicks(now);
        self.cards.extract_if(.., |c| !frames.iter().any(|f| f.id == c.id)).for_each(|c| c.panel.close());
        for f in frames {
            let card = match self.cards.iter().position(|c| c.id == f.id) {
                Some(i) => &self.cards[i],
                None => {
                    let panel = glazing(mtm, unflip(f.rect, mtm), true, self.photographed);
                    panel.setIgnoresMouseEvents(through);
                    let view = card_view(mtm, &f.id, f.rect);
                    panel.setContentView(Some(&view));
                    // SAFETY: the view has that method, and the centre forgets a view that is gone.
                    unsafe {
                        NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                            &view,
                            sel!(seen:),
                            Some(NSWindowDidChangeOcclusionStateNotification),
                            Some(&panel),
                        );
                    }
                    panel.orderFrontRegardless();
                    self.cards.push(CardPanel { id: f.id, panel, view });
                    &self.cards[self.cards.len() - 1]
                }
            };
            if card.panel.ignoresMouseEvents() != through {
                card.panel.setIgnoresMouseEvents(through);
            }
            let (_, rect, picture) = card.view.ivars();
            if rect.replace(f.rect) != f.rect {
                card.panel.setFrame_display(unflip(f.rect, mtm), false);
            }
            if *picture.borrow() != f.prims {
                picture.replace(f.prims);
                card.view.setNeedsDisplay(true);
            }
        }
        // Last: whoever hears it may ask for new marks.
        for id in std::mem::take(&mut self.scene.gone) {
            self.core.bus.publish(Event::Marks { op: MarkOp::Gone { id } });
        }
    }

    /// Writes the whole card to a PNG file on a worker, and says where it is.
    fn save(&self, id: &str) {
        let core = self.core.clone();
        let Some((title, rect, prims)) = self.scene.whole(id, core.clock.mono(), &text_width) else { return };
        let name: String = title.chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        let name = if name.is_empty() { "Card" } else { name.as_str() };
        let file = format!("{name} {}.png", core.clock.now().format("%Y-%m-%d %H.%M.%S"));
        let path = self.pictures.join(file);
        let job = move || {
            let (say, level) = match png(&prims, rect).and_then(|bytes| atomic_write(&path, &bytes)) {
                Ok(()) => (format!("Saved to {}", path.display()), Level::Info),
                Err(e) => (format!("The picture could not be saved: {}", e.say), Level::Error),
            };
            core.bus.toast(&say, level);
            let mark = marks::Mark::Caption { text: say };
            core.bus
                .publish(Event::Marks { op: MarkOp::Put { id: "saved/caption".into(), mark, secs: 6.0 } });
        };
        self.core.workers.spawn("card-picture", Box::new(job));
    }
}
/// ~/Pictures/Alfred: macOS asks for no permission there.
pub(super) fn pictures(core: &alfred_core::Core) -> PathBuf {
    core.paths.user_home().join("Pictures/Alfred")
}

/// `prims` at two pixels for a point, on any thread.
pub(super) fn bitmap(prims: &[Prim], rect: Rect) -> Option<Retained<NSBitmapImageRep>> {
    let (w, h) = (rect.width() as isize * 2, rect.height() as isize * 2);
    // SAFETY: null planes let AppKit allocate; the sizes match 8-bit RGBA.
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(), std::ptr::null_mut(), w, h, 8, 4, true, false,
            NSDeviceRGBColorSpace, w * 4, 32,
        )
    }?;
    let plain = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?.CGContext();
    CGContext::translate_ctm(Some(&plain), 0.0, h as f64);
    CGContext::scale_ctm(Some(&plain), 2.0, -2.0);
    CGContext::translate_ctm(Some(&plain), (-rect.min.x).into(), (-rect.min.y).into());
    NSGraphicsContext::saveGraphicsState_class();
    let flipped = NSGraphicsContext::graphicsContextWithCGContext_flipped(&plain, true);
    NSGraphicsContext::setCurrentContext(Some(&flipped));
    prims.iter().for_each(draw);
    NSGraphicsContext::restoreGraphicsState_class();
    Some(rep)
}
pub(super) fn png(prims: &[Prim], rect: Rect) -> Res<Vec<u8>> {
    // SAFETY: no properties are passed.
    let data = bitmap(prims, rect).and_then(|rep| unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    });
    data.map(|d| d.to_vec()).ok_or_else(|| AlfredError::internal("it could not be drawn"))
}

fn card_view(mtm: MainThreadMarker, id: &str, rect: Rect) -> Retained<CardView> {
    let view = CardView::alloc(mtm).set_ivars((id.to_owned(), Cell::new(rect), RefCell::default()));
    let frame = NSRect::new(NSPoint::ZERO, unflip(rect, mtm).size);
    // SAFETY: NSView's initialiser; the view lives as long as its tracking area.
    let view: Retained<CardView> = unsafe { msg_send![super(view), initWithFrame: frame] };
    let options = NSTrackingAreaOptions::MouseEnteredAndExited
        | NSTrackingAreaOptions::MouseMoved
        | NSTrackingAreaOptions::InVisibleRect
        | NSTrackingAreaOptions::ActiveAlways;
    // SAFETY: the owner is the view that keeps the area.
    let area = unsafe {
        NSTrackingArea::initWithRect_options_owner_userInfo(
            NSTrackingArea::alloc(),
            frame,
            options,
            Some(&view),
            None,
        )
    };
    view.addTrackingArea(&area);
    view
}
/// Now would be inside a call from AppKit into this very panel.
fn later() {
    DispatchQueue::main().exec_async(tick);
}

define_class!(
    /// (id of the card, its place on the desktop, what is on it)
    // SAFETY: NSView may be subclassed; there is no Drop.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = (String, Cell<Rect>, RefCell<Vec<Prim>>)]
    pub(super) struct CardView;
    impl CardView {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let (_, rect, picture) = self.ivars();
            let Some(ctx) = NSGraphicsContext::currentContext().map(|c| c.CGContext()) else { return };
            let corner = rect.get().min;
            CGContext::translate_ctm(Some(&ctx), (-corner.x).into(), (-corner.y).into());
            picture.borrow().iter().for_each(draw);
        }
        /// The panel never has the keyboard, so every click is a "first" one.
        #[unsafe(method(acceptsFirstMouse:))]
        fn first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }
        #[unsafe(method(mouseDown:))]
        fn down(&self, event: &NSEvent) {
            let (id, at) = (&self.ivars().0, self.place(event));
            if let Some(window) = self.window() {
                window.orderFrontRegardless();
            }
            match with(|g, _| g.scene.press(id, at, g.core.clock.mono(), &text_width)).flatten() {
                Some(Act::Save(id)) => drop(with(|g, _| g.save(&id))),
                // Only http and https get here: the tool that sent the card saw to it.
                Some(Act::Open(url)) => {
                    if let Some(url) = NSURL::URLWithString(&NSString::from_str(&url)) {
                        NSWorkspace::sharedWorkspace().openURL(&url);
                    }
                }
                None => {}
            }
            later();
        }
        /// Not the place in the event: that counts from the panel, which moves meanwhile.
        #[unsafe(method(mouseDragged:))]
        fn dragged(&self, _event: &NSEvent) {
            let at = pointer(&crate::mac::screens());
            with(|g, _| g.scene.drag(at, g.core.clock.mono()));
            later();
        }
        /// The panel was covered, or can be seen again: what turns on it stops and goes on.
        #[unsafe(method(seen:))]
        fn seen(&self, _note: &NSNotification) {
            let Some(window) = self.window() else { return };
            let hidden = !window.occlusionState().contains(NSWindowOcclusionState::Visible);
            with(|g, _| g.scene.hide(&self.ivars().0, hidden));
            later();
        }
        #[unsafe(method(mouseUp:))]
        fn up(&self, _event: &NSEvent) {
            with(|g, _| g.scene.release());
        }
        #[unsafe(method(scrollWheel:))]
        fn wheel(&self, event: &NSEvent) {
            // A wheel with steps counts lines.
            let unit = if event.hasPreciseScrollingDeltas() { -1.0 } else { -18.0 };
            let by = vec2(event.scrollingDeltaX() as f32, event.scrollingDeltaY() as f32) * unit;
            with(|g, _| g.scene.wheel(&self.ivars().0, by, g.core.clock.mono(), &text_width));
            later();
        }
        #[unsafe(method(mouseMoved:))]
        fn moved(&self, event: &NSEvent) {
            self.point(event);
        }
        #[unsafe(method(mouseEntered:))]
        fn entered(&self, event: &NSEvent) {
            self.point(event);
        }
        #[unsafe(method(mouseExited:))]
        fn exited(&self, _event: &NSEvent) {
            with(|g, _| g.scene.hover(&self.ivars().0, None, 0.0, &text_width));
            later();
        }
    }
);
impl CardView {
    fn point(&self, event: &NSEvent) {
        let at = self.place(event);
        with(|g, _| g.scene.hover(&self.ivars().0, Some(at), g.core.clock.mono(), &text_width));
        later();
    }
    /// Where the event happened, in points of the desktop.
    fn place(&self, event: &NSEvent) -> Pos2 {
        let (at, r) = (event.locationInWindow(), self.ivars().1.get());
        pos2(r.min.x + at.x as f32, r.max.y - at.y as f32)
    }
}
