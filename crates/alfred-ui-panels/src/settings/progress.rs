//! The Setup page: every step of the setup with its state, and the way to it.
use alfred_core::setup::{self, Progress, Step, Steps};

use super::*;
use crate::is_open;
use crate::permissions::Health;

const PAGE: &str = "Setup";

pub(super) struct Setup {
    health: Health,
    /// When the permissions are tested again.
    next: f64,
    /// None until the first test is done.
    steps: Option<Steps>,
}
impl Setup {
    pub(super) fn new(core: &Arc<Core>, platform: &Arc<dyn Platform>) -> Self {
        Self { health: Health::new(core, platform), next: 0.0, steps: None }
    }
    pub(super) fn found(&mut self, steps: Steps) {
        self.steps = Some(steps);
    }
}

impl SettingsSheet {
    pub(super) fn setup_logic(&mut self, ctx: &Context) {
        // The Permissions panel tests by itself while it lies above.
        let on = self.open && PAGES[self.page].0 == PAGE && !is_open(ctx, Order::Middle, "permissions");
        let new = self.setup.health.logic(ctx, on);
        if on {
            self.setup.health.keep_testing(ctx, &mut self.setup.next);
        } else {
            self.setup.next = 0.0;
        }
        if new && let Some(rows) = self.setup.health.rows.clone() {
            let core = self.core.clone();
            self.work("setup-steps", move || Done::Steps(setup::steps(&core, &rows)));
        }
    }

    pub(super) fn page_setup(&mut self, ui: &mut Ui) {
        Self::section(ui, "Setup");
        let Some(steps) = self.setup.steps.clone() else { return Self::info(ui, "Checking.") };
        ui.label(match setup::left(&steps) {
            0 => "Everything is set up.".to_owned(),
            1 => "1 thing is left.".to_owned(),
            n => format!("{n} things are left."),
        });
        for (step, progress) in steps {
            ui.horizontal(|ui| {
                let (sign, colour, state) = match progress {
                    Progress::Done => (&FOUND[..], theme::WHITE, "Done"),
                    Progress::Skipped => (&HOLLOW[..], theme::PRI_DIM, "Skipped, still to do"),
                    Progress::ToDo => (&HOLLOW[..], theme::PRI_DIM, "Still to do"),
                    Progress::Unknown => (&POINT[..], theme::PRI_DIM, "That app is closed"),
                };
                pixels(ui, sign, colour);
                ui.label(RichText::new(step.label()).color(theme::TEXT_BRIGHT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let open = ui.button("Open");
                    let label = format!("Open: {}", step.label());
                    ui.ctx().accesskit_node_builder(open.id, |node| node.set_label(label));
                    if open.clicked() {
                        self.core.bus.publish(match step {
                            Step::Folders => Event::OpenSettingsPage { page: "Data".into() },
                            Step::Key => Event::OpenSettingsPage { page: "Gemini key".into() },
                            Step::Allow(which) => Event::OpenPermissions { row: Some(which) },
                        });
                    }
                    ui.label(dim(state));
                });
            });
        }
        if Self::button(ui, "All steps in a row", "Run the guide again", true) {
            self.close();
            self.core.bus.publish(Event::OpenGuide);
        }
    }
}
