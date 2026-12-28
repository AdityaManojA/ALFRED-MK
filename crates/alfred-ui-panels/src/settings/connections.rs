//! The apps connected to Claude, which ask_claude reaches: only names and states come here. Then Gmail and
//! Spotify, which Alfred reaches by himself.
use alfred_core::Res;
use alfred_core::claude::{self, Connection, Link};
use egui::{Id, text_edit::TextEditState};

use super::*;
use crate::guide_art::{DOT, HOLLOW, POINT, pixels};

const ADD: &str = "https://claude.ai/settings/connectors";
const MAKE_PASSWORD: &str = "https://myaccount.google.com/apppasswords";
const MAIL_FIELD: &str = "gmail app password";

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
            self.open_page(ADD);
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
        self.gmail(ui);
        Self::section(ui, "Spotify");
        self.text(ui, "Client ID", "spotify_client_id", "");
    }

    fn open_page(&self, url: &'static str) {
        let (core, platform) = (self.core.clone(), self.platform.clone());
        let open = move || {
            if let Err(e) = platform.open_url(url, "") {
                core.bus.toast(&e.say, Level::Error);
            }
        };
        self.core.workers.spawn("open-page", Box::new(open));
    }

    fn gmail(&mut self, ui: &mut Ui) {
        Self::section(ui, "Gmail");
        self.text(ui, "Gmail address", "gmail_user", "you@gmail.com");
        Self::row(ui, "App password", |ui, width| {
            let field = TextEdit::singleline(&mut self.mail_password)
                .id(Id::unique(MAIL_FIELD))
                .password(true)
                .desired_width(width)
                .align(Align2::LEFT_CENTER);
            ui.add(field)
        });
        let saved = !self.core.config.str("gmail_app_password").is_empty();
        let state = if saved { "A password is saved" } else { "No password is saved" };
        if Self::button(ui, state, "Save password", true) {
            // Google shows it in groups of four.
            let typed: String = self.mail_password.split_whitespace().collect();
            if typed.len() == 16 && typed.chars().all(|c| c.is_ascii_alphanumeric()) {
                self.save("gmail_app_password", typed.into());
                self.wipe_mail_password();
            } else {
                self.note = "An app password has 16 letters. It is not your usual Google password.";
            }
        }
        if Self::button(ui, "Google makes one for Alfred", "Open Google's page", true) {
            self.open_page(MAKE_PASSWORD);
        }
    }
    /// Also out of the undo history of the field.
    pub(super) fn wipe_mail_password(&mut self) {
        self.mail_password.clear();
        TextEditState::default().store(&self.ctx, Id::unique(MAIL_FIELD));
    }
}
