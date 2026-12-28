//! Guide: the steps of a first start. The step is saved, so it goes on after the restart macOS asks for.
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, mpsc};

use alfred_core::bus::{Event, EventKind, Level, Role, Subscription};
use alfred_core::keys::{Shortcut, shown};
use alfred_core::platform::{Grant, Platform};
use alfred_core::setup::{self, Step};
use alfred_core::{Core, Services};
use alfred_ui_kit::{Overlay, primary_button, theme};
use egui::{Align, Align2, Context, Label, Layout, Order, Rect, RichText, ScrollArea, TextEdit, Ui, vec2};
use parking_lot::Mutex;

use crate::folders::{Folders, PickFolder};
use crate::guide_art::{show_lesson, show_tick};
use crate::permissions::{IMPORTANT, PermissionRows};
use crate::setup::KeyField;
use crate::{area, dim, heading, is_open, keep_order, layer, memory, panel, question_open};

/// Config: the number of the step, OVER at the end. Missing: this Alfred never needed the guide.
const STEP: &str = "guide_step";
const OVER: i64 = -1;
const TITLES: [&str; 6] =
    ["Good day", "Your folders", "Your key", "What Alfred may do", "Try it", "Getting to know you"];
const FOLDERS: usize = 1;
const KEY: usize = 2;
const ALLOW: usize = 3;
const TRY_IT: usize = 4;
const NOTES: &str = "Alfred looks things up in your notes. Use a folder you have, such as an Obsidian vault, or let \
                     him make one. Desktop, Documents and Downloads themselves are too wide: choose a folder in them.";
const WHY_KEY: &str = "Alfred thinks and talks with Google Gemini. Paste your own key here.";
const WELCOME: &str = if cfg!(target_os = "macos") {
    "I am Alfred. I listen, talk, point at things on your screen and do jobs on this computer. Anything that sends or \
     deletes waits for your Yes. What should I call you?"
} else {
    "I am Alfred. I listen, talk and do jobs on this computer. Anything that sends or deletes waits for your Yes. What \
     should I call you?"
};
const RESTART: &str =
    "macOS may want to quit and reopen Alfred for Screen Recording. Let it: this guide goes on here.";
const TRY: &str = "Say \"Alfred\" and then your question, or press one of these. The answer appears below.";
/// On macOS the second one shows a ring on the screen.
const SAMPLES: [&str; 3] = [
    "What time is it in Tokyo?",
    if cfg!(target_os = "macos") { "Where is the Apple menu?" } else { "Open the calculator" },
    "What can you do for me?",
];

/// What a step with a list needs around it.
const LIST_ROOM: f32 = 310.0;
/// A step that waits for something offers a way past it after this.
const PATIENCE_S: f64 = 8.0;
/// How long a word about a finished step stays.
const CHEER_S: f64 = 3.0;
const ALLOWED: &str = "Thank you. That is all I need.";
const HEARD: &str = "Splendid. We understand each other.";
const FAREWELL: &str = "That is everything. I am at your service.";
const BEGIN: &str = "Very good. A few questions, then.";

/// It is under way or about to start by itself, so the key panel need not come up.
pub(crate) fn asks_for_key(core: &Core) -> bool {
    core.config.get(STEP).is_null() || step(core).is_some()
}
/// The step a guide that is under way has reached.
pub(crate) fn step(core: &Core) -> Option<usize> {
    let step = core.config.num(STEP)?;
    (step >= 0.0).then_some((step as usize).min(TITLES.len() - 1))
}

pub struct Guide {
    core: Arc<Core>,
    services: Arc<Services>,
    platform: Arc<dyn Platform>,
    rx: mpsc::Receiver<Event>,
    _sub: Subscription,
    layer: egui::LayerId,
    folders: Folders,
    key: KeyField,
    allow: PermissionRows,
    started: bool,
    open: bool,
    /// Another panel is open: the guide waits underneath.
    aside: bool,
    /// A question lies over it and gets Esc.
    covered: bool,
    step: usize,
    /// When this step came up.
    since: f64,
    /// The user has said or asked something in the step for trying.
    heard: bool,
    /// What a linked phone sent last: its line in the transcript is no practice at this Mac.
    from_phone: String,
    /// What he says about a finished step, and since when.
    cheer: Option<(String, f64)>,
    /// The steps that had theirs.
    cheered: [bool; TITLES.len()],
    /// The guide is over; only his last word is still up.
    leaving: bool,
    /// The step to save, and who writes: the newest one wins.
    saved: Arc<(AtomicI64, Mutex<()>)>,
    name: String,
    note: &'static str,
    frosted: bool,
}
impl Guide {
    pub fn new(
        core: &Arc<Core>,
        services: &Arc<Services>,
        platform: &Arc<dyn Platform>,
        pick: PickFolder,
    ) -> Self {
        let (rx, _sub) = core.bus.channel(&[
            EventKind::NeedsSetup,
            EventKind::OpenGuide,
            EventKind::Transcript,
            EventKind::UserText,
        ]);
        Self {
            core: core.clone(),
            services: services.clone(),
            platform: platform.clone(),
            rx,
            _sub,
            layer: layer(Order::Middle, "guide"),
            folders: Folders::new(core, pick),
            key: KeyField::new(core, "guide key"),
            allow: PermissionRows::new(core, platform),
            started: false,
            open: false,
            aside: false,
            covered: false,
            step: 0,
            since: 0.0,
            heard: false,
            from_phone: String::new(),
            cheer: None,
            cheered: Default::default(),
            leaving: false,
            saved: Arc::default(),
            name: String::new(),
            note: "",
            frosted: true,
        }
    }
    fn open_at(&mut self, step: usize) {
        (self.open, self.leaving, self.heard) = (true, false, false);
        (self.cheer, self.cheered) = (None, Default::default());
        self.name = self.core.config.user_name();
        self.frosted = self.core.config.flag("ui_frosted");
        self.go(step);
    }
    fn go(&mut self, step: usize) {
        (self.step, self.note, self.since) = (step, "", self.core.clock.mono());
        self.folders.refresh();
        self.key.wipe();
        self.allow.open(None);
        self.save(step as i64);
    }
    fn save(&self, step: i64) {
        self.saved.0.store(step, Ordering::Relaxed);
        let (saved, config) = (self.saved.clone(), self.core.config.clone());
        let job = move || {
            let _one = saved.1.lock();
            if let Err(e) = config.set(STEP, saved.0.load(Ordering::Relaxed).into()) {
                log::warn!("guide.step_not_saved {e}");
            }
        };
        self.core.workers.spawn("save-settings", Box::new(job));
    }
    fn keep_name(&self) {
        let (name, config) = (self.name.trim().to_owned(), self.core.config.clone());
        if self.step == 0 && name != config.user_name() {
            let job = move || {
                if let Err(e) = config.set("user_name", name.into()) {
                    log::warn!("guide.name_not_saved {e}");
                }
            };
            self.core.workers.spawn("save-settings", Box::new(job));
        }
    }
    /// What this step is for has happened.
    fn met(&self) -> bool {
        match self.step {
            FOLDERS => self.folders.ready(),
            KEY => setup::key_ready(&self.core),
            ALLOW => self.allow.health.rows.as_ref().is_some_and(|rows| {
                !rows.iter().any(|(p, g)| IMPORTANT.contains(p) && (g.is_missing() || *g == Grant::NotAsked))
            }),
            TRY_IT => self.heard,
            _ => true,
        }
    }
    /// The steps of the setup that this step leaves undone.
    fn passed(&self) -> Vec<Step> {
        match self.step {
            FOLDERS if !self.met() => vec![Step::Folders],
            KEY if !self.met() => vec![Step::Key],
            ALLOW => {
                let rows = self.allow.health.rows.iter().flatten();
                let off = rows.filter(|r| !matches!(r.1, Grant::Granted | Grant::Unknown));
                off.map(|r| Step::Allow(r.0)).collect()
            }
            _ => vec![],
        }
    }
    fn remember_passed(&self) {
        let steps = self.passed();
        if steps.is_empty() {
            return;
        }
        let (saved, config) = (self.saved.clone(), self.core.config.clone());
        let job = move || {
            let _one = saved.1.lock();
            if let Err(e) = setup::skip(&config, &steps) {
                log::warn!("guide.skip_not_saved {e}");
            }
        };
        self.core.workers.spawn("save-settings", Box::new(job));
    }
    fn offline(&self) -> bool {
        self.services.session.get().is_none_or(|s| s.is_offline())
    }
    /// What he says when this step is done, once.
    fn praise(&self) -> Option<&'static str> {
        let line = [None, None, None, Some(ALLOWED), Some(HEARD), None][self.step]?;
        (!self.cheered[self.step] && self.met()).then_some(line)
    }
    fn say(&mut self, line: String) {
        self.cheered[self.step] = true;
        self.cheer = Some((line, self.core.clock.mono()));
    }
    /// A word about a step that is finished while the user looks at it; the last word is heard out first.
    fn react(&mut self, ctx: &Context) {
        let now = self.core.clock.mono();
        self.cheer.take_if(|c| now >= c.1 + CHEER_S);
        if self.cheer.is_none() && self.leaving {
            (self.open, self.leaving) = (false, false);
        }
        if self.cheer.is_none()
            && self.visible()
            && let Some(line) = self.praise()
        {
            self.say(line.into());
        }
        if let Some((_, since)) = &self.cheer {
            ctx.request_repaint_after_secs((since + CHEER_S - now) as f32);
        }
    }
    /// The button on the right.
    fn next_step(&mut self, ctx: &Context) {
        if self.step == KEY && self.met() && !self.key.is_empty() && !self.key.is_refused() {
            // Pasted and not saved yet: it is not thrown away. One that Google refused never replaces the old one.
            self.note = self.key.save(ctx);
            return;
        }
        self.remember_passed();
        let name = self.name.trim();
        let (first, comma) = (self.step == 0, if name.is_empty() { "" } else { ", " });
        let hello = format!("Good to meet you{comma}{name}.");
        if self.step + 1 == TITLES.len() {
            return self.leave(FAREWELL);
        }
        self.keep_name();
        if first {
            self.say(hello);
        } else if let Some(line) = self.praise() {
            self.say(line.into()); // the word before it was still up
        }
        self.go(self.step + 1);
    }
    /// Over, with a last word.
    fn leave(&mut self, line: &str) {
        self.finish();
        self.say(line.into());
        (self.open, self.leaving) = (true, true);
    }
    fn finish(&mut self) {
        self.keep_name();
        self.key.wipe();
        self.open = false;
        self.save(OVER);
        self.core.bus.toast("You can open the guide again in Settings.", Level::Info);
    }

    fn permissions(&mut self, ui: &mut Ui, height: f32) {
        let rows = self.allow.health.rows.as_ref();
        let names = |wanted: fn(Grant) -> bool| -> Vec<&str> {
            let rows = rows.into_iter().flatten().filter(|(p, g)| IMPORTANT.contains(p) && wanted(*g));
            rows.map(|(p, _)| p.label()).collect()
        };
        let missing = names(|g| g.is_missing() || g == Grant::NotAsked);
        let unknown = names(|g| g == Grant::Unknown);
        let mut text = match (rows, missing.is_empty(), unknown.is_empty()) {
            (None, ..) => "Checking.".to_owned(),
            (Some(rows), ..) if rows.is_empty() => String::new(), // the list says it
            (_, false, _) => {
                format!("Not allowed yet: {}. Each one is explained in the list.", missing.join(", "))
            }
            (_, true, true) => "All that Alfred needs is allowed.".to_owned(),
            (_, true, false) => String::new(),
        };
        if !unknown.is_empty() {
            text += &format!(" Cannot be checked while that app is closed: {}.", unknown.join(", "));
        }
        let text = text.trim_start();
        if !text.is_empty() {
            ui.add(Label::new(text).wrap());
        }
        if cfg!(target_os = "macos") {
            ui.add(Label::new(dim(RESTART)).wrap());
        }
        self.allow.list(ui, height);
    }
    fn samples(&mut self, ui: &mut Ui) {
        ui.add(Label::new(TRY).wrap());
        if self.offline() {
            ui.add(Label::new("Alfred is offline right now. He needs the internet and a Gemini key.").wrap());
            if ui.button("Enter a key").clicked() {
                self.go(KEY);
            }
        }
        let key = |which: Shortcut| {
            let combo = self.core.config.str(which.setting());
            (which.available() && !combo.is_empty()).then(|| shown(&combo))
        };
        let (talk, screen) = (key(Shortcut::Talk), key(Shortcut::Screen));
        // Only while somebody looks and still has to try; behind another app it is a picture.
        let moves = !self.heard && ui.input(|i| i.focused) && !self.platform.reduce_motion();
        let age = moves.then(|| self.core.clock.mono() - self.since);
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                for text in SAMPLES {
                    if ui.button(text).clicked() {
                        self.core.bus.publish(Event::UserText { text: text.into(), source: "ui".into() });
                    }
                }
            });
            if let Some(key) = screen {
                ui.vertical(|ui| {
                    let drawing = show_lesson(ui, age);
                    ui.set_max_width(drawing.rect.width());
                    let text = format!("{key}: draw around something on the screen, then ask what it is.");
                    ui.add(Label::new(dim(text)).wrap());
                });
            }
        });
        if let Some(key) = talk {
            ui.add(Label::new(dim(format!("Or hold {key}, say hello, and let go."))).wrap());
        }
    }
    /// The heading, and beside it what he says about the step before.
    fn top(&self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.set_min_height(36.0); // of the tick: nothing below moves when it comes
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(heading(if self.leaving { "Done" } else { TITLES[self.step] }));
                if !self.leaving {
                    ui.label(dim(format!("Step {} of {}", self.step + 1, TITLES.len())));
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some((line, since)) = &self.cheer {
                    show_tick(ui, self.core.clock.mono() - since, self.platform.reduce_motion());
                    ui.add(Label::new(RichText::new(line).color(theme::TEXT_BRIGHT)).truncate());
                }
            });
        });
    }
    /// `height`: what a list may take.
    fn body(&mut self, ui: &mut Ui, height: f32) {
        match self.step {
            0 => {
                ui.add(Label::new(WELCOME).wrap());
                let field = TextEdit::singleline(&mut self.name).hint_text("Your name");
                ui.add(field.desired_width(f32::INFINITY).align(Align2::LEFT_CENTER));
            }
            FOLDERS => {
                ui.add(Label::new(dim(NOTES)).wrap());
                self.folders.choices(ui);
                let list = ScrollArea::vertical().id_salt("folders").auto_shrink([false, true]);
                list.max_height(height).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    self.folders.list(ui);
                });
            }
            KEY => {
                ui.add(Label::new(WHY_KEY).wrap());
                if let Some(note) = self.key.rows(ui, &self.services) {
                    self.note = note;
                }
            }
            ALLOW => self.permissions(ui, height),
            TRY_IT => self.samples(ui),
            _ => {
                ui.add(Label::new(memory::OFFER).wrap());
                if ui.button("Get to know me").clicked() {
                    match memory::first_conversation(&self.services) {
                        Ok(()) => self.leave(BEGIN),
                        Err(note) => self.note = note,
                    }
                }
            }
        }
    }
    fn buttons(&mut self, ui: &mut Ui) {
        let last = self.step + 1 == TITLES.len();
        ui.horizontal(|ui| {
            if self.step > 0 && ui.button("Back").clicked() {
                self.go(self.step - 1);
            }
            if !last && ui.button("Skip the guide").clicked() {
                self.finish();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let word = if last { "Finish" } else { "Continue" };
                let met = self.met();
                let mut on = ui.add_enabled_ui(met, |ui| primary_button(ui, word)).inner.clicked();
                let left = self.since + PATIENCE_S - self.core.clock.mono();
                if !met && matches!(self.step, FOLDERS | KEY) {
                    on |= ui.button(dim("Skip this step")).clicked();
                } else if !met && left <= 0.0 {
                    on |= ui.button(dim("Continue anyway")).clicked();
                } else if !met {
                    ui.ctx().request_repaint_after_secs(left as f32);
                }
                if on {
                    self.next_step(&ui.ctx().clone());
                }
            });
        });
    }
}

impl Overlay for Guide {
    fn logic(&mut self, ctx: &Context) {
        if !std::mem::replace(&mut self.started, true)
            && let Some(step) = step(&self.core)
        {
            self.open_at(step);
        }
        for event in self.rx.try_iter().collect::<Vec<_>>() {
            let first = || self.core.config.get(STEP).is_null();
            match event {
                Event::OpenGuide => self.open_at(0),
                // No key and never a guide: this is the first start. One of its steps asks for the key.
                Event::NeedsSetup { reason } if reason == "missing_key" && !self.open && first() => {
                    self.open_at(0)
                }
                Event::UserText { text, source } if source == "phone" => self.from_phone = text,
                Event::Transcript { text, .. } if text == self.from_phone => self.from_phone.clear(),
                // Whatever it was: the words do not matter here. Offline they are shown, but reach nobody.
                Event::UserText { .. } | Event::Transcript { role: Role::User, is_final: true, .. } => {
                    self.heard |= self.open && self.step == TRY_IT && !self.offline()
                }
                _ => {}
            }
        }
        let others = ["settings", "setup", "permissions", "memory"];
        let aside = others.iter().any(|name| is_open(ctx, Order::Middle, name));
        if std::mem::replace(&mut self.aside, aside) && !aside {
            self.folders.refresh(); // Settings can change them too
        }
        self.covered = question_open(ctx);
        self.allow.logic(ctx, self.visible() && self.step == ALLOW && !self.leaving);
        let said = [self.folders.logic(ctx), self.key.logic(ctx).map(|done| done.1)];
        self.note = said.into_iter().flatten().last().unwrap_or(self.note);
        self.react(ctx);
        keep_order(ctx, self.layer, self.visible());
    }
    fn visible(&self) -> bool {
        self.open && !self.aside
    }
    /// At the top, so that the answers in the middle of the window stay in view.
    fn show(&mut self, ui: &mut Ui, within: Rect) {
        let width = (within.width() - 40.0).min(520.0);
        area(self.layer, "Guide", within)
            .role(egui::Role::Dialog)
            .pivot(Align2::CENTER_TOP)
            .fixed_pos(within.center_top() + vec2(0.0, 12.0))
            .show(ui.ctx(), |ui| {
                panel(ui, self.frosted, width, |ui| {
                    ui.spacing_mut().item_spacing.y = 10.0;
                    self.top(ui);
                    if self.leaving {
                        return;
                    }
                    self.body(ui, (within.height() - LIST_ROOM).max(100.0));
                    if !self.note.is_empty() {
                        ui.add(Label::new(RichText::new(self.note).color(theme::TEXT)).wrap());
                    }
                    ui.add_space(4.0);
                    self.buttons(ui);
                });
            });
    }
    fn wants_escape(&self) -> bool {
        self.visible() && !self.covered
    }
    fn on_escape(&mut self) {
        if self.leaving {
            (self.open, self.leaving) = (false, false);
        } else {
            self.finish();
        }
    }
}

#[cfg(test)]
#[path = "guide_tests.rs"]
mod tests;
