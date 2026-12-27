//! MemoryPanel: what Alfred remembers. List, search, change, delete, forget everything, and the offer
//! of a short first conversation.
use std::sync::{Arc, mpsc};

use alfred_core::bus::{Event, EventKind, State, Subscription};
use alfred_core::services::{Memory, Prompt};
use alfred_core::{Core, Res, Services};
use alfred_ui_kit::{Overlay, primary_button, theme};
use egui::{Align, Align2, Button, Context, Label, Layout, Order, Rect, RichText, ScrollArea, TextEdit, Ui};

use crate::{area, dim, guide, heading, keep_order, layer, panel, question_open};

/// category, key, value
type Fact = (String, String, String);

pub(crate) const OFFER: &str = "Alfred can ask you four short questions to get to know you. Answer aloud or by typing, and \
                     say stop at any time.";
const WARNING: &str = "Forget every fact, promise and past conversation? This also clears the chat and cannot be \
                       undone. The log files stay.";
/// The model asks; the answers are kept by save_memory and the learning pass, like any other talk.
const QUESTIONS: &str = "The user chose a short first conversation so that you get to know them. Ask four \
short questions, one at a time, and wait for each answer: first what to call them and what they do; second \
something about that work or study, following from their answer; third what they would most like taken off \
their hands, following from what you know by then; fourth what they enjoy and how they like to be spoken to. \
Skip what you already know. Save each lasting fact as it comes. When they want to skip a question, go on; when \
they want to stop, stop at once. End by saying in one or two sentences what you learned. Now ask only the first.";

pub struct MemoryPanel {
    core: Arc<Core>,
    services: Arc<Services>,
    rx: mpsc::Receiver<Event>,
    _sub: Subscription,
    /// What is stored now and what to say; open: show the panel if nothing is stored.
    done: (mpsc::Sender<Done>, mpsc::Receiver<Done>),
    layer: egui::LayerId,
    ctx: Context,
    open: bool,
    /// A question lies over it and gets Esc.
    covered: bool,
    /// None until the worker has read them.
    facts: Option<Vec<Fact>>,
    query: String,
    /// The fact being changed, with its new text.
    editing: Option<Fact>,
    /// "Forget everything" was pressed once.
    sure: bool,
    busy: bool,
    note: String,
    frosted: bool,
}
struct Done {
    facts: Vec<Fact>,
    note: String,
    offer: bool,
}

/// Alfred starts to ask. Err: what to say instead.
pub(crate) fn first_conversation(services: &Services) -> Result<(), &'static str> {
    let session = services.session.get().filter(|s| s.state() != State::Offline);
    let session = session.ok_or("Alfred is offline right now. Try again when he is connected.")?;
    session.wake("first conversation");
    session.say(Prompt::tagged("FIRST_CONVERSATION", QUESTIONS).key("first conversation").ttl(3600.0));
    Ok(())
}

impl MemoryPanel {
    pub fn new(core: &Arc<Core>, services: &Arc<Services>) -> Self {
        let (rx, _sub) = core.bus.channel(&[EventKind::OpenMemory, EventKind::ApiKeySaved]);
        Self {
            core: core.clone(),
            services: services.clone(),
            rx,
            _sub,
            done: mpsc::channel(),
            layer: layer(Order::Middle, "memory"),
            ctx: Context::default(),
            open: false,
            covered: false,
            facts: None,
            query: String::new(),
            editing: None,
            sure: false,
            busy: false,
            note: String::new(),
            frosted: true,
        }
    }

    /// Runs `job` on a worker, then reads everything again. `offer`: open the panel when it is empty.
    fn work(&mut self, offer: bool, job: impl FnOnce(&dyn Memory) -> Res<String> + Send + 'static) {
        self.busy = true;
        let (services, tx, ctx) = (self.services.clone(), self.done.0.clone(), self.ctx.clone());
        let run = move || {
            let memory = services.memory.need();
            let note = memory.as_ref().map_err(Clone::clone).and_then(|m| job(&**m));
            let mut facts = memory.map(|m| m.search("", usize::MAX)).unwrap_or_default();
            facts.sort();
            let _ = tx.send(Done { facts, note: note.unwrap_or_else(|e| e.say), offer });
            ctx.request_repaint();
        };
        self.core.workers.spawn("memory", Box::new(run));
    }

    fn show_up(&mut self) {
        (self.open, self.sure, self.editing) = (true, false, None);
        self.query.clear();
        self.note.clear();
        self.frosted = self.core.config.flag("ui_frosted");
    }

    fn first_conversation(&mut self) {
        match first_conversation(&self.services) {
            Ok(()) => self.open = false, // so that the conversation is in view
            Err(note) => self.note = note.into(),
        }
    }

    fn forget_everything(&mut self) {
        self.sure = false;
        let services = self.services.clone();
        self.work(false, move |memory| {
            memory.forget_everything()?;
            if let Some(session) = services.session.get() {
                session.clear_chat(); // the open conversation still knows it all
            }
            Ok("Everything is forgotten.".into())
        });
    }

    fn row(&mut self, ui: &mut Ui, fact: &Fact) {
        let (category, key, value) = fact;
        let name = key.replace('_', " ");
        ui.horizontal(|ui| {
            ui.label(RichText::new(&name).color(theme::TEXT_BRIGHT));
            ui.label(dim(category.replace('_', " ")));
        });
        // The name of the fact too: a screen reader hears more than "Delete" ten times.
        let button = |ui: &mut Ui, text: &str, enabled| {
            let button = ui.add_enabled(enabled, Button::new(text));
            let label = format!("{text}: {name}");
            ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(label));
            button.clicked()
        };
        let mine = |e: &Fact| (&e.0, &e.1) == (category, key);
        if let Some(mut edit) = self.editing.take_if(|e| mine(e)) {
            let field = TextEdit::multiline(&mut edit.2).desired_rows(2).desired_width(f32::INFINITY);
            let field = ui.add(field.id_salt("edit"));
            ui.ctx().accesskit_node_builder(field.id, |node| node.set_label(format!("New text: {name}")));
            let (save, cancel) = ui
                .horizontal(|ui| {
                    let save = button(ui, "Save", !self.busy && !edit.2.trim().is_empty());
                    (save, button(ui, "Cancel", true))
                })
                .inner;
            if save {
                let (category, key, text) = edit;
                self.work(false, move |m| m.save(&category, &key, &text).map(|_| "Saved.".into()));
            } else if !cancel {
                self.editing = Some(edit);
            }
        } else {
            ui.add(Label::new(RichText::new(value).color(theme::TEXT)).wrap());
            ui.horizontal(|ui| {
                if button(ui, "Edit", !self.busy) {
                    self.editing = Some(fact.clone());
                }
                if button(ui, "Delete", !self.busy) {
                    let (category, key) = (category.clone(), key.clone());
                    let said = format!("Forgotten: {name}. Say undo to bring it back.");
                    self.work(false, move |m| m.forget(&category, &key).map(|_| said));
                }
            });
        }
        ui.add_space(8.0);
    }

    fn body(&mut self, ui: &mut Ui) {
        ui.add(Label::new(dim(OFFER)).wrap());
        ui.horizontal(|ui| {
            if primary_button(ui, "Get to know me").clicked() {
                self.first_conversation();
            }
            if ui.button("Forget everything").clicked() {
                self.sure = true;
            }
        });
        if self.sure {
            ui.add(Label::new(WARNING).wrap());
            ui.horizontal(|ui| {
                if ui.button("Keep everything").clicked() {
                    self.sure = false;
                }
                if ui.add_enabled(!self.busy, Button::new("Yes, forget everything")).clicked() {
                    self.forget_everything();
                }
            });
        }
        ui.add_space(8.0);
        let facts = self.facts.clone().unwrap_or_default();
        if !facts.is_empty() {
            let search =
                TextEdit::singleline(&mut self.query).hint_text("Search").desired_width(f32::INFINITY);
            ui.add(search.align(Align2::LEFT_CENTER));
            ui.add_space(8.0);
        }
        let query = self.query.to_lowercase();
        let hit = |f: &&Fact| {
            let all = format!("{} {} {}", f.0, f.1, f.2).replace('_', " ").to_lowercase();
            query.split_whitespace().all(|w| all.contains(w))
        };
        let found: Vec<&Fact> = facts.iter().filter(hit).collect();
        if found.is_empty() {
            ui.label(match &self.facts {
                None => "Reading.",
                Some(all) if all.is_empty() => "Nothing is remembered yet.",
                _ => "Nothing matches.",
            });
        }
        for fact in found {
            self.row(ui, fact);
        }
    }
}

impl Overlay for MemoryPanel {
    fn logic(&mut self, ctx: &Context) {
        self.ctx = ctx.clone();
        for event in self.rx.try_iter().collect::<Vec<_>>() {
            let asked = event == Event::OpenMemory;
            if !asked && guide::step(&self.core).is_some() {
                continue; // the guide ends with the same offer
            }
            if asked {
                self.show_up();
            }
            self.work(!asked, |_| Ok(String::new()));
        }
        while let Ok(done) = self.done.1.try_recv() {
            if done.offer && done.facts.is_empty() && done.note.is_empty() {
                self.show_up(); // a new user: the first conversation is offered once
            }
            (self.facts, self.note, self.busy) = (Some(done.facts), done.note, false);
        }
        keep_order(ctx, self.layer, self.open);
        self.covered = question_open(ctx);
    }
    fn visible(&self) -> bool {
        self.open
    }
    fn show(&mut self, ui: &mut Ui, within: Rect) {
        let width = (within.width() - 40.0).min(560.0);
        let height = (within.height() - 40.0).min(680.0);
        area(self.layer, "Memory", within)
            .role(egui::Role::Dialog)
            .pivot(Align2::CENTER_CENTER)
            .fixed_pos(within.center())
            .show(ui.ctx(), |ui| {
                panel(ui, self.frosted, width, |ui| {
                    ui.set_height((height - 30.0).max(1.0));
                    ui.horizontal(|ui| {
                        ui.label(heading("Memory"));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("Close").clicked() {
                                self.open = false;
                            }
                        });
                    });
                    // Always there, so that the rows do not jump when it changes.
                    ui.add(Label::new(RichText::new(&self.note).color(theme::TEXT)).truncate());
                    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        self.body(ui);
                    });
                });
            });
    }
    fn wants_escape(&self) -> bool {
        self.open && !self.covered
    }
    fn on_escape(&mut self) {
        if self.sure || self.editing.is_some() {
            (self.sure, self.editing) = (false, None);
        } else {
            self.open = false;
        }
    }
}

#[cfg(test)]
#[path = "memory_tests.rs"]
mod tests;
