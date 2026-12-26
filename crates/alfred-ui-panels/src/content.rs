//! ContentPanel: a titled, scrolling panel of plain text.
use std::sync::{Arc, mpsc::Receiver};

use alfred_core::Core;
use alfred_core::bus::{Event, EventKind, Subscription};
use alfred_core::text::elide;
use alfred_ui_kit::Overlay;
use egui::{Align, Align2, Context, Frame, Layout, Order, Rect, ScrollArea, TextEdit, Ui};

use crate::{area, heading, keep_order, layer, panel};

pub struct ContentPanel {
    core: Arc<Core>,
    rx: Receiver<Event>,
    _sub: Subscription,
    layer: egui::LayerId,
    open: bool,
    title: String,
    text: String,
    copied: bool,
    frosted: bool,
    /// Counts texts, so that each one starts unselected at the top.
    nth: u64,
}
impl ContentPanel {
    pub fn new(core: &Arc<Core>) -> Self {
        let (rx, _sub) = core.bus.channel(&[EventKind::ShowContent]);
        Self {
            core: core.clone(),
            rx,
            _sub,
            layer: layer(Order::Middle, "content"),
            open: false,
            title: String::new(),
            text: String::new(),
            copied: false,
            frosted: true,
            nth: 0,
        }
    }
}
impl Overlay for ContentPanel {
    fn logic(&mut self, ctx: &Context) {
        for event in self.rx.try_iter() {
            if let Event::ShowContent { title, text } = event {
                self.title = elide(if title.is_empty() { "Details" } else { &title }, 80);
                (self.text, self.open, self.copied) = (text, true, false);
                self.nth += 1;
                self.frosted = self.core.config.flag("ui_frosted");
            }
        }
        keep_order(ctx, self.layer, self.open);
    }
    fn visible(&self) -> bool {
        self.open
    }
    fn show(&mut self, ui: &mut Ui, within: Rect) {
        let width = (within.width() - 80.0).min(720.0);
        let height = (within.height() - 40.0).min(520.0);
        area(self.layer, "Details", within).pivot(Align2::CENTER_CENTER).fixed_pos(within.center()).show(
            ui.ctx(),
            |ui| {
                panel(ui, self.frosted, width, |ui| {
                    ui.set_height((height - 30.0).max(1.0));
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("Close").clicked() {
                                self.open = false;
                            }
                            if ui.button(if self.copied { "Copied" } else { "Copy" }).clicked() {
                                ui.ctx().copy_text(self.text.clone());
                                self.copied = true;
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.add(egui::Label::new(heading(&self.title)).truncate());
                            });
                        });
                    });
                    ui.add_space(6.0);
                    ScrollArea::vertical().id_salt(self.nth).auto_shrink(false).show(ui, |ui| {
                        // A read-only field: selecting works by mouse and by keyboard.
                        TextEdit::multiline(&mut self.text.as_str())
                            .id_salt(self.nth)
                            .desired_width(f32::INFINITY)
                            .desired_rows(1)
                            .frame(Frame::NONE)
                            .show(ui);
                    });
                });
            },
        );
    }
    fn on_escape(&mut self) {
        self.open = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::Stage;

    #[test]
    fn shows_text_copies_and_closes() {
        let mut s = Stage::all();
        let show = |s: &mut Stage, title: &str, text: &str| {
            s.bed.core.bus.publish(Event::ShowContent { title: title.into(), text: text.into() });
            s.settle();
        };
        show(&mut s, "Recipe", "line one\nline two");
        assert!(s.overlays[2].visible() && s.overlays[2].wants_escape());
        assert!(s.sees("Recipe") && s.sees("line one\nline two"));
        s.press("Copy");
        assert_eq!(s.copied, ["line one\nline two"]);
        assert!(s.sees("Copied"));
        s.escape();
        assert!(!s.overlays[2].visible());

        show(&mut s, "", "x");
        assert!(s.sees("Details") && s.sees("Copy"));
        s.click("Close"); // with the pointer
        assert!(!s.overlays[2].visible() && s.drawn.is_empty());
    }

    #[test]
    fn typing_never_changes_the_text() {
        let mut s = Stage::all();
        s.bed.core.bus.publish(Event::ShowContent { title: "T".into(), text: "fixed".into() });
        s.settle();
        let body = s.nodes.iter().find(|n| n.role == egui::Role::MultilineTextInput).unwrap().rect;
        s.click_at(body.left_top() + egui::vec2(4.0, 4.0));
        s.frame(vec![egui::Event::Text("no".into())]);
        assert!(s.sees("fixed"));
    }
}
