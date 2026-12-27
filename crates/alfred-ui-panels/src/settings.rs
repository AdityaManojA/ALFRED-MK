//! SettingsSheet: the one settings surface. Read from Config when it opens; every control writes
//! at once, on a worker. Nothing here calls the backend.
mod pages;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};

use alfred_core::audio::DeviceKind;
use alfred_core::bus::{Event, EventKind, Level, Subscription, WakeState};
use alfred_core::config::VOICES;
use alfred_core::skills::{self, Skill};
use alfred_core::text::elide;
use alfred_core::{Core, Services};
use alfred_ui_kit::{Overlay, theme};
use egui::{
    Align, Align2, ColorImage, ComboBox, Context, Label, Layout, Order, Popup, Rect, RichText, ScrollArea,
    TextEdit, TextureHandle, TextureOptions, Ui, vec2,
};
use parking_lot::Mutex;
use serde_json::{Map, Value};

use crate::setup::KeyField;
use crate::{area, dim, heading, image_view, keep_order, layer, panel, question_open};

const TOGGLES: [&str; 12] = [
    "thinking_enabled",
    "proactive_audio",
    "wake_word_enabled",
    "push_to_talk_enabled",
    "morning_brief_enabled",
    "proactive_checkins",
    "system_alerts",
    "wellbeing_remarks",
    "ui_frosted",
    "screen_marks",
    "start_at_login",
    "sound_effects",
];
const TEXTS: [&str; 3] = ["assistant_name", "user_name", "global_hotkey"];

/// Shown while the mouse rests on the control of a setting.
const HELP: [(&str, &str); 18] = [
    ("assistant_name", "What he calls himself. The wake word stays Alfred."),
    ("user_name", "What Alfred calls you."),
    ("voice_name", "How Alfred sounds. A new voice starts a fresh conversation."),
    ("thinking_enabled", "Better with hard questions, but each answer takes longer."),
    ("proactive_audio", "Alfred stays silent when you talk to somebody else."),
    ("input_device", "What Alfred hears you with."),
    ("output_device", "Where Alfred's voice comes from."),
    ("sound_effects", "A short soft note when he wakes, asks for a Yes, is done or has failed."),
    (
        "wake_word_enabled",
        "Alfred sleeps when it is quiet and wakes when you say his name. Off: he stays awake.",
    ),
    ("push_to_talk_enabled", "Alfred hears you only while you hold the hotkey, or Ctrl+Space in his window."),
    (
        "global_hotkey",
        "Works in every app: wakes Alfred or sends him to sleep. With push to talk, hold it to speak.",
    ),
    ("morning_brief_enabled", "The first time he wakes each day, Alfred sums up your day."),
    ("proactive_checkins", "After a long silence Alfred may start to talk by himself, while he is awake."),
    ("system_alerts", "Alfred tells you when the processor or the memory is nearly full."),
    ("wellbeing_remarks", "Alfred may suggest a break, or sleep when it is late."),
    ("ui_frosted", "What is behind the window shows through, blurred."),
    ("screen_marks", "Rings and labels on the screen where Alfred points, clicks or types."),
    ("start_at_login", "Alfred starts by himself when you log in to this Mac."),
];
fn help(key: &str) -> &'static str {
    HELP.iter().find(|h| h.0 == key).map_or("", |h| h.1)
}

/// Name and rows of each page, in the order of the list on the left. New pages go at the end.
const PAGES: [(&str, fn(&mut SettingsSheet, &mut Ui)); 10] = [
    ("You", SettingsSheet::page_you),
    ("Voice and sound", SettingsSheet::page_voice),
    ("Keys", SettingsSheet::page_keys),
    ("Proactive", SettingsSheet::page_proactive),
    ("Window", SettingsSheet::page_window),
    ("Data", SettingsSheet::page_data),
    ("Phone", SettingsSheet::page_phone),
    ("Gemini key", SettingsSheet::page_key),
    ("Skills", SettingsSheet::page_skills),
    ("What's new", SettingsSheet::page_news),
];
/// Width of the list of pages.
const SIDE: f32 = 132.0;

type Picked = Box<dyn FnOnce(Option<PathBuf>) + Send>;
/// Shows a folder dialog with a title, starting at a path, and hands over the answer later, on any thread.
pub(crate) type PickFolder = Box<dyn Fn(&Core, &str, PathBuf, Picked)>;

/// The system dialog. It must start on the main thread; only the waiting happens on a worker.
pub(crate) fn pick_folder(core: &Core, title: &str, start: PathBuf, done: Picked) {
    let dialog = rfd::AsyncFileDialog::new().set_title(title).set_directory(start).pick_folder();
    let wait = move || done(block_on(dialog).map(|f| f.path().to_owned()));
    core.workers.spawn("pick-folder", Box::new(wait));
}

fn block_on<T>(future: impl Future<Output = T>) -> T {
    struct Unpark(std::thread::Thread);
    impl std::task::Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let mut future = std::pin::pin!(future);
    let waker = Arc::new(Unpark(std::thread::current())).into();
    loop {
        if let std::task::Poll::Ready(v) = future.as_mut().poll(&mut std::task::Context::from_waker(&waker)) {
            return v;
        }
        std::thread::park();
    }
}

/// What the workers send back.
enum Done {
    Saved(bool),
    Devices([Vec<String>; 2]),
    Qr(Option<ColorImage>),
    /// What to say about the chosen folder; None when the dialog was cancelled.
    /// None: cancelled. Err: what to say.
    Folder(Option<Result<PathBuf, &'static str>>),
    /// The same for the notes folder.
    Notes(Option<Result<PathBuf, &'static str>>),
    Skills(Vec<Skill>),
}

/// Changes waiting to be written, and whether a worker is writing. One writer at a time, so two
/// quick clicks reach the file in the order they were made.
type Queue = Arc<Mutex<(bool, Map<String, Value>)>>;

pub struct SettingsSheet {
    core: Arc<Core>,
    services: Arc<Services>,
    pick: PickFolder,
    rx: mpsc::Receiver<Event>,
    _sub: Subscription,
    done: (mpsc::Sender<Done>, mpsc::Receiver<Done>),
    queue: Queue,
    layer: egui::LayerId,
    ctx: Context,
    open: bool,
    /// A question lies over it and gets Esc.
    covered: bool,
    popup_open: bool,
    flags: HashMap<&'static str, bool>,
    /// Text fields and choices as shown, and as last loaded or sent to the file.
    texts: HashMap<&'static str, String>,
    saved: HashMap<&'static str, String>,
    /// Inputs and outputs; None until the worker has asked.
    devices: Option<[Vec<String>; 2]>,
    key: KeyField,
    note: &'static str,
    data_root: String,
    picking: bool,
    wake: &'static str,
    enrol: String,
    enrolling: bool,
    linked: bool,
    pairing: Option<(String, String)>,
    qr: Option<TextureHandle>,
    /// The number of the page on show.
    page: usize,
    /// None until the worker has read them.
    skills: Option<Vec<Skill>>,
}

impl SettingsSheet {
    pub fn new(core: &Arc<Core>, services: &Arc<Services>, pick: PickFolder) -> Self {
        let (rx, _sub) = core.bus.channel(&[
            EventKind::OpenSettings,
            EventKind::OpenSettingsPage,
            EventKind::WakeStatus,
            EventKind::EnrolVoiceProgress,
            EventKind::PhonePairing,
            EventKind::PhoneLinked,
        ]);
        Self {
            core: core.clone(),
            services: services.clone(),
            pick,
            rx,
            _sub,
            done: mpsc::channel(),
            queue: Queue::default(),
            layer: layer(Order::Middle, "settings"),
            ctx: Context::default(),
            open: false,
            covered: false,
            popup_open: false,
            flags: HashMap::new(),
            texts: HashMap::new(),
            saved: HashMap::new(),
            devices: None,
            key: KeyField::new(core, "settings key"),
            note: "",
            data_root: String::new(),
            picking: false,
            wake: "",
            enrol: String::new(),
            enrolling: false,
            linked: false,
            pairing: None,
            qr: None,
            page: 0,
            skills: None,
        }
    }

    fn load(&mut self) {
        let config = &self.core.config;
        self.flags = TOGGLES.map(|k| (k, config.flag(k))).into();
        self.texts = TEXTS.map(|k| (k, config.str(k))).into();
        self.texts.insert("voice_name", config.voice_name());
        self.texts.insert("notes_folder", config.str("notes_folder"));
        for key in ["input_device", "output_device"] {
            self.texts.insert(key, config.str(key));
        }
        self.saved = self.texts.clone();
        self.data_root = self.core.paths.data_root().to_string_lossy().into_owned();
        self.note = "";
        self.enrolling = false; // a run still going disables it again on its next step
        self.devices = None;
        self.open = true;

        let services = self.services.clone();
        self.work("list-devices", move || {
            Done::Devices([DeviceKind::Input, DeviceKind::Output].map(|kind| {
                // A broken audio stack leaves "System default" usable.
                let names = services.devices.need().and_then(|d| d.list(kind));
                names.inspect_err(|e| log::warn!("settings.devices kind={kind:?} {e}")).unwrap_or_default()
            }))
        });
        let paths = self.core.paths.clone();
        self.work("list-skills", move || Done::Skills(skills::list(&paths)));
    }

    /// Runs `job` on a worker; its result comes back in logic().
    fn work(&self, name: &str, job: impl FnOnce() -> Done + Send + 'static) {
        let (tx, ctx) = (self.done.0.clone(), self.ctx.clone());
        let run = move || {
            let _ = tx.send(job());
            ctx.request_repaint();
        };
        self.core.workers.spawn(name, Box::new(run));
    }

    fn save(&mut self, key: &str, value: Value) {
        self.note = ""; // now, not when the file is written: by then it may say something newer
        {
            let mut queue = self.queue.lock();
            queue.1.insert(key.into(), value);
            if std::mem::replace(&mut queue.0, true) {
                return; // the running worker takes it
            }
        }
        let (queue, config) = (self.queue.clone(), self.core.config.clone());
        self.work("save-settings", move || {
            let mut ok = true;
            loop {
                let batch = {
                    let mut queue = queue.lock();
                    if queue.1.is_empty() {
                        queue.0 = false;
                        return Done::Saved(ok);
                    }
                    std::mem::take(&mut queue.1)
                };
                let saved = config.update(batch).inspect_err(|e| log::warn!("settings.not_saved {e}"));
                ok &= saved.is_ok();
            }
        });
    }

    /// A text field was left, or the sheet closes over it.
    fn commit(&mut self, key: &'static str) {
        let Some(text) = self.texts.get_mut(key) else { return };
        *text = text.trim().to_owned();
        if key == "assistant_name" && text.is_empty() {
            *text = self.core.config.assistant_name();
        } else if self.saved.get(key) != Some(text) {
            let text = text.clone();
            self.saved.insert(key, text.clone());
            self.save(key, text.into());
        }
    }

    /// What was typed on the page that goes away is kept; a key is not.
    fn turn_to(&mut self, page: usize) {
        for key in TEXTS {
            self.commit(key);
        }
        self.key.wipe();
        self.page = page;
    }
    fn close(&mut self) {
        self.turn_to(0);
        self.open = false;
    }

    fn on_event(&mut self, event: Event) {
        match event {
            Event::OpenSettings if !self.open => self.load(),
            Event::OpenSettingsPage { page } => {
                if !self.open {
                    self.load();
                }
                self.turn_to(PAGES.iter().position(|p| p.0 == page).unwrap_or(0));
            }
            Event::WakeStatus { status } => {
                self.wake = match status {
                    WakeState::Ready => "Listening for the wake word.",
                    WakeState::Loading => "Loading the wake word model.",
                    WakeState::Off => "Off.",
                    WakeState::Unavailable => "Not available on this computer.",
                }
            }
            Event::EnrolVoiceProgress { step, total, message, done, ok } => {
                let message = elide(&message, 120);
                self.enrolling = !done;
                self.enrol = match (done, message.is_empty()) {
                    (false, _) => format!("Sample {step} of {total}. {message}").trim_end().into(),
                    (true, false) => message,
                    (true, true) if ok => "Voice enrolled.".into(),
                    (true, true) => "Enrolment failed.".into(),
                };
            }
            Event::PhonePairing { url, code, qr_png } => {
                self.pairing = Some((elide(&url, 80), elide(&code, 40)));
                self.work("pairing-code", move || {
                    let qr = image_view::decode(&qr_png);
                    Done::Qr(qr.inspect_err(|e| log::warn!("settings.qr {e}")).ok())
                });
            }
            Event::PhoneLinked { linked } => self.linked = linked,
            _ => {}
        }
    }

    fn on_done(&mut self, done: Done) {
        match done {
            Done::Saved(true) => {}
            Done::Saved(false) => {
                self.saved.clear(); // so that leaving the field again tries again
                self.note = "I could not save that setting.";
                if !self.open {
                    self.core.bus.toast(self.note, Level::Error); // the last edit, saved by closing
                }
            }
            Done::Devices(names) => self.devices = Some(names),
            Done::Skills(all) => self.skills = Some(all),
            Done::Qr(picture) => {
                let look = TextureOptions::NEAREST;
                self.qr = picture.map(|p| self.ctx.load_texture("pairing", p, look));
            }
            Done::Notes(answer) => {
                self.picking = false;
                match answer {
                    Some(Ok(folder)) => self.set_notes(folder.to_string_lossy().into_owned()),
                    Some(Err(note)) => self.note = note,
                    None => {}
                }
            }
            Done::Folder(answer) => {
                self.picking = false;
                match answer {
                    Some(Ok(folder)) => {
                        self.data_root = folder.to_string_lossy().into_owned();
                        self.note = "Restart to use the new data folder.";
                    }
                    Some(Err(note)) => self.note = note,
                    None => {}
                }
            }
        }
    }

    // ---- rows ----
    /// The label on the left half, the control on the right half.
    fn row(ui: &mut Ui, label: &str, control: impl FnOnce(&mut Ui, f32) -> egui::Response) {
        ui.horizontal(|ui| {
            let half = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0;
            let size = vec2(half, ui.spacing().interact_size.y);
            let left = Layout::left_to_right(Align::Center);
            let id = ui.allocate_ui_with_layout(size, left, |ui| {
                ui.set_min_width(half);
                ui.add(Label::new(label).truncate()).id
            });
            control(ui, half).labelled_by(id.inner);
        });
    }
    fn button(ui: &mut Ui, label: &str, text: &str, enabled: bool) -> bool {
        ui.horizontal(|ui| {
            ui.label(label);
            let right = Layout::right_to_left(Align::Center);
            ui.with_layout(right, |ui| ui.add_enabled(enabled, egui::Button::new(text)).clicked()).inner
        })
        .inner
    }
    fn info(ui: &mut Ui, text: &str) {
        if !text.is_empty() {
            ui.add(Label::new(dim(text)).wrap());
        }
    }
    fn section(ui: &mut Ui, title: &str) {
        ui.add_space(10.0);
        ui.label(dim(title.to_uppercase()).font(theme::bold(theme::SMALL)));
    }
    fn text(&mut self, ui: &mut Ui, label: &str, key: &'static str, hint: &'static str) {
        let mut left = false;
        Self::row(ui, label, |ui, width| {
            let text = self.texts.entry(key).or_default();
            let field = TextEdit::singleline(text)
                .id_salt(key)
                .hint_text(hint)
                .desired_width(width)
                .align(egui::Align2::LEFT_CENTER);
            let response = ui.add(field).on_hover_text(help(key));
            left = response.lost_focus();
            response
        });
        if left {
            self.commit(key);
        }
    }
    fn toggle(&mut self, ui: &mut Ui, label: &str, key: &'static str) {
        let on = self.flags.entry(key).or_default();
        if ui.checkbox(on, label).on_hover_text(help(key)).changed() {
            let on = *on;
            self.save(key, on.into());
        }
    }
    /// options: (shown, stored).
    fn choice(&mut self, ui: &mut Ui, label: &str, key: &'static str, options: &[(String, String)]) {
        let now = self.texts.get(key).cloned().unwrap_or_default();
        let shown = options.iter().find(|o| o.1 == now).map_or(now.as_str(), |o| &o.0);
        let mut picked = None;
        Self::row(ui, label, |ui, width| {
            let combo = ComboBox::from_id_salt(key).width(width).truncate().selected_text(shown);
            combo
                .show_ui(ui, |ui| {
                    for (text, value) in options {
                        if ui.selectable_label(*value == now, text).clicked() {
                            picked = Some(value.clone());
                        }
                    }
                })
                .response
                .on_hover_text(help(key))
        });
        if let Some(value) = picked.filter(|v| *v != now) {
            self.texts.insert(key, value.clone());
            self.save(key, value.into());
        }
    }
    fn device(&mut self, ui: &mut Ui, label: &str, key: &'static str, kind: usize) {
        let saved = self.texts.get(key).cloned().unwrap_or_default();
        let mut options = vec![("System default".to_owned(), String::new())];
        let names = self.devices.as_ref().map(|d| &d[kind]);
        options.extend(names.into_iter().flatten().map(|n| (n.clone(), n.clone())));
        if !options.iter().any(|o| o.1 == saved) {
            // Before the list is there nobody knows whether it is connected.
            let shown = if names.is_some() { format!("{saved} (not connected)") } else { saved.clone() };
            options.push((shown, saved));
        }
        self.choice(ui, label, key, &options);
    }

    /// Publishes a request, or says why not.
    fn ask(&mut self, request: Event, waiting: &'static str, missing: &'static str) -> bool {
        let ready = self.core.bus.has_subscribers(request.kind());
        self.note = if ready { waiting } else { missing };
        if ready {
            self.core.bus.publish(request);
        }
        ready
    }

    fn change_folder(&mut self) {
        self.picking = true;
        let (paths, tx, ctx) = (self.core.paths.clone(), self.done.0.clone(), self.ctx.clone());
        let picked = move |folder: Option<PathBuf>| {
            let answer = folder.map(|folder| {
                if !folder.is_dir() {
                    return Err("That folder does not exist.");
                }
                let saved = paths.remember_data_root(&folder);
                saved.map(|()| folder).map_err(|_| "I could not remember that folder.")
            });
            let _ = tx.send(Done::Folder(answer));
            ctx.request_repaint();
        };
        (self.pick)(&self.core, "Choose the data folder", self.core.paths.data_root(), Box::new(picked));
    }
    fn change_notes(&mut self) {
        self.picking = true;
        let (guard, tx, ctx) = (self.core.guard.clone(), self.done.0.clone(), self.ctx.clone());
        let picked = move |folder: Option<PathBuf>| {
            let answer = folder.map(|f| {
                guard.notes_folder(&f.to_string_lossy()).ok_or("Alfred cannot use that folder for notes.")
            });
            let _ = tx.send(Done::Notes(answer));
            ctx.request_repaint();
        };
        let start = self.core.paths.user_home().join("Documents");
        (self.pick)(&self.core, "Choose your notes folder", start, Box::new(picked));
    }
    fn set_notes(&mut self, folder: String) {
        self.texts.insert("notes_folder", folder.clone());
        self.save("notes_folder", folder.into());
    }

    // ---- the sheet ----
    fn body(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 8.0;
        PAGES[self.page].1(self, ui);
    }
    fn page_you(&mut self, ui: &mut Ui) {
        Self::section(ui, "Identity");
        self.text(ui, "Assistant name", "assistant_name", "");
        self.text(ui, "Your name", "user_name", "How to address you");
        if Self::button(ui, "The guide from the first start", "Open guide", true) {
            self.close();
            self.core.bus.publish(Event::OpenGuide);
        }
    }
    fn page_voice(&mut self, ui: &mut Ui) {
        Self::section(ui, "Voice");
        self.choice(ui, "Voice", "voice_name", &VOICES.map(|v| (v.to_owned(), v.to_owned())));
        self.toggle(ui, "Think before answering", "thinking_enabled");
        self.toggle(ui, "Ignore talk not meant for the assistant", "proactive_audio");
        Self::section(ui, "Audio");
        self.device(ui, "Microphone", "input_device", 0);
        self.device(ui, "Speaker", "output_device", 1);
        self.toggle(ui, "Quiet sound effects", "sound_effects");
        Self::section(ui, "Wake word");
        self.toggle(ui, "Wake word", "wake_word_enabled");
        Self::info(ui, self.wake);
        if Self::button(ui, "Voice profile", "Enrol voice", !self.enrolling)
            && self.ask(Event::EnrolVoiceRequested, "", "Voice enrolment is not available right now.")
        {
            self.enrolling = true;
            if self.enrol.is_empty() {
                self.enrol = "Starting.".into();
            }
        }
        Self::info(ui, &self.enrol);
    }
    fn page_keys(&mut self, ui: &mut Ui) {
        Self::section(ui, "Keys");
        self.toggle(ui, "Push to talk", "push_to_talk_enabled");
        self.text(ui, "Global hotkey", "global_hotkey", "for example ctrl+shift+space");
    }
    fn page_proactive(&mut self, ui: &mut Ui) {
        Self::section(ui, "Proactive");
        self.toggle(ui, "Morning brief", "morning_brief_enabled");
        self.toggle(ui, "Check-ins", "proactive_checkins");
        self.toggle(ui, "System alerts", "system_alerts");
        self.toggle(ui, "Wellbeing remarks", "wellbeing_remarks");
    }
    fn page_window(&mut self, ui: &mut Ui) {
        Self::section(ui, "Window");
        self.toggle(ui, "Frosted background", "ui_frosted");
        self.toggle(ui, "Show what Alfred is doing on screen", "screen_marks");
        self.toggle(ui, "Start at login", "start_at_login");
        if Self::button(ui, "What macOS lets Alfred do", "Permissions", true) {
            self.core.bus.publish(Event::OpenPermissions { row: None });
        }
    }
    fn page_data(&mut self, ui: &mut Ui) {
        Self::section(ui, "Data");
        Self::info(ui, &self.data_root);
        if Self::button(ui, "Data folder", "Change folder", !self.picking) {
            self.change_folder();
        }
        let notes = self.texts.get("notes_folder").cloned().unwrap_or_default();
        Self::info(
            ui,
            if notes.is_empty() { "No notes folder. Alfred only reads what is in it." } else { &notes },
        );
        if Self::button(ui, "Your own notes", "Choose notes folder", !self.picking) {
            self.change_notes();
        }
        if !notes.is_empty() && Self::button(ui, "Stop using that folder", "Clear notes folder", true) {
            self.set_notes(String::new());
        }
        if Self::button(ui, "What Alfred remembers", "Memory", true) {
            self.core.bus.publish(Event::OpenMemory);
        }
    }
    fn page_phone(&mut self, ui: &mut Ui) {
        Self::section(ui, "Phone");
        if Self::button(ui, "Phone remote", "Pair phone", true) {
            let missing = "The phone remote is not available right now.";
            self.ask(Event::PairPhoneRequested, "Preparing a pairing code.", missing);
        }
        if self.linked {
            Self::info(ui, "Phone linked.");
        }
        if let Some((url, code)) = &self.pairing {
            Self::info(ui, url);
            Self::info(ui, &format!("Code: {code}"));
            if let Some(qr) = &self.qr {
                let picture = egui::Image::new((qr.id(), vec2(180.0, 180.0)));
                ui.vertical_centered(|ui| ui.add(picture.alt_text("Pairing code to scan with the phone")));
            }
        }
    }
    fn page_key(&mut self, ui: &mut Ui) {
        Self::section(ui, "API key");
        let entered = self.key.show(ui);
        if Self::button(ui, "Replace the Gemini key", "Save key", true) || entered {
            self.note = self.key.save(ui.ctx());
        }
    }
}

impl Overlay for SettingsSheet {
    fn logic(&mut self, ctx: &Context) {
        self.ctx = ctx.clone();
        if let Some((_, note)) = self.key.logic(ctx) {
            self.note = note;
        }
        while let Ok(event) = self.rx.try_recv() {
            self.on_event(event);
        }
        while let Ok(done) = self.done.1.try_recv() {
            self.on_done(done);
        }
        keep_order(ctx, self.layer, self.open);
        self.covered = question_open(ctx);
    }
    fn visible(&self) -> bool {
        self.open
    }
    fn show(&mut self, ui: &mut Ui, within: Rect) {
        self.popup_open = Popup::is_any_open(ui.ctx());
        let width = (within.width() - 40.0).min(680.0);
        let height = (within.height() - 40.0).min(680.0);
        let frosted = self.flags.get("ui_frosted").copied().unwrap_or(true);
        area(self.layer, "Settings", within)
            .role(egui::Role::Dialog)
            .pivot(Align2::CENTER_CENTER)
            .fixed_pos(within.center())
            .show(ui.ctx(), |ui| {
                panel(ui, frosted, width, |ui| {
                    ui.set_height((height - 30.0).max(1.0));
                    ui.horizontal(|ui| {
                        ui.label(heading("Settings"));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("Close").clicked() {
                                self.close();
                            }
                        });
                    });
                    // Always there, so that the rows do not jump when it changes.
                    ui.add(Label::new(RichText::new(self.note).color(theme::TEXT)).truncate());
                    ui.horizontal_top(|ui| {
                        self.side(ui);
                        ui.vertical(|ui| {
                            let page = ScrollArea::vertical().id_salt(self.page).auto_shrink(false);
                            page.show(ui, |ui| self.body(ui));
                        });
                    });
                });
            });
    }
    fn wants_escape(&self) -> bool {
        self.open && !self.covered
    }
    fn on_escape(&mut self) {
        if self.popup_open {
            Popup::close_all(&self.ctx); // Esc closes an open list first
        } else {
            self.close();
        }
    }
}

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;
