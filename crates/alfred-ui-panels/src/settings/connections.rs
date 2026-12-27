//! The apps connected to Claude, which ask_claude reaches. Only names and states come here.
use alfred_core::Res;
use alfred_core::claude::{self, Connection, Link};

use super::*;
use crate::guide_art::{DOT, HOLLOW, POINT, pixels};

const ADD: &str = "https://claude.ai/settings/connectors";

#[derive(Default)]
pub(super) struct Links {
    busy: bool,
    /// None until the page was opened, and after the sheet was closed.
    pub(super) found: Option<Res<Vec<Connection>>>,
}

impl SettingsSheet {
    fn read_links(&mut self) {
        self.links = Links { busy: true, found: None };
        let core = self.core.clone();
        self.work("claude-connections", move || Done::Links(claude::connections(&core)));
    }
    pub(super) fn on_links(&mut self, found: Res<Vec<Connection>>) {
        self.links = Links { busy: false, found: Some(found) };
    }

    pub(super) fn page_connections(&mut self, ui: &mut Ui) {
        Self::section(ui, "Connections");
        Self::info(ui, "Apps that Alfred reaches when you say: ask Claude. You connect them in Claude.");
        if Self::button(ui, "Connect another app", "Open Claude's page", true) {
            let (core, platform) = (self.core.clone(), self.platform.clone());
            let open = move || {
                if let Err(e) = platform.open_url(ADD, "") {
                    core.bus.toast(&e.say, Level::Error);
                }
            };
            self.core.workers.spawn("add-connection", Box::new(open));
        }
        if self.links.found.is_none() && !self.links.busy {
            self.read_links();
        }
        if Self::button(ui, "After a change there", "Check again", !self.links.busy) {
            self.read_links();
        }
        match &self.links.found {
            None => Self::info(ui, "Asking Claude. This takes a few seconds."),
            Some(Err(e)) => Self::info(ui, &e.say),
            Some(Ok(all)) if all.is_empty() => Self::info(ui, "No apps are connected yet."),
            Some(Ok(all)) => {
                for app in all {
                    let (dot, colour, state) = match app.link {
                        Link::Connected => (&DOT[..], theme::WHITE, "Connected"),
                        Link::SignIn => (&HOLLOW[..], theme::PRI_DIM, "Needs sign-in"),
                        Link::Failed => (&POINT[..], theme::PRI_DIM, "Not reachable"),
                    };
                    ui.horizontal(|ui| {
                        pixels(ui, dot, colour);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(dim(state));
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.add(Label::new(&app.name).truncate());
                            });
                        });
                    });
                }
            }
        }
    }
}
