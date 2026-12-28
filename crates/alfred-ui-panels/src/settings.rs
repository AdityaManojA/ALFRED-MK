//! SettingsSheet: the one settings surface. Read from Config when it opens; every control writes
//! at once, on a worker. Nothing here calls the backend.
mod connections;
mod pages;
mod progress;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};

use alfred_core::audio::DeviceKind;
use alfred_core::bus::{Event, EventKind, Level, Subscription, WakeState};
use alfred_core::config::{BACKUP_MODELS, LANGUAGES, LIGHTEST_MODEL, VOICES, usual_model};
use alfred_core::keys::Shortcut;
use alfred_core::platform::Platform;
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

use crate::folders::{Folders, PickFolder};
use crate::guide_art::{FOUND, HOLLOW, POINT, pixels};
use crate::setup::KeyField;
use crate::shortcuts::Shortcuts;
use crate::{area, dim, heading, image_view, keep_order, layer, panel, question_open};

const TOGGLES: [&str; 19] = [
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
    "look_only",
    "notch_capsule",
    "text_only",
    "voice_interrupt",
    "duck_while_listening",
    "sound_effects",
    "lite_mode",
    "game_mode",
];
/// The jobs a model can be picked for, and the models offered; empty is the usual one.
const LIVE_MODELS: &[&str] =
    &["gemini-3.1-flash-live-preview", "gemini-2.5-flash-native-audio-latest", "gemini-4-live"];
const ONE_SHOT_MODELS: &[&str] = &[
    "gemini-3.5-flash-lite",
    "gemini-3.1-flash-lite",
    "gemini-3-flash-preview",
    "gemini-3.5-flash",
    "gemini-3.8-flash",
    "gemini-flash-latest",
    "gemini-flash-lite-latest",
];
const MODELS: [(&str, &str, &[&str]); 6] = [
    ("Voice conversation", "model_live", LIVE_MODELS),
    ("Quick answers", "model_fast", ONE_SHOT_MODELS),
    ("Longer texts", "model_smart", ONE_SHOT_MODELS),
    ("Jobs in the browser and apps", "model_steps", ONE_SHOT_MODELS),
    ("Web search", "model_search", ONE_SHOT_MODELS),
    ("Plan of a divided task", "model_plan", ONE_SHOT_MODELS),
];
const TEXTS: [&str; 6] =
    ["assistant_name", "user_name", "distracting_sites", "game_apps", "gmail_user", "spotify_client_id"];

/// It shows only while the marks on the screen are on.
const ORB: [(&str, &str); 4] = [("Off", "off"), ("Small", "small"), ("Medium", "medium"), ("Large", "large")];

/// Shown while the mouse rests on the control of a setting.
const HELP: [(&str, &str); 40] = [
    ("assistant_name", "What he calls himself. The wake word stays Alfred."),
    ("user_name", "What Alfred calls you."),
    ("voice_name", "How Alfred sounds. A new voice starts a fresh conversation."),
    ("thinking_enabled", "Better with hard questions, but each answer takes longer."),
    ("proactive_audio", "Alfred stays silent when you talk to somebody else."),
    (
        "input_device",
        if cfg!(target_os = "linux") {
            "What Alfred hears you with. \
             Choose the device in System Settings, Sound, or for \
             each app in the volume icon of the panel."
        } else {
            "What Alfred hears you with."
        },
    ),
    (
        "output_device",
        if cfg!(target_os = "linux") {
            "Where Alfred's voice comes from. \
             Choose the device in System Settings, Sound, or for \
             each app in the volume icon of the panel."
        } else {
            "Where Alfred's voice comes from."
        },
    ),
    ("sound_effects", "A short soft note when he wakes, asks for a Yes, is done or has failed."),
    (
        "wake_word_enabled",
        "Alfred sleeps when it is quiet and wakes when you say his name. Off: he stays awake.",
    ),
    ("push_to_talk_enabled", "Alfred hears you only while you hold the hotkey, or Ctrl+Space in his window."),
    ("morning_brief_enabled", "The first time he wakes each day, Alfred sums up your day."),
    ("proactive_checkins", "After a long silence Alfred may start to talk by himself, while he is awake."),
    ("system_alerts", "Alfred tells you when the processor or the memory is nearly full."),
    ("wellbeing_remarks", "Alfred may suggest a break, or sleep when it is late."),
    ("ui_frosted", "What is behind the window shows through, blurred."),
    ("screen_marks", "Rings and labels on the screen where Alfred points, clicks or types."),
    ("start_at_login", "Alfred starts by himself when you log in to this computer."),
    ("language", "What Alfred speaks. Automatic follows the language you use."),
    ("text_only", "Alfred writes his answers and says nothing aloud."),
    ("voice_interrupt", "Alfred stops when you start to talk. With loud speakers he may hear himself."),
    ("duck_while_listening", "Music and videos in other apps get quieter while you talk to Alfred."),
    ("pointer_orb", "A small orb near the mouse shows your words and his answer while something goes on."),
    (
        "notch_capsule",
        "The black shape at the notch shows what Alfred is doing, with Stop and the microphone.",
    ),
    ("look_only", "Alfred can read pages and apps, but clicks, typing and keys are refused."),
    ("distracting_sites", "In a focus session Alfred reminds you when one of these is in front."),
    ("model_live", "The model you talk with. A change starts a fresh conversation."),
    ("model_fast", "For short jobs such as a translation."),
    ("model_smart", "For writing and longer summaries."),
    ("model_steps", "Decides each step when Alfred works in a page or an app."),
    ("model_search", "Looks things up on the web."),
    ("model_plan", "Divides a big task into parts for the helpers."),
    ("backup_model_1", "Answers when the model for the job is out of quota, overloaded or too slow."),
    ("backup_model_2", "Asked when the first backup does not answer either."),
    ("backup_model_3", "Asked after the second."),
    ("backup_model_4", "The last one asked before Alfred says that it did not work."),
    (
        "lite_mode",
        "The lightest model for every job, one helper at a time, shorter jobs, and nothing new is learned.",
    ),
    ("game_mode", "While a game fills the screen, the orb and cards stay at the sides and take no clicks."),
    ("game_apps", "Apps that count as a game although your system does not know them as one."),
    ("gmail_user", "The address whose mail Alfred reads and sends when you ask. Empty: no Gmail."),
    (
        "spotify_client_id",
        "From your app at developer.spotify.com. Its redirect address is http://127.0.0.1:8888/callback",
    ),
];
fn help(key: &str) -> &'static str {
    HELP.iter().find(|h| h.0 == key).map_or("", |h| h.1)
}

/// Name and rows of each page, in the order of the list on the left. New pages go at the end.
const PAGES: [(&str, fn(&mut SettingsSheet, &mut Ui)); 14] = [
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
    ("Jobs and focus", SettingsSheet::page_jobs),
    ("Models", SettingsSheet::page_models),
    ("Connections", SettingsSheet::page_connections),
    ("Setup", SettingsSheet::page_setup),
];
/// Width of the list of pages.
const SIDE: f32 = 132.0;

/// What the workers send back.
enum Done {
    Saved(bool),
    Devices([Vec<String>; 2]),
    Qr(Option<ColorImage>),
    /// What to say about the chosen folder; None when the dialog was cancelled.
    /// None: cancelled. Err: what to say.
    Folder(Option<Result<PathBuf, &'static str>>),
    Skills(Vec<Skill>),
    Steps(alfred_core::setup::Steps),
    Links(alfred_core::Res<Vec<alfred_core::claude::Connection>>),
}

/// Changes waiting to be written, and whether a worker is writing. One writer at a time, so two
/// quick clicks reach the file in the order they were made.
type Queue = Arc<Mutex<(bool, Map<String, Value>)>>;

pub struct SettingsSheet {
    core: Arc<Core>,
    services: Arc<Services>,
    platform: Arc<dyn Platform>,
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
    shortcuts: Shortcuts,
    note: &'static str,
    /// Which Gemini key is in use, never the key.
    key_in_use: &'static str,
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
    /// The page drawn last, and since when; None while the sheet is closed.
    shown: Option<(usize, f64)>,
    folders: Folders,
    setup: progress::Setup,
    links: connections::Links,
    /// The Gmail app password while it is typed; a stored one is never shown.
    mail_password: String,
    /// None until the worker has read them.
    skills: Option<Vec<Skill>>,
}

impl SettingsSheet {
    pub fn new(
        core: &Arc<Core>,
        services: &Arc<Services>,
        platform: &Arc<dyn Platform>,
        pick: PickFolder,
    ) -> Self {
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
            platform: platform.clone(),
            folders: Folders::new(core, pick.clone()),
            setup: progress::Setup::new(core, platform),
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
            shortcuts: Shortcuts::new(core, platform),
            note: "",
            key_in_use: "",
            data_root: String::new(),
            picking: false,
            wake: "",
            enrol: String::new(),
            enrolling: false,
            linked: false,
            pairing: None,
            qr: None,
            page: 0,
            shown: None,
            links: Default::default(),
            mail_password: String::new(),
            skills: None,
        }
    }

    fn load(&mut self) {
        let config = &self.core.config;
        self.flags = TOGGLES.map(|k| (k, config.flag(k))).into();
        self.texts = TEXTS.map(|k| (k, config.str(k))).into();
        self.texts.insert("voice_name", config.voice_name());
        let models = MODELS.iter().map(|m| m.1);
        let picked = ["input_device", "output_device", "language", "pointer_orb"];
        for key in picked.into_iter().chain(models).chain(BACKUP_MODELS.map(|b| b.0)) {
            self.texts.insert(key, config.str(key));
        }
        self.saved = self.texts.clone();
        self.data_root = self.core.paths.data_root().to_string_lossy().into_owned();
        self.note = "";
        self.enrolling = false; // a run still going disables it again on its next step
        self.devices = None;
        self.links.found = None;
        self.folders.refresh();
        self.shortcuts.load();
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
        self.wipe_mail_password();
        self.shortcuts.stop();
        self.key_in_use = pages::key_in_use(&self.core.config);
        self.page = page;
    }
    fn close(&mut self) {
        self.turn_to(0);
        self.shown = None;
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
            Done::Steps(steps) => self.setup.found(steps),
            Done::Links(found) => self.on_links(found),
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

    // ---- the sheet ----
    fn body(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 8.0;
        self.fade(ui);
        PAGES[self.page].1(self, ui);
    }
    fn page_you(&mut self, ui: &mut Ui) {
        Self::section(ui, "Identity");
        self.text(ui, "Assistant name", "assistant_name", "");
        self.text(ui, "Your name", "user_name", "How to address you");
    }
    fn page_voice(&mut self, ui: &mut Ui) {
        Self::section(ui, "Voice");
        self.choice(ui, "Voice", "voice_name", &VOICES.map(|(v, how)| (format!("{v}, {how}"), v.to_owned())));
        if Self::button(ui, "Hear this voice", "Play sample", true) {
            let voice = self.texts.get("voice_name").cloned().unwrap_or_default();
            let missing = "Voice samples are not available right now.";
            self.ask(Event::VoiceSampleRequested { voice }, "Getting the sample.", missing);
        }
        let languages = [("Automatic", "")].into_iter().chain(LANGUAGES);
        let languages: Vec<_> = languages.map(|(l, _)| (l.to_owned(), l.to_owned())).collect();
        self.choice(ui, "Language", "language", &languages);
        self.toggle(ui, "Answer in text only, without sound", "text_only");
        self.toggle(ui, "Let me talk over Alfred (best with headphones)", "voice_interrupt");
        self.toggle(ui, "Think before answering", "thinking_enabled");
        self.toggle(ui, "Ignore talk not meant for the assistant", "proactive_audio");
        Self::section(ui, "Audio");
        self.device(ui, "Microphone", "input_device", 0);
        self.device(ui, "Speaker", "output_device", 1);
        self.toggle(ui, "Lower other sound while I talk", "duck_while_listening");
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
        for which in Shortcut::ALL.into_iter().filter(|s| s.available()) {
            Self::row(ui, which.label(), |ui, width| self.shortcuts.show(ui, which, width));
        }
        Self::info(ui, &self.shortcuts.note());
        if cfg!(target_os = "linux") && std::env::var_os("WAYLAND_DISPLAY").is_some() {
            let alfred = std::env::current_exe().unwrap_or_else(|_| "alfred".into());
            Self::info(
                ui,
                &format!(
                    "If one does nothing in other apps, open System Settings, Legacy X11 App Support, and allow \
                     keys pressed with Ctrl, Alt or Meta. Or add a shortcut there for the command {}: it shows \
                     this window.",
                    alfred.display()
                ),
            );
        }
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
        if cfg!(any(target_os = "macos", windows)) {
            self.toggle(ui, "Frosted background", "ui_frosted"); // Linux has no blur for this window
        }
        // The marks, the orb and the capsule are drawn on macOS only, and only it asks for permissions.
        let mac = cfg!(target_os = "macos");
        if mac {
            self.toggle(ui, "Show what Alfred is doing on screen", "screen_marks");
            self.choice(ui, "Orb beside the pointer", "pointer_orb", &ORB.map(|(t, v)| (t.into(), v.into())));
            self.toggle(ui, "Capsule at the notch", "notch_capsule");
        }
        self.toggle(ui, "Start at login", "start_at_login");
        if mac {
            self.toggle(ui, "Keep clear of full screen games", "game_mode");
            self.text(ui, "Also games", "game_apps", "for example Minecraft, Roblox");
            if Self::button(ui, "What macOS lets Alfred do", "Permissions", true) {
                self.core.bus.publish(Event::OpenPermissions { row: None });
            }
        }
    }
    fn page_data(&mut self, ui: &mut Ui) {
        Self::section(ui, "Data");
        Self::info(ui, &self.data_root);
        if Self::button(ui, "Data folder", "Change folder", !self.picking) {
            self.change_folder();
        }
        Self::section(ui, "Notes and skills");
        self.folders.choices(ui);
        self.folders.list(ui);
        if self.folders.chosen()
            && Self::button(ui, "Stop using that notes folder", "Clear notes folder", true)
        {
            self.folders.clear();
        }
        Self::section(ui, "Memory");
        if Self::button(ui, "What Alfred remembers", "Memory", true) {
            self.core.bus.publish(Event::OpenMemory);
        }
    }
    fn page_jobs(&mut self, ui: &mut Ui) {
        Self::section(ui, "Jobs and focus");
        self.toggle(ui, "Look only: never click or type", "look_only");
        self.text(ui, "Distracting sites", "distracting_sites", "for example youtube, reddit");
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
        if let Some(note) = self.key.rows(ui, &self.services) {
            self.note = note;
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
        if let Some((which, combo)) = self.shortcuts.logic(ctx, self.open) {
            self.save(which.setting(), combo.into());
        }
        if let Some(note) = self.folders.logic(ctx) {
            self.note = note;
        }
        self.setup_logic(ctx);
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
