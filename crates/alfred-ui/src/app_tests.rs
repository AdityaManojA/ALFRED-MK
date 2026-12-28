use std::cell::RefCell;
use std::rc::Rc;

use alfred_core::bus::{Link, Playback, Role};
use alfred_core::testkit::TestBed;
use eframe::App as _;
use egui::accesskit;
use egui::{Pos2, RawInput, Vec2, ViewportId, pos2};
use serde_json::json;

use super::*;
use crate::window::{MIN_SIZE, SIZE};

/// What a fake overlay was asked, and how it answers.
#[derive(Default)]
struct Probe {
    visible: bool,
    broken: bool,
    passes: usize,
    escaped: usize,
    area: Option<Rect>,
}
struct FakeOverlay(Rc<RefCell<Probe>>);
impl Overlay for FakeOverlay {
    fn logic(&mut self, _ctx: &Context) {
        self.0.borrow_mut().passes += 1;
    }
    fn visible(&self) -> bool {
        self.0.borrow().visible
    }
    fn show(&mut self, ui: &mut Ui, area: Rect) {
        self.0.borrow_mut().area = Some(area);
        ui.label("overlay");
        assert!(!self.0.borrow().broken, "boom");
    }
    fn on_escape(&mut self) {
        let mut p = self.0.borrow_mut();
        (p.escaped, p.visible) = (p.escaped + 1, false);
    }
}

#[derive(Default)]
struct Player {
    loaded: bool,
    place: HostRect,
    down: bool,
}
struct FakeMedia(Rc<RefCell<Player>>);
impl MediaSurface for FakeMedia {
    fn attach(&mut self, _v: *mut std::ffi::c_void) {}
    fn tick(&mut self) -> Option<f64> {
        self.0.borrow().loaded.then_some(0.5)
    }
    fn video(&self) -> Option<(String, Playback, f64, f64)> {
        self.0.borrow().loaded.then(|| ("Clip".into(), Playback::Playing, 75.0, 300.0))
    }
    fn place(&mut self, r: HostRect) {
        self.0.borrow_mut().place = r;
    }
    fn shutdown(&mut self) {
        self.0.borrow_mut().down = true;
    }
}

struct Rig {
    bed: TestBed,
    ctx: Context,
    app: App,
    probes: Vec<Rc<RefCell<Probe>>>,
    player: Rc<RefCell<Player>>,
    size: Vec2,
    close: bool,
    nodes: Vec<(String, Rect)>,
    out: egui::FullOutput,
}
impl Rig {
    /// Eleven overlays, as alfred_ui_panels gives them.
    fn new() -> Self {
        Self::with(|_| {})
    }
    fn with(setup: impl FnOnce(&TestBed)) -> Self {
        let bed = TestBed::new();
        setup(&bed);
        let probes: Vec<Rc<RefCell<Probe>>> = (0..11).map(|_| Rc::default()).collect();
        let player: Rc<RefCell<Player>> = Rc::default();
        let deps = UiDeps {
            core: bed.core.clone(),
            platform: bed.platform.clone(),
            media: Box::new(FakeMedia(player.clone())),
            overlays: probes.iter().map(|p| Box::new(FakeOverlay(p.clone())) as Box<dyn Overlay>).collect(),
        };
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut app = App::new(deps, bed.core.bus.channel(EventKind::ALL), Arc::default());
        app.prepare(&ctx);
        let mut rig = Self {
            bed,
            ctx,
            app,
            probes,
            player,
            size: SIZE,
            close: false,
            nodes: vec![],
            out: Default::default(),
        };
        rig.pass(vec![]);
        rig.pass(vec![]);
        rig
    }
    fn pass(&mut self, events: Vec<egui::Event>) {
        let mut raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            events,
            focused: true,
            ..Default::default()
        };
        if std::mem::take(&mut self.close) {
            raw.viewports.entry(ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
        }
        self.run(raw);
    }
    fn run(&mut self, mut raw: RawInput) {
        let mut frame = eframe::Frame::_new_kittest();
        self.app.raw_input_hook(&self.ctx, &mut raw);
        let app = &mut self.app;
        self.out = self.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx(), &mut frame);
            app.ui(ui, &mut frame);
        });
        self.out.textures_delta.clear();
        let Some(update) = &self.out.platform_output.accesskit_update else { return };
        let node = |(_, n): &(accesskit::NodeId, accesskit::Node)| {
            let b = n.bounds()?;
            let r = Rect::from_min_max(pos2(b.x0 as f32, b.y0 as f32), pos2(b.x1 as f32, b.y1 as f32));
            Some((n.label().or(n.value())?.to_owned(), r))
        };
        self.nodes = update.nodes.iter().filter_map(node).collect();
    }
    fn find(&self, label: &str) -> Option<Rect> {
        self.nodes.iter().find(|(l, _)| l == label).map(|(_, r)| *r)
    }
    fn click_at(&mut self, at: Pos2) {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.pass(vec![egui::Event::PointerMoved(at)]);
        self.pass(vec![button(true)]);
        self.pass(vec![button(false)]);
        self.pass(vec![]); // what the click published
    }
    fn click(&mut self, label: &str) {
        let at = self.find(label).unwrap_or_else(|| panic!("no {label:?} in {:?}", self.nodes)).center();
        self.click_at(at);
    }
    fn key(&mut self, key: Key) {
        let event = |pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        self.pass(vec![event(true)]);
        self.pass(vec![event(false)]);
    }
    fn publish(&mut self, event: Event) {
        self.bed.core.bus.publish(event);
        self.pass(vec![]);
    }
    fn commands(&self) -> Vec<ViewportCommand> {
        self.out.viewport_output[&ViewportId::ROOT].commands.clone()
    }
    fn count(&self, kind: EventKind) -> usize {
        self.bed.seen(kind).len()
    }
}

#[test]
fn draws_at_both_sizes_in_every_state() {
    use State::*;
    let mut rig = Rig::new();
    for size in [MIN_SIZE, SIZE] {
        rig.size = size;
        for state in [Offline, Initialising, Idle, Listening, Thinking, Speaking, Sleeping, Muted] {
            rig.publish(Event::StateChanged { state });
            assert!(rig.out.shapes.len() > 100, "{state:?} drew {}", rig.out.shapes.len());
            let word = crate::window::status_word(state, false);
            assert!(rig.find(word).is_some(), "{word}");
        }
        let window = Rect::from_min_size(Pos2::ZERO, size);
        for label in ["Settings", "Alfred", "Attach a file", "Mic on", "Stop", "Send", FOOTER_HINT] {
            let r = rig.find(label).or_else(|| (label == "Mic on").then(|| rig.find("Muted")).flatten());
            assert!(window.contains_rect(r.unwrap_or_else(|| panic!("{label}"))), "{label}");
        }
        // The buttons stay inside the input bar.
        let bar = Areas::new(window).input;
        assert!(bar.contains_rect(rig.find("Send").unwrap()));
    }
    assert!(rig.app.orb.emblem.is_some());
}

#[test]
fn long_text_stays_in_its_place() {
    let mut rig = Rig::new();
    rig.size = MIN_SIZE;
    let long = "wide ".repeat(100);
    rig.publish(Event::Transcript { role: Role::Alfred, text: long.clone(), is_final: false });
    rig.publish(Event::Transcript { role: Role::User, text: "w".repeat(300), is_final: true });
    let areas = Areas::new(Rect::from_min_size(Pos2::ZERO, MIN_SIZE));
    let caption = rig.find(&elide(&long, 220)).unwrap();
    assert!(areas.caption.expand(1.0).contains_rect(caption), "{caption:?} in {:?}", areas.caption);
}

#[test]
fn repaints_fast_only_while_the_orb_moves() {
    let mut rig = Rig::new();
    let delay = |rig: &mut Rig| {
        (0..4).for_each(|_| rig.pass(vec![])); // let one-off repaints pass
        rig.out.viewport_output[&ViewportId::ROOT].repaint_delay.as_secs_f64()
    };
    for (state, moving) in [
        (State::Idle, false),
        (State::Listening, true),
        (State::Sleeping, false),
        (State::Speaking, true),
        (State::Thinking, false),
    ] {
        rig.publish(Event::StateChanged { state });
        let d = delay(&mut rig);
        assert_eq!(d < 0.05, moving, "{state:?}: {d}");
        assert!(d <= 60.1); // the clock
    }
    rig.publish(Event::StateChanged { state: State::Speaking });
    rig.app.on_action(&rig.ctx.clone(), Action::Menu(tray::WINDOW.into()));
    assert!(rig.app.hidden);
    assert!(delay(&mut rig) > 0.05);
}

#[test]
fn send_and_enter_publish_the_text_and_clear_the_field() {
    let mut rig = Rig::new();
    rig.pass(vec![egui::Event::Text("  what time is it  ".into())]); // the field has the keyboard
    assert_eq!(rig.app.field, "  what time is it  ");
    rig.click("Send");
    let user = |t: &str| Event::UserText { text: t.into(), source: "ui".into() };
    assert_eq!(rig.bed.seen(EventKind::UserText), [user("what time is it")]);
    assert_eq!(rig.app.field, "");
    rig.pass(vec![egui::Event::Text("second".into())]);
    rig.key(Key::Enter);
    assert_eq!(rig.bed.seen(EventKind::UserText).last(), Some(&user("second")));
    rig.pass(vec![egui::Event::Text("   ".into())]);
    rig.key(Key::Enter);
    assert_eq!(rig.count(EventKind::UserText), 2); // blank text sends nothing
}

#[test]
fn escape_goes_to_the_topmost_overlay_then_the_video_then_interrupts() {
    let mut rig = Rig::new();
    rig.key(Key::Escape);
    assert_eq!(rig.count(EventKind::Interrupt), 1);
    rig.probes[2].borrow_mut().visible = true;
    rig.probes[5].borrow_mut().visible = true;
    rig.player.borrow_mut().loaded = true;
    rig.key(Key::Escape);
    assert_eq!((rig.probes[5].borrow().escaped, rig.probes[2].borrow().escaped), (1, 0));
    rig.key(Key::Escape); // the video lies above the content panel
    assert_eq!(rig.bed.seen(EventKind::VideoCommand), [Event::VideoCommand { cmd: VideoCmd::Stop }]);
    rig.player.borrow_mut().loaded = false;
    rig.key(Key::Escape);
    assert_eq!(rig.probes[2].borrow().escaped, 1);
    assert_eq!(rig.count(EventKind::Interrupt), 1);
    rig.pass(vec![egui::Event::Text("x".into())]);
    assert_eq!(rig.app.field, "x"); // the field kept the keyboard
    rig.click("Stop");
    assert_eq!(rig.count(EventKind::Interrupt), 2);
}

#[test]
fn f4_and_the_button_mute_and_follow_the_hardware() {
    let mut rig = Rig::new();
    rig.key(Key::F4);
    assert_eq!(rig.bed.seen(EventKind::SetMuted), [Event::SetMuted { muted: true }]);
    assert_eq!(rig.app.view.status().0, "Muted");
    let row = Areas::new(Rect::from_min_size(Pos2::ZERO, SIZE)).input;
    let button = rig.nodes.iter().find(|(l, r)| l == "Muted" && row.contains_rect(*r)).unwrap().1;
    rig.click_at(button.center());
    assert_eq!(rig.count(EventKind::SetMuted), 2);
    assert!(rig.find("Mic on").is_some());
    rig.publish(Event::MicMuted { muted: true });
    assert_eq!(rig.app.view.status().0, "Muted");
    let press = |pressed| egui::Event::Key {
        key: Key::F11,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    rig.pass(vec![press(true)]);
    assert!(rig.commands().contains(&ViewportCommand::Fullscreen(true)));
}

#[test]
fn a_broken_overlay_is_removed_and_the_window_goes_on() {
    let mut rig = Rig::new();
    {
        let mut p = rig.probes[3].borrow_mut();
        (p.visible, p.broken) = (true, true);
    }
    rig.probes[8].borrow_mut().visible = true;
    rig.pass(vec![]);
    assert_eq!(rig.app.layers.len(), 10);
    let passes = rig.probes[8].borrow().passes;
    rig.pass(vec![]);
    assert_eq!(rig.probes[8].borrow().passes, passes + 1);
    let areas = Areas::new(Rect::from_min_size(Pos2::ZERO, SIZE));
    assert_eq!(rig.probes[8].borrow().area, Some(areas.middle));
    assert!(rig.app.layers.iter().filter(|l| l.above_video).count() == 6);
}

#[test]
fn the_picture_makes_way_for_a_confirmation() {
    let mut rig = Rig::new();
    rig.player.borrow_mut().loaded = true;
    rig.pass(vec![]);
    rig.pass(vec![]);
    let areas = Areas::new(Rect::from_min_size(Pos2::ZERO, SIZE));
    let (_, picture) = video::place(areas.above_you());
    assert_eq!(rig.player.borrow().place, video::host(picture));
    assert!(rig.find("1:15 / 5:00").is_some());
    rig.click("Pause");
    rig.click("Full screen");
    rig.click("Close");
    let cmds = [VideoCmd::Pause, VideoCmd::Fullscreen, VideoCmd::Stop];
    assert_eq!(rig.bed.seen(EventKind::VideoCommand), cmds.map(|cmd| Event::VideoCommand { cmd }));
    let slider = rig.find("Position").unwrap();
    rig.click_at(slider.center());
    let last = rig.bed.seen(EventKind::VideoCommand).pop();
    let Some(Event::VideoCommand { cmd: VideoCmd::Seek(to) }) = last else { panic!("{last:?}") };
    assert!((100.0..200.0).contains(&to), "{to}");
    assert_eq!(rig.count(EventKind::VideoCommand), 4); // one seek for one click
    rig.click_at(picture.center());
    rig.click_at(picture.center());
    assert_eq!(rig.count(EventKind::ToggleAwake), 0); // the orb behind it gets nothing
    rig.publish(Event::VideoCommand { cmd: VideoCmd::Volume(20) });
    assert_eq!(rig.app.transport.volume, 20);
    rig.probes[5].borrow_mut().visible = true;
    rig.pass(vec![]);
    assert_eq!(rig.player.borrow().place, HostRect::default());
}

#[test]
fn the_transport_bar_lies_over_a_content_panel() {
    /// Keeps its place like alfred_ui_panels: it asks for the top on every pass.
    struct Panel;
    impl Overlay for Panel {
        fn logic(&mut self, ctx: &Context) {
            let layer = egui::LayerId::new(egui::Order::Middle, egui::Id::unique("panel"));
            ctx.memory_mut(|m| m.areas_mut().move_to_top(layer));
        }
        fn visible(&self) -> bool {
            true
        }
        fn show(&mut self, ui: &mut Ui, area: Rect) {
            let panel = egui::Area::new(egui::Id::unique("panel")).fixed_pos(area.min).fade_in(false);
            panel.show(ui.ctx(), |ui| ui.allocate_rect(area, Sense::click_and_drag()));
        }
    }
    let mut rig = Rig::new();
    rig.app.layers[2].overlay = Box::new(Panel);
    rig.pass(vec![]);
    rig.player.borrow_mut().loaded = true;
    (0..3).for_each(|_| rig.pass(vec![]));
    rig.click("Pause");
    assert_eq!(rig.bed.seen(EventKind::VideoCommand), [Event::VideoCommand { cmd: VideoCmd::Pause }]);
}

#[test]
fn a_hidden_window_still_shows_and_quits() {
    let mut rig = Rig::new();
    rig.app.on_action(&rig.ctx.clone(), Action::Menu(tray::WINDOW.into()));
    // eframe runs only logic(), outside a pass, while the window is hidden.
    let hidden = |rig: &mut Rig, close: bool| {
        let mut raw = RawInput::default();
        let info = raw.viewports.entry(ViewportId::ROOT).or_default();
        info.occluded = Some(true);
        info.events.extend(close.then_some(egui::ViewportEvent::Close));
        let (app, mut frame) = (&mut rig.app, eframe::Frame::_new_kittest());
        app.raw_input_hook(&rig.ctx, &mut raw);
        let out = rig.ctx.run_logic(&raw, |ctx| app.logic(ctx, &mut frame));
        out.viewport_commands.get(&ViewportId::ROOT).cloned().unwrap_or_default()
    };
    hidden(&mut rig, false);
    assert!(rig.app.hidden);
    let text = String::new;
    for event in [
        Event::ShowWindow,
        Event::OpenSettings,
        Event::OpenPermissions { row: None },
        Event::OpenMemory,
        Event::OpenSettingsPage { page: text() },
        Event::OpenGuide,
        Event::ConfirmRequested { key: text(), title: text(), detail: text(), timeout_s: 90.0 },
        Event::NeedsSetup { reason: "invalid_key".into() },
        Event::ShowContent { title: text(), text: text() },
        Event::ShowImage { path: text(), caption: text(), index: 0, total: 1 },
        Event::VideoRequested { url: text(), title: text(), start_s: 0.0, headers: Default::default() },
    ] {
        rig.app.hide(&rig.ctx.clone());
        hidden(&mut rig, false);
        rig.bed.core.bus.publish(event.clone());
        assert!(hidden(&mut rig, false).contains(&ViewportCommand::Visible(true)), "{event:?}");
        assert!(!rig.app.hidden, "{event:?}");
    }
    rig.app.hide(&rig.ctx.clone());
    hidden(&mut rig, false);
    assert!(hidden(&mut rig, true).contains(&ViewportCommand::CancelClose));
    rig.bed.core.bus.publish(Event::ShuttingDown);
    assert!(hidden(&mut rig, false).contains(&ViewportCommand::Close));
    assert!(!hidden(&mut rig, true).contains(&ViewportCommand::CancelClose));
}

#[test]
fn the_window_shortcut_hides_it_only_in_front_of_the_user() {
    let mut rig = Rig::new();
    let press = |rig: &mut Rig, focused: bool| {
        rig.bed.core.bus.publish(Event::ShortcutPressed { which: Shortcut::Window });
        rig.run(RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SIZE)),
            focused,
            ..Default::default()
        });
        let shown = rig.commands().into_iter().find_map(|c| match c {
            ViewportCommand::Visible(on) => Some(on),
            _ => None,
        });
        (shown, rig.app.hidden)
    };
    assert_eq!(press(&mut rig, false), (Some(true), false), "behind another app: it comes forward");
    assert_eq!(press(&mut rig, true), (Some(false), true));
    assert_eq!(press(&mut rig, true), (Some(true), false), "hidden, whatever the focus says");
}

#[test]
fn a_wayland_window_is_minimised_and_known_to_be_back_once_it_has_the_keyboard() {
    let mut rig = Rig::new();
    rig.app.wayland = true;
    rig.close = true;
    rig.pass(vec![]);
    let sent = rig.commands();
    assert!(sent.contains(&ViewportCommand::Minimized(true)), "{sent:?}");
    assert!(!sent.contains(&ViewportCommand::Visible(false)) && rig.app.hidden);
    let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, SIZE));
    rig.run(RawInput { screen_rect, focused: false, ..Default::default() });
    rig.bed.core.bus.publish(Event::ShowWindow);
    rig.run(RawInput { screen_rect, focused: false, ..Default::default() });
    assert!(rig.app.hidden, "only the task bar brings it back");
    rig.pass(vec![]);
    assert!(!rig.app.hidden);
}

#[test]
fn odd_sizes_and_times_do_not_panic() {
    let mut rig = Rig::new();
    rig.player.borrow_mut().loaded = true;
    rig.probes[5].borrow_mut().visible = true;
    for size in [vec2(0.0, 0.0), vec2(1.0, 1.0), vec2(200.0, 90.0), vec2(6000.0, 300.0)] {
        rig.size = size;
        (0..2).for_each(|_| rig.pass(vec![]));
        rig.probes[5].borrow_mut().visible = false;
    }
}

#[test]
fn a_double_click_on_the_orb_wakes_and_one_click_stops() {
    let mut rig = Rig::new();
    let at = Areas::new(Rect::from_min_size(Pos2::ZERO, SIZE)).orb.center();
    rig.click_at(at);
    assert_eq!(rig.count(EventKind::ToggleAwake), 0);
    rig.click_at(at);
    assert_eq!((rig.count(EventKind::ToggleAwake), rig.count(EventKind::Interrupt)), (1, 0));
    rig.publish(Event::StateChanged { state: State::Speaking });
    (0..60).for_each(|_| rig.pass(vec![])); // time passes: not a triple click
    rig.click_at(at);
    assert_eq!((rig.count(EventKind::ToggleAwake), rig.count(EventKind::Interrupt)), (1, 1));
    rig.publish(Event::StateChanged { state: State::Idle });
    rig.click_at(at); // a double click that began as a stop does not put him to sleep
    assert_eq!((rig.count(EventKind::ToggleAwake), rig.count(EventKind::Interrupt)), (1, 1));
}

#[test]
fn retry_and_settings_buttons() {
    let mut rig = Rig::new();
    assert!(rig.find("Retry").is_none());
    let detail = "No internet".into();
    rig.publish(Event::LinkStatus { link: Link::Offline, detail, retry_in_s: 8.0 });
    rig.pass(vec![]);
    assert!(rig.find("No internet · retry in 8 s").is_some());
    rig.click("Retry");
    rig.click("Settings");
    assert_eq!((rig.count(EventKind::RetryRequested), rig.count(EventKind::OpenSettings)), (1, 1));
}

#[test]
fn the_quick_buttons_fit_and_ask() {
    let mut rig = Rig::new();
    rig.size = MIN_SIZE;
    (0..2).for_each(|_| rig.pass(vec![]));
    let row = Areas::new(Rect::from_min_size(Pos2::ZERO, MIN_SIZE)).quick;
    for (name, kind) in [
        ("New chat", EventKind::NewChat),
        ("My day", EventKind::UserText),
        ("Memory", EventKind::OpenMemory),
        ("Skills", EventKind::OpenSettingsPage),
    ] {
        let at = rig.find(name).unwrap();
        assert!(row.expand(1.0).contains_rect(at), "{name} {at:?} in {row:?}");
        rig.click(name);
        assert_eq!(rig.count(kind), 1, "{name}");
    }
}

#[test]
fn files_come_from_the_dialog_and_from_a_drop() {
    #[derive(Debug)]
    struct Dropped(PathBuf);
    impl egui::DroppedFile for Dropped {
        fn path(&self) -> &std::path::Path {
            &self.0
        }
        fn bytes(&self) -> Result<Vec<u8>, String> {
            Err("not read here".into())
        }
    }
    let mut rig = Rig::new();
    let file = rig.bed.dir.join("notes.txt");
    std::fs::write(&file, "hi").unwrap();
    rig.app.picking = true;
    rig.app.tell.send(Action::Picked(Some(file.clone()))).unwrap();
    rig.pass(vec![]);
    let attached = Event::FileAttached { path: file.to_string_lossy().into_owned() };
    assert_eq!(rig.bed.seen(EventKind::FileAttached), std::slice::from_ref(&attached));
    assert!(!rig.app.picking && rig.app.view.file == "Attached notes.txt");
    for path in [file, rig.bed.dir.clone(), rig.bed.dir.join("gone")] {
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, SIZE));
        let dropped_files = vec![Arc::new(Dropped(path)) as egui::DroppedFileHandle];
        rig.run(RawInput { screen_rect, dropped_files, focused: true, ..Default::default() });
    }
    rig.app.tell.send(Action::Picked(None)).unwrap(); // cancelled
    rig.pass(vec![]);
    assert_eq!(rig.count(EventKind::FileAttached), 2); // folders and missing files are not attached
}

#[test]
fn a_new_name_and_the_blur_setting_apply_at_once() {
    let mut rig = Rig::new();
    rig.bed.core.config.set("assistant_name", json!("Jeeves")).unwrap();
    rig.bed.core.config.set("ui_frosted", json!(false)).unwrap();
    rig.bed
        .core
        .bus
        .publish(Event::ConfigChanged { keys: vec!["assistant_name".into(), "ui_frosted".into()] });
    rig.pass(vec![]);
    assert!(rig.commands().contains(&ViewportCommand::Title("JEEVES".into())));
    assert!(rig.find("Jeeves").is_some() && !rig.app.frosted);
}

#[test]
fn closing_without_a_tray_asks_to_quit_once() {
    let mut rig = Rig::new();
    rig.close = true;
    rig.pass(vec![]);
    assert!(rig.commands().contains(&ViewportCommand::CancelClose));
    assert!(rig.commands().contains(&ViewportCommand::Visible(false)));
    rig.close = true;
    rig.pass(vec![]);
    assert_eq!(rig.count(EventKind::QuitRequested), 1);
    rig.bed.core.bus.publish(Event::ShuttingDown);
    rig.pass(vec![]);
    assert!(rig.commands().contains(&ViewportCommand::Close));
    rig.close = true;
    rig.pass(vec![]);
    assert!(!rig.commands().contains(&ViewportCommand::CancelClose)); // now it may close
    rig.app.on_exit(None);
    assert!(rig.player.borrow().down);
    assert_eq!(rig.count(EventKind::QuitRequested), 1);
}

#[test]
fn a_loop_that_ends_by_itself_asks_to_quit() {
    let mut rig = Rig::new();
    rig.app.on_exit(None);
    assert_eq!(rig.count(EventKind::QuitRequested), 1);
    assert!(rig.app.ending.load(Ordering::Relaxed)); // so run() does not ask again
}

#[test]
fn the_tray_menu_hides_shows_and_forwards() {
    let mut rig = Rig::new();
    let menu = |rig: &mut Rig, id: &str| {
        rig.app.tell.send(Action::Menu(id.into())).unwrap();
        rig.pass(vec![]);
    };
    menu(&mut rig, tray::WINDOW);
    assert!(rig.app.hidden && rig.commands().contains(&ViewportCommand::Visible(false)));
    menu(&mut rig, tray::WINDOW);
    let shown = rig.commands();
    assert!(!rig.app.hidden && shown.contains(&ViewportCommand::Visible(true)));
    assert!(shown.contains(&ViewportCommand::Focus));
    menu(&mut rig, tray::WINDOW);
    rig.publish(Event::ShowWindow); // the Dock
    assert!(!rig.app.hidden);
    menu(&mut rig, tray::WINDOW);
    menu(&mut rig, tray::SETTINGS); // the sheet lives in the window
    rig.pass(vec![]);
    assert!(!rig.app.hidden);
    for id in [tray::MUTE, tray::AWAKE, tray::QUIT] {
        menu(&mut rig, id);
    }
    let kinds =
        [EventKind::OpenSettings, EventKind::SetMuted, EventKind::ToggleAwake, EventKind::QuitRequested];
    assert_eq!(kinds.map(|k| rig.count(k)), [1; 4]);
}

#[test]
fn the_tray_brings_a_minimised_window_back() {
    let mut rig = Rig::new();
    let mut raw = RawInput::default();
    raw.viewports.entry(ViewportId::ROOT).or_default().minimized = Some(true);
    let app = &mut rig.app;
    let out = rig.ctx.run_logic(&raw, |ctx| app.on_action(ctx, Action::Menu(tray::WINDOW.into())));
    assert!(!rig.app.hidden);
    assert!(out.viewport_commands[&ViewportId::ROOT].contains(&ViewportCommand::Minimized(false)));
}

#[test]
fn hiding_lets_go_of_the_microphone() {
    let mut rig = Rig::with(|bed| bed.core.config.set("push_to_talk_enabled", json!(true)).unwrap());
    let config = rig.bed.core.config.clone();
    rig.app.hotkeys.start(None, &config);
    let space = |pressed| egui::Event::Key {
        key: Key::Space,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::CTRL,
    };
    rig.pass(vec![space(true), egui::Event::Text(" ".into())]);
    assert_eq!(rig.bed.seen(EventKind::PttHeld), [Event::PttHeld { down: true }]);
    assert_eq!(rig.app.field, "");
    rig.app.on_action(&rig.ctx.clone(), Action::Menu(tray::WINDOW.into()));
    assert_eq!(rig.bed.seen(EventKind::PttHeld).last(), Some(&Event::PttHeld { down: false }));
}

#[test]
fn block_on_waits_for_another_thread() {
    let state = Arc::new(parking_lot::Mutex::new((false, None::<std::task::Waker>)));
    let other = state.clone();
    std::thread::spawn(move || {
        let mut s = other.lock();
        s.0 = true;
        if let Some(w) = s.1.take() {
            w.wake()
        }
    });
    let answer = block_on(std::future::poll_fn(|cx| {
        let mut s = state.lock();
        s.1 = Some(cx.waker().clone());
        if s.0 { std::task::Poll::Ready(7) } else { std::task::Poll::Pending }
    }));
    assert_eq!(answer, 7);
}

#[test]
fn the_menu_bar_item_opens_screen_mode() {
    let mut rig = Rig::new();
    rig.app.tell.send(Action::Menu(tray::SCREEN.into())).unwrap();
    rig.pass(vec![]);
    let want = Event::ShortcutPressed { which: Shortcut::Screen };
    assert_eq!(rig.bed.seen(EventKind::ShortcutPressed), [want]);
}

#[test]
fn a_quiet_line_says_what_is_left_of_the_setup() {
    let mut rig = Rig::new();
    assert!(rig.app.view.setup_line().is_none(), "nobody has looked yet");
    let tested = |grant| Event::PermissionsTested { rows: vec![(Perm::Camera, grant)] };
    let shown = |rig: &mut Rig, event| {
        rig.publish(event);
        rig.pass(vec![]);
        rig.app.view.setup_line()
    };
    assert_eq!(shown(&mut rig, tested(Grant::Denied)).as_deref(), Some("Setup: 3 things left"));
    assert_eq!(shown(&mut rig, tested(Grant::Granted)).as_deref(), Some("Setup: 2 things left"));
    rig.size = MIN_SIZE;
    (0..2).for_each(|_| rig.pass(vec![]));
    let footer = Areas::new(Rect::from_min_size(Pos2::ZERO, MIN_SIZE)).footer;
    assert!(footer.contains_rect(rig.find("Setup: 2 things left").unwrap()));
    rig.click("Setup: 2 things left");
    let page = Event::OpenSettingsPage { page: "Setup".into() };
    assert_eq!(rig.bed.seen(EventKind::OpenSettingsPage), [page]);

    let core = rig.bed.core.clone();
    core.config.set("gemini_api_key", "test-key".into()).unwrap();
    let changed = |key: &str| Event::ConfigChanged { keys: vec![key.into()] };
    assert_eq!(shown(&mut rig, changed("gemini_api_key")).as_deref(), Some("Setup: 1 thing left"));
    core.config.update(core.guard.create_notes(core.paths.user_home()).unwrap()).unwrap();
    assert_eq!(shown(&mut rig, changed("notes_folder")), None);
    assert!(rig.find("Setup: 1 thing left").is_none());
}
