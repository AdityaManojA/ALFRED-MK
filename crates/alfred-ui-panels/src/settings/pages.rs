//! The list of pages, and the pages that hold no settings: skills and What's new.
use alfred_core::config::Config;

use super::*;

/// "## <version>, <date>" starts a version, "- " a line. The newest is on top.
const NEWS: &str = include_str!("../../../../spec/whats_new.txt");
/// Seconds in which a page that was turned to appears.
const FADE_S: f64 = 0.12;

/// Of the page on show. `shown` is the page drawn last and since when; the first one is there at once.
fn opacity(shown: &mut Option<(usize, f64)>, page: usize, now: f64, still: bool) -> f32 {
    let since = match *shown {
        Some((last, since)) if last == page => since,
        Some(_) if !still => now,
        _ => f64::NEG_INFINITY,
    };
    *shown = Some((page, since));
    ((now - since) / FADE_S).min(1.0) as f32
}

pub(super) fn key_in_use(config: &Config) -> &'static str {
    match (config.saved_key(), config.api_key().is_empty()) {
        (Some(_), _) => "In use: the Gemini key saved in Alfred. Change it on the page Gemini key.",
        (None, false) => {
            "In use: the key in GEMINI_API_KEY of this computer. One saved on the page Gemini key comes before it."
        }
        (None, true) => "There is no Gemini key yet. Add one on the page Gemini key.",
    }
}

impl SettingsSheet {
    pub(super) fn page_models(&mut self, ui: &mut Ui) {
        let same = |m: &&str| (m.to_string(), m.to_string());
        Self::section(ui, "Models");
        Self::info(ui, self.key_in_use);
        self.toggle(ui, "Lite mode: cheaper and faster, less thorough", "lite_mode");
        if self.flags.get("lite_mode") == Some(&true) {
            Self::info(ui, &format!("On: every job below starts with {LIGHTEST_MODEL}, whatever is picked."));
            Self::info(ui, "The last 30 conversations wait and are learned from once this is off.");
        }
        for (label, key, models) in MODELS {
            let usual = usual_model(key.trim_start_matches("model_")).trim_start_matches("gemini-");
            let usual = (format!("Usual: {usual}"), String::new());
            self.choice(
                ui,
                label,
                key,
                &[usual].into_iter().chain(models.iter().map(same)).collect::<Vec<_>>(),
            );
        }
        Self::section(ui, "When a model does not answer");
        for (key, n) in BACKUP_MODELS.map(|b| b.0).into_iter().zip(1..) {
            let none = ("None".to_owned(), String::new());
            let models = [none].into_iter().chain(ONE_SHOT_MODELS.iter().map(same));
            self.choice(ui, &format!("Backup {n}"), key, &models.collect::<Vec<_>>());
        }
    }

    /// The list of pages on the left.
    pub(super) fn side(&mut self, ui: &mut Ui) {
        ui.vertical(|ui| {
            ui.set_width(SIDE);
            ScrollArea::vertical().id_salt("pages").show(ui, |ui| {
                for (i, (name, _)) in PAGES.iter().enumerate() {
                    if ui.selectable_label(i == self.page, *name).clicked() {
                        self.note = "";
                        self.turn_to(i);
                    }
                }
            });
        });
    }

    /// Before the rows of a page. Nothing is drawn again once the page is all there.
    pub(super) fn fade(&mut self, ui: &mut Ui) {
        let now = ui.input(|i| i.time);
        let seen = opacity(&mut self.shown, self.page, now, self.platform.reduce_motion());
        if seen < 1.0 {
            ui.multiply_opacity(seen);
            ui.ctx().request_repaint();
        }
    }

    pub(super) fn page_skills(&mut self, ui: &mut Ui) {
        Self::section(ui, "Skills");
        Self::info(ui, "How-to notes that Alfred follows when they fit. After a job, say: learn this.");
        Self::info(ui, "Your own go into ~/.alfred/skills/<name>/SKILL.md");
        let all = self.skills.clone();
        let Some(all) = all else { return Self::info(ui, "Reading.") };
        if all.is_empty() {
            ui.label("There are no skills yet.");
        }
        for skill in all {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let view = ui.button("View");
                    let label = format!("View: {}", skill.name);
                    ui.ctx().accesskit_node_builder(view.id, |node| node.set_label(label));
                    if view.clicked() {
                        let (title, text) =
                            (skill.name.clone(), format!("{}\n\n{}", skill.about, skill.steps));
                        self.close(); // the text opens underneath
                        self.core.bus.publish(Event::ShowContent { title, text });
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(Label::new(RichText::new(&skill.name).color(theme::TEXT_BRIGHT)).truncate());
                    });
                });
            });
            ui.add(Label::new(dim(&skill.about)).truncate()).on_hover_text(&skill.about);
        }
    }

    pub(super) fn page_news(&mut self, ui: &mut Ui) {
        Self::section(ui, "What's new");
        Self::info(ui, &format!("This is version {}.", env!("CARGO_PKG_VERSION")));
        for line in NEWS.lines().map(str::trim).filter(|l| !l.is_empty()) {
            match line.strip_prefix("## ") {
                Some(version) => {
                    ui.add_space(6.0);
                    ui.label(RichText::new(version).font(theme::bold(theme::BODY)).color(theme::TEXT_BRIGHT));
                }
                None => {
                    ui.add(Label::new(line.trim_start_matches("- ")).wrap());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::opacity;

    #[test]
    fn a_page_that_was_turned_to_fades_in() {
        for (still, first) in [(false, 0.0), (true, 1.0)] {
            let mut shown = None;
            assert_eq!(opacity(&mut shown, 0, 5.0, still), 1.0, "the sheet just opened");
            assert_eq!(opacity(&mut shown, 3, 9.0, still), first);
            assert_eq!(opacity(&mut shown, 3, 9.06, still) < 0.6, !still);
            assert_eq!(opacity(&mut shown, 3, 9.13, still), 1.0);
        }
    }

    #[test]
    fn the_newest_entry_is_this_version() {
        let first = super::NEWS.lines().next().unwrap();
        assert!(first.starts_with(&format!("## {}, ", env!("CARGO_PKG_VERSION"))), "{first}");
    }
}
