//! SetupPanel, and the Gemini key field it shares with the settings sheet.
use std::sync::{Arc, mpsc};

use alfred_core::bus::{Event, EventKind, Subscription};
use alfred_core::services::KeyCheck;
use alfred_core::{Core, Services};
use alfred_ui_kit::{Overlay, primary_button, theme};
use egui::text_edit::TextEditState;
use egui::{Align, Align2, Button, Context, Id, Key, Label, Layout, Order, Rect, RichText, TextEdit, Ui};

use crate::guide;
use crate::guide_art::{FOUND, pixels};
use crate::{area, dim, heading, keep_order, layer, panel, question_open};

const BAD_KEY: &str = "That does not look like an API key.";
const FREE_KEY: &str = "https://aistudio.google.com/apikey";
const PRIVACY: &str = "The key stays in a file on this computer. While Alfred is awake, what you say and type goes to Google \
                       Gemini, and so do pictures of your screen or camera when a request needs them. The wake word is \
                       heard on this computer only.";
const ASKING: &str = "Asking Google.";
const NOT_SAVED: &str = "I could not save the key. Check that the config folder can be written.";

/// A password field that always starts empty: a stored key is never put on screen or logged.
pub(crate) struct KeyField {
    core: Arc<Core>,
    id: Id,
    text: String,
    saving: bool,
    checking: bool,
    /// Google does not accept what is in the field.
    refused: bool,
    /// The widget's undo history still holds the key.
    wiped: bool,
    done: (mpsc::Sender<KeyDone>, mpsc::Receiver<KeyDone>),
}
struct KeyDone {
    saved: bool,
    refused: bool,
    note: &'static str,
}
impl KeyField {
    pub fn new(core: &Arc<Core>, id: &str) -> Self {
        let (core, id) = (core.clone(), Id::unique(id));
        Self {
            core,
            id,
            text: String::new(),
            saving: false,
            checking: false,
            refused: false,
            wiped: false,
            done: mpsc::channel(),
        }
    }
    /// Some((saved, what to say)) once, when a save or a check has finished.
    pub fn logic(&mut self, ctx: &Context) -> Option<(bool, &'static str)> {
        let done = self.done.1.try_iter().last();
        if let Some(done) = &done {
            (self.saving, self.checking, self.refused) = (false, false, done.refused);
            if done.saved {
                self.wipe();
            }
        }
        if std::mem::take(&mut self.wiped) {
            TextEditState::default().store(ctx, self.id);
        }
        done.map(|d| (d.saved, d.note))
    }
    pub fn wipe(&mut self) {
        self.text.clear();
        (self.wiped, self.refused) = (true, false);
    }
    pub fn focus(&self, ctx: &Context) {
        ctx.memory_mut(|m| m.request_focus(self.id));
    }
    /// True when Return was pressed in it.
    pub fn show(&mut self, ui: &mut Ui) -> bool {
        let field = TextEdit::singleline(&mut self.text)
            .id(self.id)
            .password(true)
            .hint_text("Gemini API key")
            .desired_width(f32::INFINITY)
            .align(egui::Align2::LEFT_CENTER);
        let response = ui.add_enabled(!self.saving && !self.checking, field);
        self.refused &= !response.changed();
        response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
    }
    /// Saves on a worker and tells the backend. Returns what to say now.
    pub fn save(&mut self, ctx: &Context) -> &'static str {
        if self.checking {
            return ASKING; // a key that is right is saved after it
        }
        let Some(key) = self.typed() else {
            self.focus(ctx);
            return BAD_KEY;
        };
        if !self.saving {
            self.saving = true;
            let (core, tx, ctx) = (self.core.clone(), self.done.0.clone(), ctx.clone());
            let job = move || {
                let saved = store(&core, key);
                let note = if saved { "Key saved." } else { NOT_SAVED };
                let _ = tx.send(KeyDone { saved, refused: false, note });
                ctx.request_repaint();
            };
            self.core.workers.spawn("save-key", Box::new(job));
        }
        "Saving the key."
    }
    /// What is in the field, when it can be a key.
    fn typed(&self) -> Option<String> {
        let key = self.text.trim();
        (key.chars().count() >= 10 && !key.chars().any(char::is_whitespace)).then(|| key.to_owned())
    }
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
    }
    pub fn is_refused(&self) -> bool {
        self.refused
    }
    /// Asks Google once about the key in the field, else about the saved one. One in the field that is
    /// right is saved. Returns what to say now.
    fn check(&mut self, ctx: &Context, services: &Arc<Services>) -> &'static str {
        let typed = self.typed();
        if typed.is_none() && !self.is_empty() {
            self.focus(ctx);
            return BAD_KEY;
        }
        let key = typed.clone().unwrap_or_else(|| self.core.config.api_key());
        if key.is_empty() {
            self.focus(ctx);
            return "Paste a key first.";
        }
        self.checking = true;
        let (core, services) = (self.core.clone(), services.clone());
        let (tx, ctx) = (self.done.0.clone(), ctx.clone());
        let job = move || {
            let found = services.llm.get().map_or(KeyCheck::NoAnswer, |llm| llm.check_key(&key));
            let right = matches!(found, KeyCheck::Works | KeyCheck::QuotaUsedUp);
            let saved = typed.filter(|_| right).map(|key| store(&core, key));
            let note = match (found, saved) {
                (_, Some(false)) => NOT_SAVED,
                (KeyCheck::Works, Some(true)) => "This key works. It is saved.",
                (KeyCheck::Works, None) => "This key works.",
                (KeyCheck::Wrong, _) => "Google does not accept this key. Copy it again, or make a new one.",
                (KeyCheck::QuotaUsedUp, Some(true)) => {
                    "This key is right and saved, but its quota is used up for now. Try again later."
                }
                (KeyCheck::QuotaUsedUp, None) => {
                    "This key is right, but its quota is used up for now. Try again later."
                }
                (KeyCheck::NoAnswer, _) => "Google gave no answer about this key. Try again in a minute.",
            };
            let _ = tx.send(KeyDone { saved: saved == Some(true), refused: found == KeyCheck::Wrong, note });
            ctx.request_repaint();
        };
        self.core.workers.spawn("check-key", Box::new(job));
        ASKING
    }
    /// The field with all that belongs to it: a step of the guide and the page Gemini key. Returns what to
    /// say now.
    pub fn rows(&mut self, ui: &mut Ui, services: &Arc<Services>) -> Option<&'static str> {
        ui.horizontal(|ui| {
            if !alfred_core::setup::key_ready(&self.core) {
                ui.label("There is no key yet.");
            } else {
                pixels(ui, &FOUND, theme::WHITE);
                ui.label("Set");
                ui.label(dim("A new one replaces it."));
            }
        });
        ui.hyperlink_to(RichText::new("Get a free key from Google").underline(), FREE_KEY);
        let entered = self.show(ui);
        let free = !self.saving && !self.checking;
        let mut note = None;
        ui.horizontal(|ui| {
            if ui.add_enabled(free, Button::new("Check")).clicked() {
                note = Some(self.check(ui.ctx(), services));
            }
            if ui.add_enabled(free, Button::new("Save key")).clicked() || (entered && free) {
                note = Some(self.save(ui.ctx()));
            }
        });
        ui.add(Label::new(dim("Check asks Google once and saves a key that is right.")).wrap());
        ui.add(Label::new(dim(PRIVACY)).wrap());
        note
    }
}
/// On a worker. Tells the backend, which then connects.
fn store(core: &Core, key: String) -> bool {
    match core.config.set("gemini_api_key", key.into()) {
        Ok(()) => core.bus.publish(Event::ApiKeySaved),
        Err(e) => {
            log::warn!("settings.key_not_saved {e}");
            return false;
        }
    }
    true
}

pub struct SetupPanel {
    core: Arc<Core>,
    rx: mpsc::Receiver<Event>,
    _sub: Subscription,
    layer: egui::LayerId,
    key: KeyField,
    open: bool,
    /// A question lies over it and gets Esc.
    covered: bool,
    /// Until the field has the keyboard.
    fresh: bool,
    reason: &'static str,
    note: &'static str,
    frosted: bool,
}
impl SetupPanel {
    pub fn new(core: &Arc<Core>) -> Self {
        let (rx, _sub) = core.bus.channel(&[EventKind::NeedsSetup]);
        Self {
            core: core.clone(),
            rx,
            _sub,
            layer: layer(Order::Middle, "setup"),
            key: KeyField::new(core, "setup key"),
            open: false,
            covered: false,
            fresh: false,
            reason: "",
            note: "",
            frosted: true,
        }
    }
}
impl Overlay for SetupPanel {
    fn logic(&mut self, ctx: &Context) {
        if let Some((saved, note)) = self.key.logic(ctx) {
            self.note = note;
            self.open &= !saved;
        }
        for event in self.rx.try_iter() {
            if let Event::NeedsSetup { reason } = event {
                if reason == "missing_key" && guide::asks_for_key(&self.core) {
                    continue;
                }
                self.reason = match reason.as_str() {
                    "invalid_key" => "Gemini did not accept the saved key. Paste a new one.",
                    _ => "Paste your Gemini API key to get started.",
                };
                self.key.wipe();
                (self.note, self.open, self.fresh) = ("", true, true);
                self.frosted = self.core.config.flag("ui_frosted");
            }
        }
        keep_order(ctx, self.layer, self.open);
        self.covered = question_open(ctx);
    }
    fn visible(&self) -> bool {
        self.open
    }
    fn show(&mut self, ui: &mut Ui, within: Rect) {
        let width = (within.width() - 40.0).min(460.0);
        area(self.layer, "Setup", within)
            .role(egui::Role::Dialog)
            .pivot(Align2::CENTER_CENTER)
            .fixed_pos(within.center())
            .show(ui.ctx(), |ui| {
                panel(ui, self.frosted, width, |ui| {
                    ui.spacing_mut().item_spacing.y = 10.0;
                    ui.label(heading("Connect to Gemini"));
                    ui.add(Label::new(self.reason).wrap());
                    ui.hyperlink_to(RichText::new("Get a free key from Google").underline(), FREE_KEY);
                    let mut save = self.key.show(ui);
                    if self.fresh && !ui.is_sizing_pass() {
                        self.key.focus(ui.ctx());
                        self.fresh = false;
                    }
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            save |= primary_button(ui, "Save").clicked();
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.add(Label::new(dim(self.note)).wrap());
                            });
                        });
                    });
                    ui.add(Label::new(dim(PRIVACY)).wrap());
                    if save {
                        self.note = self.key.save(ui.ctx());
                    }
                });
            });
    }
    fn wants_escape(&self) -> bool {
        self.open && !self.covered
    }
    fn on_escape(&mut self) {
        self.key.wipe();
        self.open = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::{NEW_KEY, OLD_KEY, Stage};
    use egui::Event as Input;

    /// The guide is over: before that it asks for the key itself.
    fn needed(s: &mut Stage, reason: &str) {
        s.bed.core.config.set("guide_step", (-1).into()).unwrap();
        s.bed.core.bus.publish(Event::NeedsSetup { reason: reason.into() });
        s.settle();
    }

    #[test]
    fn saves_the_key_and_never_shows_one() {
        let mut s = Stage::all();
        let config = s.bed.core.config.clone();
        config.set("gemini_api_key", OLD_KEY.into()).unwrap();
        needed(&mut s, "invalid_key");
        assert!(s.overlays[7].visible() && s.overlays[7].wants_escape());
        assert!(s.sees("Gemini did not accept the saved key. Paste a new one."));

        // The field has the keyboard already.
        for bad in ["short", " AIza with a space inside "] {
            s.frame(vec![Input::Text(bad.into())]);
            s.press("Save");
            assert!(s.sees(BAD_KEY) && s.overlays[7].visible());
            s.erase();
        }
        assert_eq!(config.str("gemini_api_key"), OLD_KEY);
        assert!(s.bed.seen(EventKind::ApiKeySaved).is_empty());

        s.frame(vec![Input::Paste(format!("  {NEW_KEY} "))]);
        s.key(Key::Enter);
        assert_eq!(config.get("gemini_api_key"), NEW_KEY);
        assert_eq!(s.bed.seen(EventKind::ApiKeySaved).len(), 1);
        assert!(!s.overlays[7].visible());

        needed(&mut s, "missing_key");
        assert!(s.sees("Paste your Gemini API key to get started."));
        assert_eq!(s.value("Gemini API key"), "");
        s.undo(); // the wiped key is not in the undo history either
        assert_eq!(s.value("Gemini API key"), "");
        s.frame(vec![Input::Text("half typed".into())]);
        assert_ne!(s.value("Gemini API key"), "");
        s.escape();
        assert!(!s.overlays[7].visible());
        needed(&mut s, "missing_key");
        assert_eq!(s.value("Gemini API key"), "");
        assert!(!s.ever_saw(OLD_KEY) && !s.ever_saw(NEW_KEY));
    }

    #[test]
    fn nothing_is_saved_while_google_is_asked() {
        let bed = alfred_core::testkit::TestBed::new();
        let mut field = KeyField::new(&bed.core, "test key");
        (field.text, field.checking) = (NEW_KEY.into(), true);
        assert_eq!(field.save(&Context::default()), ASKING);
        assert!(bed.core.config.api_key().is_empty() && !field.saving);
    }

    #[test]
    fn a_key_that_cannot_be_saved_stays_in_the_field() {
        let mut s = Stage::all();
        // A directory where the file belongs: nothing can be written there.
        std::fs::create_dir_all(s.bed.core.config.path()).unwrap();
        s.bed.core.bus.publish(Event::NeedsSetup { reason: "invalid_key".into() });
        s.settle();
        s.frame(vec![Input::Paste(NEW_KEY.into())]);
        s.press("Save");
        assert!(s.overlays[7].visible() && s.sees(NOT_SAVED));
        assert_ne!(s.value("Gemini API key"), "");
        assert!(s.bed.seen(EventKind::ApiKeySaved).is_empty() && !s.ever_saw(NEW_KEY));
    }
}
