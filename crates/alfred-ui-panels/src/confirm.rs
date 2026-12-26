//! ConfirmBanner: ConfirmRequested -> Yes / No -> ConfirmAnswered. Only a human says Yes.
use std::sync::{Arc, mpsc::Receiver};

use alfred_core::Core;
use alfred_core::bus::{Event, EventKind, Subscription};
use alfred_core::text::elide;
use alfred_ui_kit::{Overlay, primary_button};
use egui::{Align, Align2, Context, Frame, Label, Layout, Order, Rect, ScrollArea, TextEdit, Ui, vec2};

use crate::{area, dim, heading, keep_order, layer, panel};

struct Question {
    key: String,
    title: String,
    detail: String,
    deadline: f64,
    /// Until No has the keyboard.
    fresh: bool,
}

pub struct ConfirmBanner {
    core: Arc<Core>,
    rx: Receiver<Event>,
    _sub: Subscription,
    layer: egui::LayerId,
    asked: Option<Question>,
    /// Counts questions: each has its own buttons, so a press meant for one never answers the next.
    nth: u64,
}
impl ConfirmBanner {
    pub fn new(core: &Arc<Core>) -> Self {
        let (rx, _sub) = core.bus.channel(&[EventKind::ConfirmRequested, EventKind::ConfirmClosed]);
        // Foreground: a question behind the open settings sheet would expire unseen.
        let layer = layer(Order::Foreground, "confirm");
        Self { core: core.clone(), rx, _sub, layer, asked: None, nth: 0 }
    }
    fn answer(&mut self, accepted: bool) {
        if let Some(q) = self.asked.take() {
            self.core.bus.publish(Event::ConfirmAnswered { key: q.key, accepted });
        }
    }
}
impl Overlay for ConfirmBanner {
    fn logic(&mut self, ctx: &Context) {
        for event in self.rx.try_iter() {
            match event {
                Event::ConfirmRequested { key, title, detail, timeout_s } => {
                    self.nth += 1;
                    self.asked = Some(Question {
                        key,
                        title: elide(&title, 120),
                        detail: detail.trim().into(),
                        deadline: self.core.clock.mono() + timeout_s,
                        fresh: true,
                    });
                }
                Event::ConfirmClosed { key, .. } => {
                    self.asked.take_if(|q| q.key == key);
                }
                _ => {}
            }
        }
        keep_order(ctx, self.layer, self.visible());
    }
    fn visible(&self) -> bool {
        self.asked.is_some()
    }
    fn show(&mut self, ui: &mut Ui, within: Rect) {
        let Some(q) = &mut self.asked else { return };
        let left = (q.deadline - self.core.clock.mono()).max(0.0);
        let seconds = left.ceil();
        if left > 0.0 {
            ui.ctx().request_repaint_after_secs((left - (seconds - 1.0)) as f32);
        }
        let width = (within.width() - 32.0).min(430.0);
        let answer = area(self.layer, "Confirmation", within)
            .role(egui::Role::AlertDialog)
            .pivot(Align2::CENTER_TOP)
            .fixed_pos(within.center_top() + vec2(0.0, 16.0))
            .show(ui.ctx(), |ui| {
                // Solid: a toast behind it must not shine through the question.
                ui.push_id(self.nth, |ui| {
                    panel(ui, false, width, |ui| {
                        ui.add(Label::new(heading(&q.title)).wrap());
                        if !q.detail.is_empty() {
                            let room = (within.height() - 190.0).clamp(40.0, 180.0);
                            ScrollArea::vertical().max_height(room).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                // A read-only field: a long text scrolls by keyboard too.
                                TextEdit::multiline(&mut q.detail.as_str())
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(1)
                                    .frame(Frame::NONE)
                                    .show(ui);
                            });
                        }
                        ui.horizontal(|ui| {
                            let text = match seconds {
                                0.0 => "Expiring".into(),
                                s => format!("Expires in {s} s"),
                            };
                            ui.label(dim(text));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let yes = primary_button(ui, "Yes, do it");
                                let no = ui.button("No");
                                if q.fresh && !ui.is_sizing_pass() {
                                    no.request_focus(); // Return must never mean Yes
                                    q.fresh = false;
                                }
                                match (no.clicked(), yes.clicked()) {
                                    (true, _) => Some(false),
                                    (_, true) => Some(true),
                                    _ => None,
                                }
                            })
                            .inner
                        })
                        .inner
                    })
                })
                .inner
            })
            .inner;
        if let Some(accepted) = answer {
            self.answer(accepted);
        }
    }
    fn on_escape(&mut self) {
        self.answer(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::Stage;
    use alfred_core::bus::{Level, Outcome};
    use egui::Key;

    fn ask(s: &mut Stage, key: &str, detail: &str, timeout_s: f64) {
        s.bed.core.bus.publish(Event::ConfirmRequested {
            key: key.into(),
            title: "Shut down the computer".into(),
            detail: detail.into(),
            timeout_s,
        });
        s.settle();
    }
    fn answers(s: &Stage) -> Vec<Event> {
        s.bed.seen(EventKind::ConfirmAnswered)
    }

    #[test]
    fn answers_with_the_key_once() {
        type Act = fn(&mut Stage);
        let ways: [(Act, bool); 6] = [
            (|s| s.click("Yes, do it"), true),
            (|s| s.click("No"), false),
            (|s| s.escape(), false),
            (|s| s.key(Key::Enter), false),
            (|s| s.key(Key::Space), false),
            // Yes is reachable by keyboard, but only on purpose.
            (
                |s| {
                    s.press_focus("Yes, do it");
                    s.key(Key::Enter)
                },
                true,
            ),
        ];
        for (act, accepted) in ways {
            let mut s = Stage::all();
            ask(&mut s, "k7", "It all closes.", 90.0);
            assert!(s.overlays[4].visible() && s.overlays[4].wants_escape());
            assert!(s.sees("Shut down the computer") && s.sees("It all closes."));
            assert!(s.sees("Expires in 90 s"));
            act(&mut s);
            assert_eq!(answers(&s), [Event::ConfirmAnswered { key: "k7".into(), accepted }]);
            assert!(!s.overlays[4].visible());
            s.overlays[4].on_escape(); // nothing pending: no second answer
            s.key(Key::Enter);
            assert_eq!(answers(&s).len(), 1);
        }
    }

    #[test]
    fn return_pressed_as_it_appears_answers_nothing() {
        let mut s = Stage::all();
        s.bed.core.bus.publish(Event::ConfirmRequested {
            key: "a".into(),
            title: "Restart".into(),
            detail: String::new(),
            timeout_s: 90.0,
        });
        s.key(Key::Enter);
        assert!(!answers(&s).contains(&Event::ConfirmAnswered { key: "a".into(), accepted: true }));
    }

    #[test]
    fn a_yes_for_one_question_never_answers_the_next() {
        let next = |s: &Stage| {
            let bus = &s.bed.core.bus;
            bus.publish(Event::ConfirmClosed { key: "a".into(), outcome: Outcome::Expired });
            bus.publish(Event::ConfirmRequested {
                key: "b".into(),
                title: "Shut down the computer".into(),
                detail: String::new(),
                timeout_s: 90.0,
            });
        };
        // By keyboard: Return lands on the pass that swaps the questions.
        let mut s = Stage::all();
        ask(&mut s, "a", "", 90.0);
        s.press_focus("Yes, do it");
        next(&s);
        s.key(Key::Enter);
        assert!(!answers(&s).contains(&Event::ConfirmAnswered { key: "b".into(), accepted: true }));
        // By pointer: pressed on one, released on the other.
        let mut s = Stage::all();
        ask(&mut s, "a", "", 90.0);
        let pos = s.rect("Yes, do it").center();
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        s.frame(vec![egui::Event::PointerMoved(pos)]);
        s.frame(vec![button(true)]);
        next(&s);
        s.frame(vec![]);
        s.frame(vec![button(false)]);
        assert!(answers(&s).is_empty() && s.overlays[4].visible());
    }

    #[test]
    fn a_long_detail_scrolls_by_keyboard() {
        let mut s = Stage::all();
        ask(&mut s, "a", &"one more line\n".repeat(80), 90.0);
        let field =
            |s: &Stage| s.nodes.iter().find(|n| n.role == egui::Role::MultilineTextInput).unwrap().rect;
        let before = field(&s);
        s.click_at(before.left_top() + vec2(4.0, 4.0));
        for _ in 0..30 {
            s.key(Key::ArrowDown);
        }
        s.settle();
        assert!(field(&s).top() < before.top() - 50.0);
        assert!(s.overlays[4].visible() && answers(&s).is_empty());
    }

    #[test]
    fn counts_down_and_hides_only_for_its_own_key() {
        let mut s = Stage::all();
        ask(&mut s, "a", "", 2.0);
        assert!(s.repaint.as_secs_f64() <= 1.0, "{:?}", s.repaint);
        let closed = |key: &str, outcome| Event::ConfirmClosed { key: key.into(), outcome };
        s.bed.core.bus.publish(closed("other", Outcome::No));
        s.bed.time.advance(1.0);
        s.settle();
        assert!(s.sees("Expires in 1 s"));
        s.bed.time.advance(2.0);
        s.settle();
        assert!(s.sees("Expiring") && s.repaint.as_secs() > 3600);
        s.bed.core.bus.publish(closed("a", Outcome::Expired));
        s.settle();
        assert!(!s.overlays[4].visible() && answers(&s).is_empty());
    }

    #[test]
    fn stays_usable_over_the_sheet_and_under_a_storm_of_toasts() {
        let mut s = Stage::all();
        s.bed.core.bus.publish(Event::OpenSettings);
        s.settle();
        ask(&mut s, "a", &"many words ".repeat(900), 90.0);
        for _ in 0..3 {
            s.bed.core.bus.toast("Something else happened. ".repeat(9), Level::Error);
        }
        s.settle();
        s.click("Yes, do it"); // a real click at its place on screen
        assert_eq!(answers(&s), [Event::ConfirmAnswered { key: "a".into(), accepted: true }]);
    }
}
