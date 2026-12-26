//! StatusPills: what is running in the background. Hidden when nothing is.
use std::sync::{Arc, mpsc::Receiver};

use alfred_core::Core;
use alfred_core::bus::{Event, EventKind, Subscription};
use alfred_core::text::{elide, plural};
use alfred_ui_kit::{Overlay, theme};
use egui::{Context, LayerId, Order, Rect, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, vec2};

use crate::{TOP, area, keep_order, layer, toasts};

struct Focus {
    label: String,
    ends_at: f64,
    paused: bool,
}

pub struct StatusPills {
    core: Arc<Core>,
    rx: Receiver<Event>,
    _sub: Subscription,
    layer: LayerId,
    focus: Option<Focus>,
    /// reminders, watch, music, phone; "" is hidden.
    rest: [String; 4],
}
impl StatusPills {
    pub fn new(core: &Arc<Core>) -> Self {
        let (rx, _sub) = core.bus.channel(&[
            EventKind::RemindersChanged,
            EventKind::FocusChanged,
            EventKind::WatchChanged,
            EventKind::MusicState,
            EventKind::PhoneLinked,
        ]);
        let layer = layer(Order::Middle, "pills");
        Self { core: core.clone(), rx, _sub, layer, focus: None, rest: Default::default() }
    }
}

/// "head: tail", or the head alone.
fn with_tail(head: String, tail: &str) -> String {
    if tail.is_empty() { head } else { format!("{head}: {tail}") }
}

/// The text, and the seconds until it changes.
fn focus_text(f: &Focus, now: f64) -> (String, Option<f64>) {
    let label = elide(if f.label.is_empty() { "Focus" } else { &f.label }, 28);
    let left = f.ends_at - now;
    if f.paused {
        return (format!("{label}: paused"), None);
    }
    if left <= 0.0 {
        return (label, None);
    }
    let minutes = (left / 60.0).ceil();
    (format!("{label}: {minutes} min"), Some(left - (minutes - 1.0) * 60.0 + 0.05))
}

impl Overlay for StatusPills {
    fn logic(&mut self, ctx: &Context) {
        for event in self.rx.try_iter() {
            match event {
                Event::RemindersChanged { count, next_text } => {
                    self.rest[0] = match count {
                        0 => String::new(),
                        n => with_tail(plural(n as i64, "reminder"), &next_text),
                    }
                }
                Event::WatchChanged { count, summary } => {
                    self.rest[1] = match count {
                        0 => String::new(),
                        n => with_tail(format!("Watching {n}"), &summary),
                    }
                }
                Event::MusicState { playing, track, .. } => {
                    self.rest[2] = match (playing, track.is_empty()) {
                        (false, _) => String::new(),
                        (true, true) => "Music playing".into(),
                        (true, false) => format!("Playing: {track}"),
                    }
                }
                Event::PhoneLinked { linked } => {
                    self.rest[3] = if linked { "Phone linked".into() } else { String::new() }
                }
                Event::FocusChanged { active, label, ends_at, paused } => {
                    self.focus = active.then_some(Focus { label, ends_at, paused })
                }
                _ => {}
            }
        }
        keep_order(ctx, self.layer, self.visible());
    }
    fn visible(&self) -> bool {
        self.focus.is_some() || self.rest.iter().any(|t| !t.is_empty())
    }
    fn show(&mut self, ui: &mut Ui, within: Rect) {
        let focus = self.focus.as_ref().map(|f| focus_text(f, self.core.clock.unix()));
        if let Some((_, Some(secs))) = focus {
            ui.ctx().request_repaint_after_secs(secs as f32);
        }
        // Leaves the right side to the toasts; more rows when it gets tight.
        let width = (within.width() - 48.0 - toasts::WIDTH).max(within.width() / 2.0 - 16.0).max(1.0);
        area(self.layer, "Status", within)
            .fixed_pos(within.left_top() + vec2(16.0, TOP))
            .interactable(false)
            .show(ui.ctx(), |ui| {
                ui.set_max_width(width);
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                ui.horizontal_wrapped(|ui| {
                    let focus = focus.iter().map(|f| &f.0);
                    for text in focus.chain(&self.rest).filter(|t| !t.is_empty()) {
                        pill(ui, &elide(text, 48), width);
                    }
                });
            });
    }
    fn wants_escape(&self) -> bool {
        false
    }
}

/// One widget, so that a row wraps between pills and never inside one.
fn pill(ui: &mut Ui, text: &str, max: f32) {
    let pad = vec2(9.0, 3.0);
    let text = egui::RichText::new(text).font(theme::font(theme::SMALL)).color(theme::TEXT_MED);
    let galley = egui::WidgetText::from(text).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (max - 2.0 * pad.x).max(1.0),
        egui::TextStyle::Small,
    );
    let (rect, response) = ui.allocate_exact_size(galley.size() + 2.0 * pad, Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, galley.text()));
    let edge = Stroke::new(1.0, theme::BORDER_A);
    ui.painter().rect(rect, 9, theme::PANEL2, edge, StrokeKind::Inside);
    ui.painter().galley(rect.min + pad, galley, theme::TEXT_MED);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::Stage;

    fn quiet() -> [Event; 5] {
        [
            Event::RemindersChanged { count: 0, next_text: String::new() },
            Event::WatchChanged { count: 0, summary: String::new() },
            Event::MusicState { playing: false, track: String::new(), volume: 0 },
            Event::PhoneLinked { linked: false },
            Event::FocusChanged { active: false, label: String::new(), ends_at: 0.0, paused: false },
        ]
    }

    #[test]
    fn hidden_until_something_is_active() {
        let mut s = Stage::all();
        let bus = s.bed.core.bus.clone();
        quiet().into_iter().for_each(|e| bus.publish(e));
        s.settle();
        assert!(!s.overlays[1].visible());
        bus.publish(Event::RemindersChanged { count: 2, next_text: "Call the bank at 5".into() });
        bus.publish(Event::WatchChanged { count: 1, summary: "build log".into() });
        bus.publish(Event::MusicState { playing: true, track: "Blue in Green".into(), volume: 40 });
        bus.publish(Event::PhoneLinked { linked: true });
        s.settle();
        assert!(!s.overlays[1].wants_escape());
        assert_eq!(
            s.drawn,
            [
                "2 reminders: Call the bank at 5",
                "Watching 1: build log",
                "Playing: Blue in Green",
                "Phone linked"
            ]
        );
        assert!(s.repaint.as_secs() > 3600, "only a running session needs a repaint");
        quiet().into_iter().for_each(|e| bus.publish(e));
        s.settle();
        assert!(!s.overlays[1].visible() && s.drawn.is_empty());
    }

    #[test]
    fn focus_counts_whole_minutes() {
        let mut s = Stage::all();
        let bus = s.bed.core.bus.clone();
        let now = s.bed.core.clock.unix();
        let session = |ends_at, paused| Event::FocusChanged {
            active: true,
            label: "Write report".into(),
            ends_at,
            paused,
        };
        bus.publish(session(now + 24.0 * 60.0 + 30.0, false));
        s.settle();
        assert_eq!(s.drawn, ["Write report: 25 min"]);
        assert!((29.0..=31.0).contains(&s.repaint.as_secs_f64()), "{:?}", s.repaint);
        s.bed.time.advance(30.5);
        s.settle();
        assert_eq!(s.drawn, ["Write report: 24 min"]);
        bus.publish(session(now + 600.0, true));
        s.settle();
        assert_eq!(s.drawn, ["Write report: paused"]);
        assert!(s.repaint.as_secs() > 3600);
        bus.publish(session(now - 5.0, false));
        s.settle();
        assert_eq!(s.drawn, ["Write report"]);
    }
}
