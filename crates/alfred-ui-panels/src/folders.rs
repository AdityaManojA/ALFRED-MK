//! The folders Alfred works with: the notes folder, its four areas and the skills. The same list is a step of
//! the guide and part of the Data page.
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, mpsc};

use alfred_core::guard::{Area, AreaFolder};
use alfred_core::{Core, Map, Res, Value, setup, skills};
use alfred_ui_kit::theme;
use egui::{Align, Button, Context, Label, Layout, RichText, Ui};

use crate::guide_art::{FOUND, pixels};
use crate::{dim, wait_for};

pub(crate) const REPLACED: &str =
    "The folder you chose is gone. Alfred reads this one until you choose again.";

type Picked = Box<dyn FnOnce(Option<PathBuf>) + Send>;
/// Shows a folder dialog with a title, starting at a path, and hands over the answer later, on any thread.
pub(crate) type PickFolder = Rc<dyn Fn(&Core, &str, PathBuf, Picked)>;

/// The system dialog. It must start on the main thread; only the waiting happens on a worker.
pub(crate) fn pick_folder(core: &Core, title: &str, start: PathBuf, done: Picked) {
    let dialog = rfd::AsyncFileDialog::new().set_title(title).set_directory(start).pick_folder();
    let wait = move || done(wait_for(dialog).map(|f| f.path().to_owned()));
    core.workers.spawn("pick-folder", Box::new(wait));
}

/// What is on the disk.
#[derive(Default)]
struct Seen {
    /// The notes folder as saved; empty when none is chosen.
    root: String,
    found: bool,
    ready: bool,
    areas: Vec<AreaFolder>,
    /// The areas whose chosen folder is gone, so that the one with the usual name stands in.
    replaced: Vec<Area>,
    skills: PathBuf,
    skills_found: bool,
}
enum Done {
    Seen(Seen),
    /// A dialog was answered or a button has done its work; what to say, if anything.
    Said(&'static str),
}

pub(crate) struct Folders {
    core: Arc<Core>,
    pick: PickFolder,
    ctx: Context,
    done: (mpsc::Sender<Done>, mpsc::Receiver<Done>),
    seen: Seen,
    /// To be read again.
    stale: bool,
    busy: bool,
}
impl Folders {
    pub fn new(core: &Arc<Core>, pick: PickFolder) -> Self {
        let (core, ctx) = (core.clone(), Context::default());
        Self { core, pick, ctx, done: mpsc::channel(), seen: Seen::default(), stale: false, busy: false }
    }
    pub fn refresh(&mut self) {
        self.stale = true;
    }
    /// This step of the setup is done.
    pub fn ready(&self) -> bool {
        self.seen.ready
    }
    pub fn chosen(&self) -> bool {
        !self.seen.root.is_empty()
    }
    /// What to say, when a button has done its work.
    pub fn logic(&mut self, ctx: &Context) -> Option<&'static str> {
        self.ctx = ctx.clone();
        let mut said = None;
        while let Ok(done) = self.done.1.try_recv() {
            match done {
                Done::Seen(seen) => self.seen = seen,
                Done::Said(note) => (said, self.busy, self.stale) = (Some(note), false, true),
            }
        }
        if std::mem::take(&mut self.stale) {
            let (core, tx, ctx) = (self.core.clone(), self.done.0.clone(), ctx.clone());
            let read = move || {
                let (root, skills) = (core.config.str("notes_folder"), skills::folder(&core.paths));
                let found = core.guard.notes_folder(&root).is_some();
                let (areas, ready) = (core.guard.areas(), setup::folders_ready(&core));
                let lost = areas.iter().filter(|a| a.found && !setup::area_ready(&core, a));
                let replaced = lost.map(|a| a.area).collect();
                let skills_found = skills.is_dir();
                let _ =
                    tx.send(Done::Seen(Seen { root, found, ready, areas, replaced, skills, skills_found }));
                ctx.request_repaint();
            };
            self.core.workers.spawn("notes-areas", Box::new(read));
        }
        said
    }

    /// Runs on a worker: `job` gives the settings to save; an error is `wrong`.
    fn change(
        &self,
        wrong: &'static str,
        job: impl FnOnce(&Core) -> Res<Map<String, Value>> + Send + 'static,
    ) -> impl FnOnce() + Send + 'static {
        let (core, tx, ctx) = (self.core.clone(), self.done.0.clone(), self.ctx.clone());
        move || {
            // The change also tells the voice model.
            let said = match job(&core).map(|changes| core.config.update(changes)) {
                Ok(Ok(())) => "",
                Ok(Err(e)) => {
                    log::warn!("folders.not_saved {e}");
                    "I could not save that setting."
                }
                Err(e) => {
                    log::warn!("folders.refused {e}");
                    wrong
                }
            };
            let _ = tx.send(Done::Said(said));
            ctx.request_repaint();
        }
    }
    fn work(
        &mut self,
        wrong: &'static str,
        job: impl FnOnce(&Core) -> Res<Map<String, Value>> + Send + 'static,
    ) {
        self.busy = true;
        self.core.workers.spawn("folders", Box::new(self.change(wrong, job)));
    }
    /// As work(), with the folder the user picks. Cancelled, nothing changes.
    fn ask(
        &mut self,
        title: &str,
        start: PathBuf,
        wrong: &'static str,
        job: impl FnOnce(&Core, PathBuf) -> Res<Map<String, Value>> + Send + 'static,
    ) {
        self.busy = true;
        let (tx, ctx) = (self.done.0.clone(), self.ctx.clone());
        let (answer, picked) = mpsc::channel::<PathBuf>();
        let change = self.change(wrong, move |core| job(core, picked.recv().unwrap_or_default()));
        let done = move |folder: Option<PathBuf>| match folder {
            Some(folder) => {
                let _ = answer.send(folder);
                change();
            }
            None => {
                let _ = tx.send(Done::Said(""));
                ctx.request_repaint();
            }
        };
        (self.pick)(&self.core, title, start, Box::new(done));
    }
    fn use_existing(&mut self) {
        let start = self.core.paths.user_home().join("Documents");
        let wrong = "Alfred cannot use that folder for notes. Choose one inside Documents, for example.";
        self.ask("Choose your notes folder", start, wrong, |core, picked| core.guard.choose_notes(&picked));
    }
    fn create_new(&mut self) {
        let wrong =
            "I could not make Alfred Notes there. It may exist already: then use it as an existing folder.";
        let start = self.core.paths.user_home().to_owned();
        let title = "Where should the folder Alfred Notes go?";
        self.ask(title, start, wrong, |core, place| core.guard.create_notes(&place));
    }
    pub fn clear(&mut self) {
        self.work("", |_| Ok(one("notes_folder", String::new())));
    }
    fn choose_area(&mut self, area: Area) {
        let wrong = "Choose a folder inside your notes folder, apart from the other three.";
        let title = format!("Choose the {} folder", area.name());
        self.ask(&title, self.seen.root.clone().into(), wrong, move |core, picked| {
            let folder = core.guard.check_area(area, &picked)?;
            Ok(one(area.setting(), folder.to_string_lossy().into_owned()))
        });
    }
    fn create_area(&mut self, area: Area) {
        self.work("I could not create that folder in your notes.", move |core| {
            let folder = core.guard.create_area(area)?;
            Ok(one(area.setting(), folder.to_string_lossy().into_owned()))
        });
    }

    /// The two ways to begin.
    pub fn choices(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if ui.add_enabled(!self.busy, Button::new("Use an existing folder")).clicked() {
                self.use_existing();
            }
            if ui.add_enabled(!self.busy, Button::new("Create a new one")).clicked() {
                self.create_new();
            }
        });
    }
    pub fn list(&mut self, ui: &mut Ui) {
        let line = |ui: &mut Ui, text: &str| ui.add(Label::new(dim(text)).wrap());
        let root = if self.chosen() { self.seen.root.as_str() } else { "Not chosen yet." };
        let gone = self.chosen() && !self.seen.found;
        let [choose, _] = row(ui, "root", self.seen.found, [Some(!self.busy), None]);
        line(ui, if gone { "This folder is gone, or Alfred may not use it." } else { "Your own notes." });
        line(ui, root);
        if choose {
            self.use_existing();
        }
        if self.seen.areas.is_empty() {
            line(ui, "With a notes folder, four folders in it can each have a purpose.");
        }
        for folder in self.seen.areas.clone() {
            let buttons = [Some(!self.busy), Some(!self.busy && !folder.found)];
            let [choose, create] = row(ui, folder.area.name(), folder.found, buttons);
            line(ui, purpose(&folder));
            if self.seen.replaced.contains(&folder.area) {
                line(ui, REPLACED);
            }
            line(ui, &folder.path.to_string_lossy());
            if choose {
                self.choose_area(folder.area);
            }
            if create {
                self.create_area(folder.area);
            }
        }
        let there = self.seen.skills_found;
        let [_, create] = row(ui, "skills", there, [None, Some(!self.busy && !there)]);
        line(ui, "How-to notes that Alfred follows. This folder has a fixed place.");
        line(ui, &self.seen.skills.to_string_lossy());
        if create {
            self.work("I could not create the skills folder.", |core| {
                std::fs::create_dir_all(skills::folder(&core.paths))?;
                Ok(Map::new())
            });
        }
    }
}

fn one(key: &str, value: String) -> Map<String, Value> {
    [(key.to_owned(), value.into())].into_iter().collect()
}

/// The name, whether it is there, and Choose and Create: None is no such button, else whether it is on.
fn row(ui: &mut Ui, name: &str, found: bool, buttons: [Option<bool>; 2]) -> [bool; 2] {
    let mut pressed = [false; 2];
    ui.horizontal(|ui| {
        ui.label(RichText::new(name).color(theme::TEXT_BRIGHT));
        if found {
            pixels(ui, &FOUND, theme::WHITE);
            ui.label(dim("Found"));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            for ((text, on), pressed) in ["Choose", "Create"].into_iter().zip(buttons).zip(&mut pressed) {
                let Some(on) = on else { continue };
                let button = ui.add_enabled(on, Button::new(text));
                let label = format!("{text} {name} folder");
                ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(label));
                *pressed = button.clicked();
            }
        });
    });
    pressed
}

fn purpose(folder: &AreaFolder) -> &'static str {
    match folder.area {
        Area::Raw => "Things you drop in. Alfred only reads them.",
        Area::Context => "Facts about your work. Alfred only reads them.",
        Area::Research if folder.found && !folder.writable => {
            "Alfred only reads this one. Choose it, and he saves his research here."
        }
        Area::Research => "Alfred saves his research here. The only one he writes in.",
        Area::Projects => "One folder for each project. Alfred only reads them.",
    }
}
