//! The eframe app: one pass drains the events, then draws.
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use alfred_core::Core;
use alfred_core::bus::{Event, EventKind, State, Subscription, VideoCmd};
use alfred_core::keys::Shortcut;
use alfred_core::platform::{Grant, Perm};
use alfred_core::setup;
use alfred_core::ui::{HostRect, MediaSurface};
use alfred_ui_kit::{Overlay, UiDeps, primary_button, theme};
use chrono::Timelike;
use egui::{
    Align, Button, Context, FontId, Key, Label, Layout, Modifiers, Rect, RichText, Sense, Stroke, Ui,
    UiBuilder, ViewportCommand, vec2,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::frost::{self, Frost};
use crate::hotkey::{self, Hotkeys};
use crate::orb::{self, Orb};
use crate::tray::{self, Tray};
use crate::video::{self, Transport};
use crate::window::{Areas, FOOTER_HINT, Place, View, elide, title};

/// ConfirmBanner, SettingsSheet, SetupPanel, PermissionsPanel, MemoryPanel and Guide: the last ones alfred_ui_panels::overlays() gives.
/// They lie above the video, whose native picture would cover them.
const ABOVE_VIDEO: usize = 6;
/// A double click that began as a stop is over by then.
const ORB_STOP_S: f64 = 0.7;

/// From the tray, the file dialog and the image worker.
enum Action {
    Menu(String),
    Picked(Option<PathBuf>),
    Emblem(egui::ColorImage),
    /// How many things of the setup are left.
    Setup(usize),
}
struct Layer {
    id: usize,
    above_video: bool,
    overlay: Box<dyn Overlay>,
}

/// None, and a line in the log, when the overlay panicked.
fn guarded<R>(layer: &mut Layer, f: impl FnOnce(&mut dyn Overlay) -> R) -> Option<R> {
    let done = catch_unwind(AssertUnwindSafe(|| f(layer.overlay.as_mut())));
    done.map_err(|_| log::error!("overlay {} broke and was removed", layer.id)).ok()
}

pub(crate) struct App {
    core: Arc<Core>,
    media: Box<dyn MediaSurface>,
    layers: Vec<Layer>,
    events: Receiver<Event>,
    /// Dropping them ends the events.
    subscriptions: Vec<Subscription>,
    actions: Receiver<Action>,
    tell: Sender<Action>,
    view: View,
    orb: Orb,
    /// When a click on it last stopped him.
    orb_stop: f64,
    transport: Transport,
    frost: Frost,
    frosted: bool,
    hotkeys: Hotkeys,
    tray: Option<Tray>,
    /// The last test of the permissions; None before the first one.
    grants: Option<Vec<(Perm, Grant)>>,
    field: String,
    focus_field: bool,
    picking: bool,
    hidden: bool,
    /// A native Wayland window, for want of an X server: it can be minimised, but not hidden or raised.
    wayland: bool,
    #[cfg(target_os = "linux")]
    x11: Option<u32>,
    /// The window has the keyboard.
    focused: bool,
    /// ShuttingDown came: the window may really close.
    closing: bool,
    /// Shared with run(): the shutdown was asked for or is under way.
    ending: Arc<AtomicBool>,
    place: Option<Place>,
    #[cfg(target_os = "macos")]
    native: Option<(
        objc2::rc::Retained<crate::mac::DockEvents>,
        Option<tray_icon::menu::Menu>,
        Option<crate::marks::mac::Host>,
        Option<crate::marks::ask::Host>,
    )>,
    #[cfg(target_os = "macos")]
    notch: Option<crate::marks::mac_notch::Host>,
    #[cfg(target_os = "macos")]
    helper: Option<crate::marks::mac_helper::Host>,
}

impl App {
    /// Everything that needs no window.
    fn new(deps: UiDeps, events: (Receiver<Event>, Subscription), ending: Arc<AtomicBool>) -> Self {
        let UiDeps { core, media, overlays, .. } = deps;
        let first_above = overlays.len().saturating_sub(ABOVE_VIDEO);
        let layers = overlays.into_iter().enumerate();
        let (tell, actions) = channel();
        Self {
            media,
            layers: layers
                .map(|(id, overlay)| Layer { id, above_video: id >= first_above, overlay })
                .collect(),
            events: events.0,
            subscriptions: vec![events.1],
            actions,
            tell,
            view: View::new(core.config.assistant_name()),
            orb: Orb::default(),
            orb_stop: f64::NEG_INFINITY,
            transport: Transport::default(),
            frost: Frost::default(),
            frosted: core.config.flag("ui_frosted"),
            hotkeys: Hotkeys::new(&core),
            focused: false,
            tray: None,
            grants: None,
            field: String::new(),
            focus_field: true,
            picking: false,
            hidden: false,
            wayland: false,
            #[cfg(target_os = "linux")]
            x11: None,
            closing: false,
            ending,
            place: None,
            #[cfg(target_os = "macos")]
            native: None,
            #[cfg(target_os = "macos")]
            notch: None,
            #[cfg(target_os = "macos")]
            helper: None,
            core,
        }
    }

    /// What needs the egui context, but no window.
    fn prepare(&mut self, ctx: &Context) {
        theme::install(ctx, &self.core.paths);
        // The native picture is placed in points; Cmd+Plus would move it away from its frame.
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        // A blinking cursor would draw the idle window twice a second.
        ctx.all_styles_mut(|s| s.visuals.text_cursor.blink = false);
        let wake = ctx.clone();
        let repaint = Arc::new(move |_: &Event| wake.request_repaint());
        self.subscriptions.push(self.core.bus.subscribe(EventKind::ALL, repaint));
        let (tell, ctx, path) = (self.tell.clone(), ctx.clone(), self.core.paths.emblem_file());
        let load = move || {
            if let Some(image) = orb::load_emblem(&path) {
                let _ = tell.send(Action::Emblem(image));
                ctx.request_repaint();
            }
        };
        self.core.workers.spawn("emblem", Box::new(load));
    }

    /// Called by eframe with the event loop running and the window made but not shown.
    pub(crate) fn open(
        cc: &eframe::CreationContext<'_>,
        deps: UiDeps,
        events: (Receiver<Event>, Subscription),
        ending: Arc<AtomicBool>,
    ) -> Self {
        #[cfg(target_os = "macos")]
        let platform = deps.platform.clone();
        let mut app = Self::new(deps, events, ending);
        app.prepare(&cc.egui_ctx);
        let handle = cc.window_handle().map(|h| h.as_raw());
        app.wayland = matches!(handle, Ok(RawWindowHandle::Wayland(_)));
        #[cfg(target_os = "linux")]
        if let Ok(RawWindowHandle::Xlib(h)) = handle {
            app.x11 = Some(h.window as u32);
        }
        app.media.attach(match handle {
            Ok(RawWindowHandle::AppKit(h)) => h.ns_view.as_ptr(),
            _ => std::ptr::null_mut(),
        });
        let (tell, ctx) = (parking_lot::Mutex::new(app.tell.clone()), cc.egui_ctx.clone());
        tray::on_click(move |id| {
            let _ = tell.lock().send(Action::Menu(id.to_owned()));
            ctx.request_repaint();
        });
        let name = app.view.name.clone();
        app.tray = Tray::new(&app.core, &name).map_err(|e| log::error!("tray unavailable: {e}")).ok();
        #[cfg(target_os = "macos")]
        {
            let menu = tray::app_menu(&name).map_err(|e| log::error!("menu unavailable: {e}")).ok();
            let dock = crate::mac::DockEvents::listen(app.core.bus.clone());
            let marks = crate::marks::mac::Host::start(&app.core, false);
            app.native = Some((dock, menu, marks, crate::marks::ask::Host::start(&app.core, false)));
            app.notch = crate::marks::mac_notch::Host::start(&app.core, false);
            let test = Arc::new(move |which| platform.permission(which));
            app.helper = crate::marks::mac_helper::Host::start(&app.core, test, false);
        }
        let registrar = hotkey::system(&app.core, &app.hotkeys.shared);
        app.hotkeys.start(registrar, &app.core.config);
        app
    }

    fn publish(&self, event: Event) {
        self.core.bus.publish(event);
    }

    // ---- the window ----
    fn show(&mut self, ctx: &Context) {
        self.hidden &= self.wayland; // there it comes back only when the user clicks it in the task bar
        if self.wayland {
            let mark = egui::UserAttentionType::Informational;
            ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(mark));
        }
        #[cfg(target_os = "linux")]
        if let Some(window) = self.x11 {
            let raise = move || {
                // By then this pass is over and the window manager knows the window again.
                std::thread::sleep(Duration::from_millis(150));
                if let Err(e) = crate::x11::raise(window) {
                    log::warn!("the window was not raised: {e}");
                }
            };
            self.core.workers.spawn("raise-window", Box::new(raise));
        }
        for command in
            [ViewportCommand::Visible(true), ViewportCommand::Minimized(false), ViewportCommand::Focus]
        {
            ctx.send_viewport_cmd(command);
        }
        self.frost.again(); // showing resets the blur
        ctx.request_repaint();
    }
    fn hide(&mut self, ctx: &Context) {
        self.hidden = true;
        self.save_place();
        self.hotkeys.release_chord(); // no key-up reaches a hidden window
        if ctx.input(|i| i.viewport().fullscreen == Some(true)) {
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
        }
        ctx.send_viewport_cmd(match self.wayland {
            true => ViewportCommand::Minimized(true),
            false => ViewportCommand::Visible(false),
        });
    }
    /// Out of sight: in the tray, or minimised to the taskbar.
    fn away(&self, ctx: &Context) -> bool {
        self.hidden || ctx.input(|i| i.viewport().minimized == Some(true))
    }
    fn save_place(&self) {
        if let Some(Err(e)) = self.place.map(|p| p.save(&self.core.paths)) {
            log::warn!("the window position was not saved: {e}");
        }
    }
    /// The close button hides the window when a tray can bring it back, else it means quit.
    fn close_button(&mut self, ctx: &Context) {
        if self.closing || !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        if !self.hidden {
            self.hide(ctx);
            if self.tray.is_none() {
                log::info!("quit: the window was closed and there is no tray icon");
                self.publish(Event::QuitRequested);
            }
        }
    }

    // ---- events ----
    fn on_event(&mut self, ctx: &Context, event: Event) {
        self.view.apply(&event);
        match event {
            // All but the first two draw into the window, which may be hidden in the tray.
            Event::ShowWindow
            | Event::OpenSettings
            | Event::OpenPermissions { .. }
            | Event::OpenMemory
            | Event::OpenSettingsPage { .. }
            | Event::OpenGuide
            | Event::ConfirmRequested { .. }
            | Event::NeedsSetup { .. }
            | Event::ShowContent { .. }
            | Event::ShowImage { .. }
            | Event::VideoRequested { .. } => self.show(ctx),
            Event::ConfigChanged { keys } => {
                let has = |k: &str| keys.iter().any(|x| x == k);
                if has("assistant_name") {
                    self.view.name = self.core.config.assistant_name();
                    ctx.send_viewport_cmd(ViewportCommand::Title(title(&self.view.name)));
                }
                if has("ui_frosted") {
                    self.frosted = self.core.config.flag("ui_frosted");
                    self.frost.again();
                }
                self.hotkeys.config_changed(&keys, &self.core.config);
                if keys.iter().any(|k| k.starts_with("notes_") || k.contains("api_key")) {
                    self.count_setup(ctx);
                }
            }
            Event::PermissionsTested { rows } => {
                self.grants = Some(rows);
                self.count_setup(ctx);
            }
            Event::ShortcutPressed { which: Shortcut::Window } if self.focused && !self.hidden => {
                self.hide(ctx)
            }
            Event::ShortcutPressed { which: Shortcut::Window } => self.show(ctx),
            Event::RecordingShortcut { on } => self.hotkeys.recording(on, &self.core.config),
            Event::VideoCommand { cmd: VideoCmd::Volume(v) } => self.transport.volume = v.min(100),
            Event::ShuttingDown => {
                self.closing = true;
                self.ending.store(true, Ordering::Relaxed);
                self.save_place();
                self.hotkeys.release();
                self.tray = None;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            _ => {}
        }
    }
    /// Looks on the disk, so on a worker.
    fn count_setup(&self, ctx: &Context) {
        let Some(grants) = self.grants.clone() else { return };
        let (core, tell, ctx) = (self.core.clone(), self.tell.clone(), ctx.clone());
        let count = move || {
            let _ = tell.send(Action::Setup(setup::left(&setup::steps(&core, &grants))));
            ctx.request_repaint();
        };
        self.core.workers.spawn("setup-steps", Box::new(count));
    }
    fn on_action(&mut self, ctx: &Context, action: Action) {
        match action {
            Action::Menu(id) => match id.as_str() {
                tray::WINDOW if self.away(ctx) => self.show(ctx),
                tray::WINDOW => self.hide(ctx),
                tray::MUTE => self.toggle_mute(),
                tray::AWAKE => self.publish(Event::ToggleAwake),
                tray::SCREEN => self.publish(Event::ShortcutPressed { which: Shortcut::Screen }),
                tray::SETTINGS => self.publish(Event::OpenSettings),
                tray::QUIT => {
                    log::info!("quit: chosen in the tray menu");
                    self.publish(Event::QuitRequested)
                }
                _ => {}
            },
            Action::Picked(path) => {
                self.picking = false;
                if let Some(path) = path {
                    self.attach(path);
                }
            }
            Action::Setup(left) => self.view.setup = left,
            Action::Emblem(image) => {
                self.orb.emblem = Some(ctx.load_texture("emblem", image, egui::TextureOptions::LINEAR))
            }
        }
    }

    // ---- window -> bus ----
    fn toggle_mute(&self) {
        self.publish(Event::SetMuted { muted: !self.view.is_muted() });
    }
    fn send(&mut self) {
        let text = std::mem::take(&mut self.field).trim().to_owned();
        self.focus_field = true;
        if !text.is_empty() {
            self.publish(Event::UserText { text, source: "ui".into() });
        }
    }
    fn attach(&mut self, path: PathBuf) {
        if !path.is_file() {
            return;
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        self.view.file = elide(&format!("Attached {name}"), 90);
        self.publish(Event::FileAttached { path: path.to_string_lossy().into_owned() });
    }
    /// The dialog opens here, on the main thread; a worker waits for the answer.
    fn pick_file(&mut self, ctx: &Context) {
        if std::mem::replace(&mut self.picking, true) {
            return;
        }
        let answer = rfd::AsyncFileDialog::new().set_title("Attach a file").pick_file();
        let (tell, ctx) = (self.tell.clone(), ctx.clone());
        let wait = move || {
            let picked = block_on(answer).map(|f| f.path().to_owned());
            let _ = tell.send(Action::Picked(picked));
            ctx.request_repaint();
        };
        self.core.workers.spawn("file-dialog", Box::new(wait));
    }
    /// The topmost overlay that wants it, else the video, else Interrupt. The video lies below
    /// the last ABOVE_VIDEO overlays.
    fn escape(&mut self) {
        let video = self.media.video().is_some();
        for i in (0..self.layers.len()).rev() {
            if video && !self.layers[i].above_video {
                break;
            }
            let taken = guarded(&mut self.layers[i], |o| {
                let wants = o.wants_escape();
                if wants {
                    o.on_escape();
                }
                wants
            });
            match taken {
                Some(true) => return,
                Some(false) => {}
                None => drop(self.layers.remove(i)),
            }
        }
        let stop = Event::VideoCommand { cmd: VideoCmd::Stop };
        self.publish(if video { stop } else { Event::Interrupt });
    }

    // ---- drawing ----
    fn keys(&mut self, ctx: &Context) {
        let pressed = |key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        if pressed(Key::F4) {
            self.toggle_mute();
        }
        if pressed(Key::F11) {
            let full = ctx.input(|i| i.viewport().fullscreen == Some(true));
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!full));
        }
        // An open drop-down closes itself.
        if !egui::Popup::is_any_open(ctx) && pressed(Key::Escape) {
            self.escape();
        }
    }

    fn header(&mut self, ui: &mut Ui, area: Rect) {
        let row = UiBuilder::new().max_rect(area.shrink2(vec2(12.0, 0.0)));
        let ui = &mut ui.new_child(row.layout(Layout::left_to_right(Align::Center)));
        if ui.button("Settings").on_hover_text("Open settings").clicked() {
            self.publish(Event::OpenSettings);
        }
        text(ui, &self.view.name, theme::bold(theme::BODY), theme::TEXT);
        let (word, colour) = self.view.status();
        text(ui, word, theme::font(theme::BODY), colour);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let now = self.core.clock.now();
            text(ui, &now.format("%H:%M").to_string(), theme::font(theme::BODY), theme::TEXT_MED)
                .on_hover_text(now.format("%A, %d %B %Y").to_string());
            let left = 60.0 - f64::from(now.second()) - f64::from(now.nanosecond() % 1_000_000_000) / 1e9;
            ui.ctx().request_repaint_after(Duration::from_secs_f64(left.max(0.0) + 0.05));
            if self.view.retry && ui.button("Retry").clicked() {
                self.publish(Event::RetryRequested);
            }
            text(ui, &self.view.link, theme::font(theme::SMALL), theme::TEXT_MED);
        });
    }

    fn centre(&mut self, ui: &mut Ui, areas: &Areas) {
        let orb = ui.interact(areas.orb, ui.scope_id().with("orb"), Sense::click());
        ui.ctx().accesskit_node_builder(orb.id, |node| {
            node.set_role(egui::accesskit::Role::Button);
            node.set_label("Wake or sleep; stops while speaking or thinking");
        });
        // One click stops him. To wake or sleep, the mouse needs a double click, the keyboard one press.
        let by_key = orb.clicked() && !orb.clicked_by(egui::PointerButton::Primary);
        let now = ui.input(|i| i.time);
        if orb.clicked() && matches!(self.view.state, State::Speaking | State::Thinking) {
            self.orb_stop = now;
            self.publish(Event::Interrupt);
        } else if (orb.double_clicked() || by_key) && now - self.orb_stop > ORB_STOP_S {
            self.publish(Event::ToggleAwake);
        }
        let painter = ui.painter_at(areas.orb);
        self.orb.paint(&painter, areas.orb, self.view.state);
        if orb.has_focus() {
            let r = orb::globe_radius(areas.orb.width(), areas.orb.height()) + 6.0;
            painter.circle_stroke(areas.orb.center(), r, Stroke::new(1.0, theme::BORDER_B));
        }

        let mut job = egui::text::LayoutJob::simple(
            self.view.caption.clone(),
            theme::font(theme::LARGE),
            theme::TEXT,
            areas.caption.width(),
        );
        job.wrap.max_rows = 4;
        job.halign = Align::Center;
        ui.put(areas.caption, Label::new(job));
        let line = |s: &str, size, colour| Label::new(RichText::new(s).size(size).color(colour)).truncate();
        ui.put(areas.you, line(&self.view.you, theme::BODY, theme::TEXT_DIM));
        ui.put(areas.file, line(&self.view.file, theme::SMALL, theme::TEXT_DIM));
        self.input_bar(ui, areas.input);
        self.quick(ui, areas.quick);
    }

    /// Common things, one click away.
    fn quick(&mut self, ui: &mut Ui, area: Rect) {
        let ask = |text: &str| Event::UserText { text: text.into(), source: "ui".into() };
        let page = |page: &str| Event::OpenSettingsPage { page: page.into() };
        let buttons = [
            ("New chat", "Start afresh. What Alfred remembers stays", Event::NewChat),
            ("My day", "Weather, calendar and reminders for today", ask("Give me my daily brief.")),
            ("Reminders", "What is coming up", ask("What reminders do I have?")),
            ("Memory", "What Alfred remembers about you", Event::OpenMemory),
            ("Skills", "Your how-to notes for Alfred", page("Skills")),
            ("What's new", "What changed in Alfred", page("What's new")),
        ];
        let ui = &mut ui.new_child(UiBuilder::new().max_rect(area));
        ui.columns(buttons.len(), |columns| {
            for (ui, (name, help, event)) in columns.iter_mut().zip(buttons) {
                let button = Button::new(RichText::new(name).size(theme::SMALL)).truncate();
                if ui
                    .add_sized(vec2(ui.available_width(), area.height()), button)
                    .on_hover_text(help)
                    .clicked()
                {
                    self.publish(event);
                }
            }
        });
    }

    fn input_bar(&mut self, ui: &mut Ui, area: Rect) {
        let line = Stroke::new(1.0, theme::BORDER_A);
        ui.painter().rect(area, 16, self.frost.fill(frost::INPUT), line, egui::StrokeKind::Inside);
        let row = UiBuilder::new().max_rect(area.shrink2(vec2(6.0, 0.0)));
        let ui = &mut ui.new_child(row.layout(Layout::left_to_right(Align::Center)));
        ui.spacing_mut().item_spacing.x = 4.0;
        let plus = ui.add_enabled(!self.picking, Button::new("+").min_size(vec2(30.0, 30.0)));
        ui.ctx().accesskit_node_builder(plus.id, |node| node.set_label("Attach a file"));
        if plus.on_hover_text("Attach a file").clicked() {
            self.pick_file(ui.ctx());
        }
        let (mic_w, stop_w, send_w) = (72.0, 52.0, 54.0);
        let width = ui.available_width() - mic_w - stop_w - send_w - 3.0 * 4.0;
        let filter = egui::EventFilter {
            horizontal_arrows: true,
            vertical_arrows: true,
            escape: true, // Esc is for the overlays; the field keeps the keyboard
            ..Default::default()
        };
        let field = egui::TextEdit::singleline(&mut self.field)
            .id_salt("field")
            .hint_text(format!("Ask {}", self.view.name))
            .frame(egui::Frame::NONE)
            .event_filter(filter)
            .align(egui::Align2::LEFT_CENTER);
        let field = ui.add_sized(vec2(width, 30.0), field);
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));

        let muted = self.view.is_muted();
        // In push-to-talk mode the mic passes nothing until the key is held: say so.
        let hold = !muted && self.core.config.flag("push_to_talk_enabled");
        let label = if muted {
            "Muted"
        } else if hold {
            "Hold key"
        } else {
            "Mic on"
        };
        let hint = if hold {
            "Push to talk is on: hold Ctrl+Space or the talk key to speak. Turn it off in Settings, Keys."
        } else {
            "Mute or unmute the microphone (F4)"
        };
        let mic = ui.add(Button::new(label).min_size(vec2(mic_w, 30.0))).on_hover_text(hint);
        let level = self.orb.level();
        if self.view.state == State::Listening && level > 0.01 {
            let inset = 2.0 + (1.0 - level) * 1.5;
            let colour = theme::TEXT.gamma_multiply((45.0 + level * 145.0) / 255.0);
            let line = Stroke::new(1.0 + level * 1.5, colour);
            ui.painter().rect_stroke(mic.rect.shrink(inset), 10.0 - inset, line, egui::StrokeKind::Middle);
        }
        if mic.clicked() {
            self.toggle_mute();
        }
        if ui.add(Button::new("Stop").min_size(vec2(stop_w, 30.0))).clicked() {
            self.publish(Event::Interrupt);
        }
        if primary_button(ui, "Send").clicked() || enter {
            self.send();
        }
        if std::mem::take(&mut self.focus_field) {
            field.request_focus();
        }
    }

    fn footer(&self, ui: &mut Ui, area: Rect) {
        let row = UiBuilder::new().max_rect(area.shrink2(vec2(12.0, 0.0)));
        let ui = &mut ui.new_child(row.layout(Layout::left_to_right(Align::Center)));
        let small = || theme::font(theme::SMALL);
        let audio = text(ui, &self.view.audio, small(), theme::TEXT_DIM);
        if !self.view.audio_tip.is_empty() {
            audio.on_hover_text(&self.view.audio_tip);
        }
        if let Some(line) = self.view.setup_line() {
            let line = RichText::new(line).font(small()).color(theme::TEXT_MED);
            if ui.add(Button::new(line).small().frame(false)).on_hover_text("Open the setup").clicked() {
                self.publish(Event::OpenSettingsPage { page: "Setup".into() });
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            text(ui, FOOTER_HINT, small(), theme::TEXT_DIM);
        });
    }

    fn video(&mut self, ui: &Ui, area: Rect) {
        let Some(playing) = self.media.video() else { return };
        // The native picture covers everything egui draws, so it makes way for a question.
        if self.layers.iter_mut().any(|l| l.above_video && guarded(l, |o| o.visible()) == Some(true)) {
            self.media.place(HostRect::default());
            return;
        }
        let (panel, picture) = video::place(area);
        self.transport.show(ui, panel, &self.core.bus, playing);
        self.media.place(video::host(picture));
    }

    fn draw(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.keys(&ctx);
        let dropped = ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_owned()));
        if let Some(path) = dropped {
            self.attach(path);
        }
        let window = ctx.input(|i| {
            let v = i.viewport();
            let normal = v.fullscreen != Some(true) && v.minimized != Some(true);
            v.outer_rect.zip(v.inner_rect).filter(|_| normal)
        });
        if let Some((outer, inner)) = window.filter(|_| !self.hidden) {
            self.place = Some(Place { pos: outer.min, size: inner.size() });
        }

        let whole = ui.max_rect();
        let areas = Areas::new(whole);
        let p = ui.painter();
        // One point wider: egui softens the edges of a shape.
        p.rect_filled(whole.expand(1.0), 0, self.frost.fill(frost::CENTRAL));
        p.rect_filled(areas.header, 0, self.frost.fill(frost::HEADER));
        p.rect_filled(areas.footer, 0, self.frost.fill(frost::FOOTER));
        let line = Stroke::new(1.0, theme::BORDER);
        p.hline(whole.x_range(), areas.header.max.y - 0.5, line);
        p.hline(whole.x_range(), areas.footer.min.y + 0.5, line);
        self.header(ui, areas.header);
        self.centre(ui, &areas);
        self.footer(ui, areas.footer);
        self.video(ui, areas.above_you());
        self.layers.retain_mut(|layer| {
            let child = UiBuilder::new().max_rect(areas.middle).id_salt(("overlay", layer.id));
            let mut child = ui.new_child(child);
            let show = |o: &mut dyn Overlay| {
                if o.visible() {
                    o.show(&mut child, areas.middle);
                }
            };
            guarded(layer, show).is_some()
        });
    }
}

fn text(ui: &mut Ui, s: &str, font: FontId, colour: egui::Color32) -> egui::Response {
    ui.add(Label::new(RichText::new(s).font(font).color(colour)).selectable(false))
}

/// Waits on this thread for one future; the workspace has no executor outside tokio.
fn block_on<T>(future: impl Future<Output = T>) -> T {
    struct Unpark(std::thread::Thread);
    impl std::task::Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Arc::new(Unpark(std::thread::current())).into();
    let mut cx = std::task::Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        match future.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(v) => return v,
            std::task::Poll::Pending => std::thread::park(),
        }
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, _ctx: &Context, raw: &mut egui::RawInput) {
        self.hotkeys.filter(&mut raw.events, raw.focused);
        if !std::mem::replace(&mut self.focused, raw.focused) && raw.focused {
            self.hidden &= !self.wayland; // the user brought it back
            self.hotkeys.retry(&self.core.config);
        }
    }

    /// Every pass, also while the window is hidden.
    fn logic(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        let events: Vec<Event> = self.events.try_iter().collect();
        events.into_iter().for_each(|e| self.on_event(ctx, e));
        let actions: Vec<Action> = self.actions.try_iter().collect();
        actions.into_iter().for_each(|a| self.on_action(ctx, a));
        self.close_button(ctx);

        let (now, state) = (self.core.clock.mono(), self.view.state);
        self.orb.advance(now, state, self.core.meter.mic(), self.core.meter.out());
        let seen = !self.hidden && ctx.input(|i| i.viewport().visible() != Some(false));
        let orb = (seen && orb::animated(state)).then_some(orb::TICK_S);
        let due = [orb, self.hotkeys.tick(now), self.media.tick()];
        if let Some(secs) = due.into_iter().flatten().reduce(f64::min) {
            ctx.request_repaint_after(Duration::try_from_secs_f64(secs).unwrap_or(Duration::ZERO));
        }
        let away = self.away(ctx);
        if let Some(tray) = &mut self.tray {
            tray.retitle(tray::titles(away, self.view.is_muted(), state == State::Sleeping));
        }
        self.layers.retain_mut(|layer| guarded(layer, |o| o.logic(ctx)).is_some());
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let frosted = self.frosted && cfg!(any(target_os = "macos", windows));
        if self.frost.apply(frosted, |on| frost::native(frame, on)) {
            ui.ctx().request_repaint();
        }
        self.draw(ui);
    }

    /// Transparent, so that the blur shows.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.media.shutdown();
        self.hotkeys.release();
        self.save_place();
        // The loop can end without us (logging out); on macOS run() then never returns.
        if !self.ending.swap(true, Ordering::Relaxed) {
            log::info!("quit: the window loop ended");
            self.publish(Event::QuitRequested);
        }
    }
}

#[cfg(test)]
#[path = "app_tests.rs"]
mod tests;
