//! Guide: the steps of a first start. The step is saved, so it goes on after the restart macOS asks for.
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, mpsc};

use alfred_core::bus::{Event, EventKind, Level, Subscription};
use alfred_core::keys::{Shortcut, shown};
use alfred_core::platform::{Grant, Platform};
use alfred_core::{Core, Services};
use alfred_ui_kit::{Overlay, primary_button, theme};
use egui::{Align, Align2, Context, Label, Layout, Order, Rect, RichText, TextEdit, Ui, vec2};
use parking_lot::Mutex;

use crate::permissions::{Health, IMPORTANT};
use crate::{area, dim, heading, is_open, keep_order, layer, memory, panel, question_open};

/// Config: the number of the step, OVER at the end. Missing: this Alfred never needed the guide.
const STEP: &str = "guide_step";
const OVER: i64 = -1;
const TITLES: [&str; 4] = ["Good day", "What Alfred may do", "Try it", "Getting to know you"];
const WELCOME: &str = "I am Alfred. I listen, talk, point at things on your screen and do jobs on this Mac. Anything \
                       that sends or deletes waits for your Yes. What should I call you?";
const RESTART: &str =
    "macOS may want to quit and reopen Alfred for Screen Recording. Let it: this guide goes on here.";
const TRY: &str = "Say \"Alfred\" and then your question, or press one of these. The answer appears below.";
/// The second one shows a ring on the screen.
const SAMPLES: [&str; 3] =
    ["What time is it in Tokyo?", "Where is the Apple menu?", "What can you do for me?"];

/// The step a guide that is under way has reached.
pub(crate) fn step(core: &Core) -> Option<usize> {
    let step = core.config.num(STEP)?;
    (step >= 0.0).then_some((step as usize).min(TITLES.len() - 1))
}

pub struct Guide {
    core: Arc<Core>,
    services: Arc<Services>,
    rx: mpsc::Receiver<Event>,
    _sub: Subscription,
    layer: egui::LayerId,
    health: Health,
    /// When the permissions are tested again.
    next: f64,
    started: bool,
    open: bool,
    /// Another panel is open: the guide waits underneath.
    aside: bool,
    /// A question lies over it and gets Esc.
    covered: bool,
    step: usize,
    /// The step to save, and who writes: the newest one wins.
    saved: Arc<(AtomicI64, Mutex<()>)>,
    name: String,
    note: &'static str,
    frosted: bool,
}
impl Guide {
    pub fn new(core: &Arc<Core>, services: &Arc<Services>, platform: &Arc<dyn Platform>) -> Self {
        let (rx, _sub) = core.bus.channel(&[EventKind::NeedsSetup, EventKind::OpenGuide]);
        Self {
            core: core.clone(),
            services: services.clone(),
            rx,
            _sub,
            layer: layer(Order::Middle, "guide"),
            health: Health::new(core, platform),
            next: 0.0,
            started: false,
            open: false,
            aside: false,
            covered: false,
            step: 0,
            saved: Arc::default(),
            name: String::new(),
            note: "",
            frosted: true,
        }
    }
    fn open_at(&mut self, step: usize) {
        self.open = true;
        self.name = self.core.config.user_name();
        self.frosted = self.core.config.flag("ui_frosted");
        self.go(step);
    }
    fn go(&mut self, step: usize) {
        (self.step, self.note, self.next) = (step, "", 0.0);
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
    fn finish(&mut self) {
        self.keep_name();
        self.open = false;
        self.save(OVER);
        self.core.bus.toast("You can open the guide again in Settings.", Level::Info);
    }

    fn permissions(&mut self, ui: &mut Ui) {
        let rows = self.health.rows.as_ref();
        let names = |wanted: fn(Grant) -> bool| -> Vec<&str> {
            let rows = rows.into_iter().flatten().filter(|(p, g)| IMPORTANT.contains(p) && wanted(*g));
            rows.map(|(p, _)| p.label()).collect()
        };
        let missing = names(|g| g.is_missing() || g == Grant::NotAsked);
        let unknown = names(|g| g == Grant::Unknown);
        let mut text = match (rows, missing.is_empty(), unknown.is_empty()) {
            (None, ..) => "Checking.".to_owned(),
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
        ui.add(Label::new(text).wrap());
        if ui.button("Show permissions").clicked() {
            self.core.bus.publish(Event::OpenPermissions { row: None });
        }
        ui.add(Label::new(dim(RESTART)).wrap());
    }
    fn samples(&mut self, ui: &mut Ui) {
        ui.add(Label::new(TRY).wrap());
        if self.services.session.get().is_none_or(|s| s.is_offline()) {
            ui.add(Label::new("Alfred is offline right now. He needs the internet and a Gemini key.").wrap());
            if ui.button("Enter a key").clicked() {
                self.core.bus.publish(Event::NeedsSetup { reason: "missing_key".into() });
            }
        }
        for text in SAMPLES {
            if ui.button(text).clicked() {
                self.core.bus.publish(Event::UserText { text: text.into(), source: "ui".into() });
            }
        }
        let key = |which: Shortcut| {
            let combo = self.core.config.str(which.setting());
            (which.available() && !combo.is_empty()).then(|| shown(&combo))
        };
        if let Some(key) = key(Shortcut::Talk) {
            ui.add(Label::new(dim(format!("Or hold {key}, say hello, and let go."))).wrap());
        }
        if let Some(key) = key(Shortcut::Screen) {
            let text = format!("{key}: draw around something on the screen, then ask what it is.");
            ui.add(Label::new(dim(text)).wrap());
        }
    }
    fn body(&mut self, ui: &mut Ui) {
        match self.step {
            0 => {
                ui.add(Label::new(WELCOME).wrap());
                let field = TextEdit::singleline(&mut self.name).hint_text("Your name");
                ui.add(field.desired_width(f32::INFINITY).align(Align2::LEFT_CENTER));
            }
            1 => self.permissions(ui),
            2 => self.samples(ui),
            _ => {
                ui.add(Label::new(memory::OFFER).wrap());
                if ui.button("Get to know me").clicked() {
                    match memory::first_conversation(&self.services) {
                        Ok(()) => self.finish(),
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
                if primary_button(ui, if last { "Finish" } else { "Next" }).clicked() {
                    if last {
                        self.finish();
                    } else {
                        self.keep_name();
                        self.go(self.step + 1);
                    }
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
                // No key and never a guide: this is the first start. The key panel lies above.
                Event::NeedsSetup { reason } if reason == "missing_key" && !self.open && first() => {
                    self.open_at(0)
                }
                _ => {}
            }
        }
        let others = ["settings", "setup", "permissions", "memory"];
        self.aside = others.iter().any(|name| is_open(ctx, Order::Middle, name));
        self.covered = question_open(ctx);
        let testing = self.visible() && self.step == 1;
        self.health.logic(ctx, testing);
        if testing {
            self.health.keep_testing(ctx, &mut self.next);
        }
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
                    ui.label(heading(TITLES[self.step]));
                    ui.label(dim(format!("Step {} of {}", self.step + 1, TITLES.len())));
                    self.body(ui);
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
        self.finish();
    }
}

#[cfg(test)]
#[path = "guide_tests.rs"]
mod tests;
