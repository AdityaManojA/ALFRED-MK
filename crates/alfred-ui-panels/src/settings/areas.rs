//! The four areas of the notes folder, on the Data page.
use alfred_core::guard::Area;

use super::*;
use crate::guide_art::{FOUND, pixels};

impl SettingsSheet {
    /// Looks on the disk, so on a worker.
    pub(super) fn read_areas(&self) {
        let guard = self.core.guard.clone();
        self.work("notes-areas", move || Done::Areas(guard.areas()));
    }

    pub(super) fn notes_areas(&mut self, ui: &mut Ui) {
        Self::section(ui, "Areas in your notes");
        if self.areas.is_empty() {
            return Self::info(ui, "With a notes folder, four folders in it can each have a purpose.");
        }
        for folder in self.areas.clone() {
            let name = folder.area.name();
            ui.horizontal(|ui| {
                ui.label(RichText::new(name).color(theme::TEXT_BRIGHT));
                if folder.found {
                    pixels(ui, &FOUND, theme::WHITE);
                    ui.label(dim("Found"));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let mut button = |text: &str, enabled: bool| {
                        let button = ui.add_enabled(enabled, egui::Button::new(text));
                        let label = format!("{text} {name} folder");
                        ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(label));
                        button.clicked()
                    };
                    if button("Choose", !self.picking) {
                        self.choose_area(folder.area);
                    }
                    if button("Create", !folder.found) {
                        let guard = self.core.guard.clone();
                        self.work("create-area", move || {
                            let made = guard.create_area(folder.area);
                            let made = made.inspect_err(|e| log::warn!("settings.area {e}"));
                            let made = made.map_err(|_| "I could not create that folder in your notes.");
                            Done::Area(folder.area, Some(made))
                        });
                    }
                });
            });
            Self::info(ui, Self::purpose(&folder));
            Self::info(ui, &folder.path.to_string_lossy());
        }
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

    pub(super) fn change_notes(&mut self) {
        self.picking = true;
        let (guard, tx, ctx) = (self.core.guard.clone(), self.done.0.clone(), self.ctx.clone());
        let picked = move |folder: Option<PathBuf>| {
            let answer = folder.map(|f| {
                let folder = guard.notes_folder(&f.to_string_lossy());
                folder.ok_or(
                    "Alfred cannot use that folder for notes. Choose one inside Documents, for example.",
                )
            });
            let _ = tx.send(Done::Notes(answer));
            ctx.request_repaint();
        };
        let start = self.core.paths.user_home().join("Documents");
        (self.pick)(&self.core, "Choose your notes folder", start, Box::new(picked));
    }
    pub(super) fn set_notes(&mut self, folder: String) {
        self.texts.insert("notes_folder", folder.clone());
        self.save("notes_folder", folder.into());
    }
    fn choose_area(&mut self, area: Area) {
        self.picking = true;
        let (guard, tx, ctx) = (self.core.guard.clone(), self.done.0.clone(), self.ctx.clone());
        let picked = move |folder: Option<PathBuf>| {
            let wrong = "Choose a folder inside your notes folder, apart from the other three.";
            let answer = folder.map(|f| guard.check_area(area, &f).map_err(|_| wrong));
            let _ = tx.send(Done::Area(area, answer));
            ctx.request_repaint();
        };
        let start = self.texts.get("notes_folder").cloned().unwrap_or_default();
        let title = format!("Choose the {} folder", area.name());
        (self.pick)(&self.core, &title, start.into(), Box::new(picked));
    }
    pub(super) fn on_area(&mut self, area: Area, answer: Option<Result<PathBuf, &'static str>>) {
        self.picking = false;
        match answer {
            // The new state is read once this is in the file; the change also tells the voice model.
            Some(Ok(folder)) => self.save(area.setting(), folder.to_string_lossy().into()),
            Some(Err(note)) => self.note = note,
            None => {}
        }
    }
}
