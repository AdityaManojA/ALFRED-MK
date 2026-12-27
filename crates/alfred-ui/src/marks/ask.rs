//! Screen mode: the user draws around something, then says or types a question about it. And the small box
//! beside the pointer to type in, which screen mode uses too. The app in front stays in front.
use std::cell::RefCell;
use std::sync::Arc;
use std::sync::mpsc::Receiver;

use alfred_core::bus::{Event, EventKind, Role, State, Subscription};
use alfred_core::keys::Shortcut;
use alfred_core::marks::{Area, drawn};
use alfred_core::services::Capture;
use alfred_core::{Core, Res, bail};
use alfred_ui_kit::theme;
use dispatch2::DispatchQueue;
use egui::{Color32, Pos2, Rect, pos2, vec2};
use objc2::rc::Retained;
use objc2::runtime::{ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSColor, NSControl, NSControlTextEditingDelegate, NSCursor, NSEvent, NSFocusRingType, NSFont,
    NSGraphicsContext, NSTextField, NSTextFieldDelegate, NSTextView, NSView, NSWindowDelegate,
    NSWindowDidResignKeyNotification,
};
use objc2_core_graphics::{CGContext, CGLineCap, CGLineJoin};
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSObject, NSObjectProtocol, NSPoint, NSRange, NSRect, NSSize,
    NSString,
};

use super::draw::{Prim, inside};
use super::mac::{Glazing, bare_app, draw, glazing, parts, pointer, pump, unavailable, unflip};

const HINT: &str = "Draw around something, then ask. Esc closes.";
const ALOUD: &str = "Type, or just ask aloud";
const MUTED: &str = "Type your question (microphone is muted)";
const BOX: egui::Vec2 = vec2(360.0, 36.0);
const ESCAPE: u16 = 53;

thread_local! {
    /// Main thread only. Never borrowed while AppKit may call back into it.
    static ASK: RefCell<Option<Ask>> = const { RefCell::new(None) };
}

/// Listens until dropped.
pub(crate) struct Host {
    _sub: Subscription,
}
impl Host {
    /// Main thread only. `quiet`: takes neither the mouse nor the keyboard (the rehearsal).
    pub(crate) fn start(core: &Arc<Core>, quiet: bool) -> Option<Self> {
        MainThreadMarker::new()?;
        let (tell, events) = std::sync::mpsc::channel();
        let kinds = [
            EventKind::ShortcutPressed,
            EventKind::ScreenCrop,
            EventKind::StateChanged,
            EventKind::Transcript,
            EventKind::MicMuted,
            EventKind::ShuttingDown,
        ];
        let hand_off = move |e: &Event| {
            let _ = tell.send(e.clone());
            DispatchQueue::main().exec_async(tick);
        };
        ASK.set(Some(Ask {
            core: core.clone(),
            events,
            quiet,
            flow: Flow::default(),
            papers: vec![],
            line: vec![],
            marked: Rect::NOTHING,
            entry: None,
            draft: String::new(),
            muted: false,
        }));
        Some(Self { _sub: core.bus.subscribe(&kinds, Arc::new(hand_off)) })
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        with(|ask, _| ask.close());
        drop(ASK.take());
    }
}
fn tick() {
    with(Ask::tick);
}
/// The box to type in, while it is up.
pub(super) fn box_place() -> Option<Rect> {
    with(|ask, _| ask.entry.as_ref().map(|e| e.at)).flatten()
}
fn with<R>(f: impl FnOnce(&mut Ask, MainThreadMarker) -> R) -> Option<R> {
    let mtm = MainThreadMarker::new()?;
    // As in mac.rs: a second borrow would abort the process inside an AppKit callback.
    ASK.with(|a| a.try_borrow_mut().ok()?.as_mut().map(|a| f(a, mtm)))
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
enum Stage {
    #[default]
    Off,
    Draw,
    /// For the picture. The box comes after it, so it is never in it; the line is, on purpose.
    Wait,
    /// For the question.
    Ask,
}
#[derive(Debug, PartialEq)]
enum Step {
    Nothing,
    Draw,
    /// The box beside the pointer, alone.
    TypeBox,
    /// The box beside the drawing.
    AskBox,
    /// The picture came too late.
    Forget,
    Close,
}
/// What each event means for screen mode. No AppKit here.
#[derive(Default)]
struct Flow {
    stage: Stage,
    /// There is something in the box.
    typed: bool,
    /// The user was heard since the box opened.
    heard: bool,
    /// He thinks or speaks.
    answering: bool,
}
impl Flow {
    fn to(stage: Stage) -> Self {
        Self { stage, ..Default::default() }
    }
    /// `boxed`: a box is up.
    fn on(&mut self, event: &Event, boxed: bool) -> Step {
        match (event, self.stage) {
            (Event::ShortcutPressed { which: Shortcut::Screen }, Stage::Off) => Step::Draw,
            (Event::ShortcutPressed { which: Shortcut::Screen }, _) => Step::Close,
            (Event::ShortcutPressed { which: Shortcut::Type }, Stage::Off) if boxed => Step::Close,
            (Event::ShortcutPressed { which: Shortcut::Type }, Stage::Off) => Step::TypeBox,
            (Event::ScreenCrop { crop: Some(_) }, Stage::Wait) => {
                *self = Self::to(Stage::Ask);
                Step::AskBox
            }
            // It came after the user had closed it or begun again.
            (Event::ScreenCrop { crop: Some(_) }, Stage::Off | Stage::Draw) => Step::Forget,
            (Event::ScreenCrop { crop: None }, Stage::Wait) => Step::Close,
            (Event::StateChanged { state }, _) => {
                self.answering = matches!(state, State::Thinking | State::Speaking);
                self.answered()
            }
            (Event::Transcript { role: Role::User, .. }, Stage::Ask) => {
                self.heard = true;
                self.answered()
            }
            (Event::ShuttingDown, _) => Step::Close,
            _ => Step::Nothing,
        }
    }
    /// Only a spoken question ends it: he also answers a noise, and nobody loses half a typed one.
    fn answered(&self) -> Step {
        let done = self.stage == Stage::Ask && self.heard && self.answering && !self.typed;
        if done { Step::Close } else { Step::Nothing }
    }
    /// True when that is new.
    fn typing(&mut self, typed: bool) -> bool {
        if self.stage != Stage::Ask || self.typed == typed {
            return false;
        }
        self.typed = typed;
        self.heard = false; // that was not the question
        true
    }
}
struct Entry {
    at: Rect,
    panel: Retained<Glazing>,
    field: Retained<NSTextField>,
    /// The field does not keep its delegate.
    _keys: Retained<FieldKeys>,
}
struct Ask {
    core: Arc<Core>,
    events: Receiver<Event>,
    quiet: bool,
    flow: Flow,
    /// One over each display.
    papers: Vec<(Rect, Retained<Glazing>, Retained<Paper>)>,
    line: Vec<Pos2>,
    marked: Rect,
    entry: Option<Entry>,
    /// What was typed in the box beside the pointer and not sent.
    draft: String,
    /// The microphone is.
    muted: bool,
}
impl Ask {
    fn tick(&mut self, mtm: MainThreadMarker) {
        self.typing();
        while let Ok(event) = self.events.try_recv() {
            if let Event::MicMuted { muted } = event {
                self.muted = muted;
                if let Some(entry) = self.entry.as_ref().filter(|_| self.flow.stage == Stage::Ask) {
                    entry.field.setPlaceholderString(Some(&NSString::from_str(self.hint())));
                }
            }
            match self.flow.on(&event, self.entry.is_some()) {
                Step::Nothing => {}
                Step::Draw => {
                    self.close(); // a box alone
                    self.open(mtm);
                }
                Step::TypeBox => {
                    let at = pointer(&crate::mac::screens());
                    let name = self.core.config.assistant_name();
                    self.show_box(Rect::from_min_size(at, egui::Vec2::ZERO), &format!("Ask {name}"), mtm);
                    if let Some(entry) = self.entry.as_ref().filter(|_| !self.draft.is_empty()) {
                        let text = NSString::from_str(&self.draft);
                        entry.field.setStringValue(&text);
                        if let Some(editor) = entry.field.currentEditor() {
                            // All of it would be selected, and lost with the next key.
                            editor.setSelectedRange(NSRange::new(text.length(), 0));
                        }
                    }
                }
                Step::AskBox => self.show_box(self.marked, self.hint(), mtm),
                Step::Forget => self.forget(),
                Step::Close => self.close(),
            }
        }
    }
    fn hint(&self) -> &'static str {
        if self.muted { MUTED } else { ALOUD }
    }
    /// The session has to know: what it hears while the user types is not the question.
    fn typing(&mut self) {
        let typed = self.entry.as_ref().is_some_and(|e| e.field.stringValue().length() > 0);
        if self.flow.typing(typed) {
            self.core.bus.publish(Event::ScreenTyping { on: typed });
        }
    }
    fn forget(&self) {
        self.core.bus.publish(Event::ScreenCrop { crop: None });
    }
    /// ALFRED's own keys and clicks wait while anything of this is up.
    fn tell_core(&self) {
        self.core.ask_box.set(self.entry.is_some() || !self.papers.is_empty());
    }
    fn open(&mut self, mtm: MainThreadMarker) {
        self.core.ask_box.set(true); // before it takes the keyboard
        self.flow = Flow::to(Stage::Draw);
        let screens = crate::mac::screens();
        let at = pointer(&screens);
        for screen in screens {
            let frame = unflip(screen, mtm);
            let panel = glazing(mtm, frame, false, true);
            // Clicks go through a window that is fully clear.
            panel.setBackgroundColor(Some(&NSColor::colorWithWhite_alpha(0.0, 0.06)));
            panel.setIgnoresMouseEvents(self.quiet);
            let paper = Paper::alloc(mtm).set_ivars((screen, RefCell::default()));
            // SAFETY: NSView's initialiser.
            let paper: Retained<Paper> =
                unsafe { msg_send![super(paper), initWithFrame: NSRect::new(NSPoint::ZERO, frame.size)] };
            panel.setContentView(Some(&paper));
            self.front(&panel, screen.contains(at));
            panel.makeFirstResponder(Some(&paper));
            self.papers.push((screen, panel, paper));
        }
        self.redraw();
    }
    fn front(&self, panel: &Glazing, keyboard: bool) {
        panel.orderFrontRegardless();
        if keyboard && !self.quiet {
            panel.ivars().set(true);
            panel.makeKeyWindow();
        }
    }
    /// Asks for a drawing pass. The hint goes when the line begins.
    fn redraw(&self) {
        for (_, _, paper) in &self.papers {
            paper.ivars().1.borrow_mut().clone_from(&self.line);
            paper.setNeedsDisplay(true);
        }
    }

    fn begin(&mut self, at: Pos2) {
        if self.flow.stage == Stage::Off {
            return;
        }
        self.close_box();
        if self.flow.stage != Stage::Draw {
            self.forget();
        }
        self.flow = Flow::to(Stage::Draw);
        self.line = vec![at];
        self.redraw();
    }
    fn extend(&mut self, at: Pos2) {
        if self.flow.stage == Stage::Draw && !self.line.is_empty() {
            self.line.push(at);
            self.redraw();
        }
    }
    fn end(&mut self, screen: Rect) {
        if self.flow.stage != Stage::Draw {
            return;
        }
        let line: Vec<(f32, f32)> = self.line.iter().map(|p| (p.x, p.y)).collect();
        let screen = Area { x: screen.min.x, y: screen.min.y, w: screen.width(), h: screen.height() };
        let Some(at) = drawn(&line, screen) else {
            self.line.clear();
            return self.redraw();
        };
        self.flow = Flow::to(Stage::Wait);
        self.marked = Rect::from_min_size(pos2(at.x, at.y), vec2(at.w, at.h));
        self.core.bus.publish(Event::ScreenMarked { at });
    }
    fn submit(&mut self, text: &str) {
        let text = text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        let source = if self.flow.stage == Stage::Ask { "screen" } else { "ui" };
        self.core.bus.publish(Event::UserText { text, source: source.into() });
        if let Some(entry) = &self.entry {
            entry.field.setStringValue(&NSString::new()); // no draft
        }
        self.close();
    }

    /// Below `beside`, or above it where there is no room.
    fn show_box(&mut self, beside: Rect, hint: &str, mtm: MainThreadMarker) {
        let screens = crate::mac::screens();
        let on = screens.iter().find(|s| s.contains(beside.center())).or(screens.first());
        let Some(screen) = on.copied() else { return };
        let rect = box_at(beside, screen);
        self.core.ask_box.set(true); // before it takes the keyboard
        let panel = glazing(mtm, unflip(rect, mtm), false, true);
        let grey = |c: Color32| {
            let [r, g, b, a] = parts(c);
            NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a)
        };
        panel.setBackgroundColor(Some(&grey(theme::PANEL2)));
        panel.setHasShadow(true);
        panel.setIgnoresMouseEvents(self.quiet);
        let inner = NSRect::new(NSPoint::new(12.0, 8.0), NSSize::new(f64::from(rect.width()) - 24.0, 20.0));
        let field = NSTextField::initWithFrame(NSTextField::alloc(mtm), inner);
        field.setBordered(false);
        field.setBezeled(false);
        field.setDrawsBackground(false);
        field.setFocusRingType(NSFocusRingType::None);
        field.setTextColor(Some(&grey(theme::TEXT)));
        field.setFont(Some(&NSFont::systemFontOfSize(14.0)));
        field.setPlaceholderString(Some(&NSString::from_str(hint)));
        let keys = FieldKeys::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's init.
        let keys: Retained<FieldKeys> = unsafe { msg_send![super(keys), init] };
        // SAFETY: Entry keeps the delegate as long as the field.
        unsafe { field.setDelegate(Some(ProtocolObject::from_ref(&*keys))) };
        if let Some(content) = panel.contentView() {
            content.addSubview(&field);
        }
        self.front(&panel, true);
        panel.makeFirstResponder(Some(&field));
        panel.setDelegate(Some(ProtocolObject::from_ref(&*keys)));
        self.entry = Some(Entry { at: rect, panel, field, _keys: keys });
    }
    fn close_box(&mut self) {
        if let Some(entry) = self.entry.take() {
            if self.flow.stage == Stage::Off {
                self.draft = entry.field.stringValue().to_string();
            }
            entry.panel.setDelegate(None);
            // SAFETY: None is allowed.
            unsafe { entry.field.setDelegate(None) };
            entry.panel.close();
            self.tell_core();
        }
    }
    fn close(&mut self) {
        self.close_box();
        for (_, panel, _) in self.papers.drain(..) {
            panel.close();
        }
        self.tell_core();
        self.line.clear();
        if std::mem::take(&mut self.flow).stage != Stage::Off {
            self.forget();
        }
    }
}

fn box_at(beside: Rect, screen: Rect) -> Rect {
    const GAP: f32 = 12.0;
    let below = beside.max.y + GAP;
    let fits = below + BOX.y <= screen.max.y;
    let top = if fits { below } else { beside.min.y - GAP - BOX.y };
    inside(BOX, pos2(beside.min.x, top), screen)
}

/// A light line on a dark one, to be seen on any page.
fn stroke(line: &[Pos2]) {
    let Some(ctx) = NSGraphicsContext::currentContext().map(|c| c.CGContext()) else { return };
    let c = Some(&*ctx);
    let points: Vec<NSPoint> = line.iter().map(|p| NSPoint::new(p.x.into(), p.y.into())).collect();
    CGContext::set_line_cap(c, CGLineCap::Round);
    CGContext::set_line_join(c, CGLineJoin::Round);
    for (width, colour) in [(5.0, theme::BG), (2.5, theme::WHITE)] {
        let [r, g, b, a] = parts(colour);
        CGContext::set_rgb_stroke_color(c, r, g, b, a);
        CGContext::set_line_width(c, width);
        // SAFETY: the pointer and the count are of one live vector.
        unsafe { CGContext::add_lines(c, points.as_ptr(), points.len()) };
        CGContext::stroke_path(c);
    }
}

define_class!(
    /// Lies over one display and takes the drawing: the display, and the line so far.
    // SAFETY: NSView may be subclassed; there is no Drop.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = (Rect, RefCell<Vec<Pos2>>)]
    struct Paper;
    impl Paper {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }
        #[unsafe(method(acceptsFirstResponder))]
        fn first_responder(&self) -> bool {
            true
        }
        #[unsafe(method(acceptsFirstMouse:))]
        fn first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }
        #[unsafe(method(resetCursorRects))]
        fn cursor(&self) {
            self.addCursorRect_cursor(self.bounds(), &NSCursor::crosshairCursor());
        }
        #[unsafe(method(mouseDown:))]
        fn down(&self, event: &NSEvent) {
            with(|ask, _| ask.begin(self.place(event)));
        }
        #[unsafe(method(mouseDragged:))]
        fn dragged(&self, event: &NSEvent) {
            with(|ask, _| ask.extend(self.place(event)));
        }
        #[unsafe(method(mouseUp:))]
        fn up(&self, _event: &NSEvent) {
            with(|ask, _| ask.end(self.ivars().0));
        }
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            if event.keyCode() == ESCAPE {
                close_soon();
            }
        }
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let (screen, line) = self.ivars();
            let Some(ctx) = NSGraphicsContext::currentContext().map(|c| c.CGContext()) else { return };
            CGContext::translate_ctm(Some(&ctx), (-screen.min.x).into(), (-screen.min.y).into());
            let line = line.borrow();
            if !line.is_empty() {
                return stroke(&line);
            }
            let rect = Rect::from_center_size(pos2(screen.center().x, screen.min.y + 70.0), vec2(376.0, 32.0));
            draw(&Prim::Fill { rect, colour: theme::PANEL2 });
            let text = Prim::Text {
                at: rect.min + vec2(14.0, 8.0),
                text: HINT.into(),
                size: 13.0,
                colour: theme::TEXT,
                bold: false,
            };
            draw(&text);
        }
    }
);
impl Paper {
    /// On the desktop.
    fn place(&self, event: &NSEvent) -> Pos2 {
        let p = self.convertPoint_fromView(event.locationInWindow(), None);
        self.ivars().0.min + vec2(p.x as f32, p.y as f32)
    }
}
define_class!(
    /// Enter and Esc in the box.
    // SAFETY: NSObject has no subclassing rules, and there is no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct FieldKeys;
    unsafe impl NSObjectProtocol for FieldKeys {}
    unsafe impl NSControlTextEditingDelegate for FieldKeys {
        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn command(&self, control: &NSControl, _view: &NSTextView, command: Sel) -> bool {
            let (escape, enter) = (command == sel!(cancelOperation:), command == sel!(insertNewline:));
            if escape {
                close_soon();
            } else if enter {
                let text = control.stringValue().to_string();
                DispatchQueue::main().exec_async(move || {
                    with(|ask, _| ask.submit(&text));
                });
            }
            escape || enter
        }
        #[unsafe(method(controlTextDidChange:))]
        fn changed(&self, _note: &NSNotification) {
            DispatchQueue::main().exec_async(|| {
                with(|ask, _| ask.typing());
            });
        }
    }
    unsafe impl NSTextFieldDelegate for FieldKeys {}
    unsafe impl NSWindowDelegate for FieldKeys {
        /// A click elsewhere closes the box beside the pointer. Later, and not when a new box is up by then.
        #[unsafe(method(windowDidResignKey:))]
        fn away(&self, _note: &NSNotification) {
            DispatchQueue::main().exec_async(|| {
                with(|ask, _| {
                    let left = ask.entry.as_ref().is_some_and(|e| !e.panel.isKeyWindow());
                    if left && ask.flow.stage == Stage::Off {
                        ask.close();
                    }
                });
            });
        }
    }
);
/// Later: the caller is inside the panel that closes.
fn close_soon() {
    DispatchQueue::main().exec_async(|| {
        with(|ask, _| ask.close());
    });
}

/// The whole way from a drawn line to a question, for a test from the shell: about two seconds, without the
/// user's mouse and keyboard. The picture, and what was checked.
pub(crate) fn rehearse(core: &Arc<Core>, line: &[(f32, f32)]) -> Res<(Capture, String)> {
    let mtm = MainThreadMarker::new().ok_or_else(unavailable)?;
    let app = bare_app(mtm);
    let _host = Host::start(core, true).ok_or_else(unavailable)?;
    let (seen, _sub) =
        core.bus.channel(&[EventKind::ScreenCrop, EventKind::UserText, EventKind::ScreenTyping]);
    let line: Vec<Pos2> = line.iter().map(|p| pos2(p.0, p.1)).collect();
    let on = |s: &Rect| line.first().is_some_and(|p| s.contains(*p));
    let Some(screen) = crate::mac::screens().into_iter().find(on) else {
        bail!("No display has that place.")
    };
    let mut said = String::new();
    let mut check = |name: &str, ok: bool| said += &format!("{} {name}\n", if ok { "PASS" } else { "FAIL" });
    let stage = || with(|a, _| (a.flow.stage, a.entry.is_some(), a.papers.len()));

    core.bus.publish(Event::ShortcutPressed { which: Shortcut::Screen });
    pump(&app, 0.4);
    check("the shortcut opens screen mode", stage().is_some_and(|s| s.0 == Stage::Draw && s.2 > 0));
    check("no key or click of ALFRED goes out meanwhile", core.ask_box.closed().is_err());
    for (i, p) in line.iter().enumerate() {
        with(|a, _| if i == 0 { a.begin(*p) } else { a.extend(*p) });
        pump(&app, 0.02);
    }
    with(|a, _| a.end(screen));
    let mut crop = None;
    for _ in 0..50 {
        pump(&app, 0.1);
        if let Some(Event::ScreenCrop { crop: answer }) =
            seen.try_iter().find(|e| e.kind() == EventKind::ScreenCrop)
        {
            crop = answer;
            break;
        }
    }
    let Some(crop) = crop else { bail!("There was no picture: a click is not a line, or see the log.") };
    pump(&app, 0.4);
    check("the box to type in is there", stage().is_some_and(|s| s.0 == Stage::Ask && s.1));
    let half = |a: &mut Ask| a.entry.iter().for_each(|e| e.field.setStringValue(&NSString::from_str("What")));
    with(|a, _| half(a));
    core.bus.publish(Event::Transcript { role: Role::User, text: "hm".into(), is_final: false });
    core.bus.publish(Event::StateChanged { state: State::Speaking });
    pump(&app, 0.1);
    check("a reply leaves half a question alone", stage().is_some_and(|s| s.0 == Stage::Ask && s.1));
    with(|a, _| a.submit("What is this?"));
    pump(&app, 0.1);
    let after: Vec<Event> = seen.try_iter().collect();
    let asked = Event::UserText { text: "What is this?".into(), source: "screen".into() };
    let at = |e: &Event| after.iter().position(|x| x == e);
    let (asked, forgot) = (at(&asked), at(&Event::ScreenCrop { crop: None }));
    check("the question goes out before the picture is let go", asked.is_some() && asked < forgot);
    check("typing takes the microphone out", after.contains(&Event::ScreenTyping { on: true }));
    // The box alone, twice: what was not sent is still there.
    let kind = || core.bus.publish(Event::ShortcutPressed { which: Shortcut::Type });
    let text = || with(|a, _| a.entry.as_ref().map(|e| e.field.stringValue().to_string())).flatten();
    kind();
    pump(&app, 0.1);
    let empty = text();
    with(|a, _| half(a));
    kind();
    pump(&app, 0.1);
    let closed = text();
    kind();
    pump(&app, 0.1);
    check(
        "the box to type in keeps a draft",
        (empty.as_deref(), closed, text().as_deref()) == (Some(""), None, Some("What")),
    );
    // What AppKit posts on a click elsewhere: the rehearsal itself never has the keyboard.
    if let Some(panel) = with(|a, _| a.entry.as_ref().map(|e| e.panel.clone())).flatten() {
        // SAFETY: a notification about a window, with that window.
        unsafe {
            let centre = NSNotificationCenter::defaultCenter();
            centre.postNotificationName_object(NSWindowDidResignKeyNotification, Some(&panel));
        }
    }
    pump(&app, 0.1);
    check("a click elsewhere closes the box", text().is_none());
    kind();
    pump(&app, 0.1);
    check("and keeps the draft", text().as_deref() == Some("What"));
    kind();
    pump(&app, 0.1);
    check(
        "everything is gone at the end",
        stage() == Some((Stage::Off, false, 0)) && core.ask_box.closed().is_ok(),
    );
    Ok((crop, said))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_mode_goes_from_the_shortcut_to_the_answer() {
        let screen = Event::ShortcutPressed { which: Shortcut::Screen };
        let kind = Event::ShortcutPressed { which: Shortcut::Type };
        let picture = Event::ScreenCrop { crop: Some(Capture::default()) };
        let none = Event::ScreenCrop { crop: None };
        let state = |state| Event::StateChanged { state };
        let said = |role| Event::Transcript { role, text: "hm".into(), is_final: false };
        let at = Flow::to;
        for (stage, boxed, event, step) in [
            (Stage::Off, false, &screen, Step::Draw),
            (Stage::Off, true, &screen, Step::Draw),
            (Stage::Draw, false, &screen, Step::Close),
            (Stage::Ask, true, &screen, Step::Close),
            (Stage::Off, false, &kind, Step::TypeBox),
            (Stage::Off, true, &kind, Step::Close),
            (Stage::Ask, true, &kind, Step::Nothing),
            (Stage::Off, false, &picture, Step::Forget), // closed meanwhile
            (Stage::Draw, false, &picture, Step::Forget), // begun again
            (Stage::Wait, false, &picture, Step::AskBox),
            (Stage::Wait, false, &none, Step::Close),
            (Stage::Ask, true, &none, Step::Nothing),
            (Stage::Draw, false, &Event::ShuttingDown, Step::Close),
        ] {
            assert_eq!(at(stage).on(event, boxed), step, "{stage:?} {boxed} {event:?}");
        }

        let mut f = at(Stage::Wait);
        f.on(&picture, false);
        assert_eq!(f.on(&state(State::Speaking), true), Step::Nothing, "a timer, or a noise");
        assert_eq!(f.on(&said(Role::Alfred), true), Step::Nothing);
        assert!(f.typing(true) && !f.typing(true));
        assert_eq!(f.on(&said(Role::User), true), Step::Nothing, "half a question is typed");
        assert!(f.typing(false));
        f.on(&state(State::Idle), true);
        assert_eq!(f.on(&said(Role::User), true), Step::Nothing);
        assert_eq!(f.on(&state(State::Thinking), true), Step::Close, "asked aloud");
        assert_eq!(at(Stage::Draw).on(&state(State::Thinking), false), Step::Nothing);
    }

    #[test]
    fn the_box_stays_on_the_screen_and_off_the_place() {
        let screen = Rect::from_min_size(pos2(-1000.0, 0.0), vec2(1000.0, 800.0));
        for (x, y) in [(-900.0, 100.0), (-60.0, 100.0), (-500.0, 740.0), (-1000.0, 0.0)] {
            let place = Rect::from_min_size(pos2(x, y), vec2(50.0, 40.0));
            let at = box_at(place, screen);
            assert!(screen.contains_rect(at) && !at.intersects(place), "{place:?} {at:?}");
        }
    }
}
