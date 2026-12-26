//! ToastStrip: at most three stacked lines, each gone after a few seconds.
use std::sync::{Arc, mpsc::Receiver};

use alfred_core::Core;
use alfred_core::bus::{Event, EventKind, Level, Subscription};
use alfred_core::text::elide;
use alfred_ui_kit::{Overlay, theme};
use egui::{Align2, Context, Frame, LayerId, Margin, Order, Rect, Stroke, Ui, vec2};

use crate::{TOP, area, keep_order, layer};

const MAX: usize = 3;
pub(crate) const WIDTH: f32 = 340.0;

fn seconds(level: Level) -> f64 {
    match level {
        Level::Info => 4.0,
        Level::Warn => 6.0,
        Level::Error => 9.0,
    }
}

struct Line {
    text: String,
    level: Level,
    until: f64,
}

pub struct ToastStrip {
    core: Arc<Core>,
    rx: Receiver<Event>,
    _sub: Subscription,
    layer: LayerId,
    lines: Vec<Line>,
}
impl ToastStrip {
    pub fn new(core: &Arc<Core>) -> Self {
        let (rx, _sub) = core.bus.channel(&[EventKind::Toast, EventKind::CrashReported]);
        Self { core: core.clone(), rx, _sub, layer: layer(Order::Middle, "toasts"), lines: vec![] }
    }
}
impl Overlay for ToastStrip {
    fn logic(&mut self, ctx: &Context) {
        let now = self.core.clock.mono();
        for event in self.rx.try_iter() {
            let (text, level) = match event {
                Event::Toast { text, level } => (text, level),
                Event::CrashReported { summary } => (summary, Level::Error),
                _ => continue,
            };
            let text = elide(&text, 240);
            if !text.is_empty() {
                self.lines.push(Line { text, level, until: now + seconds(level) });
            }
        }
        self.lines.retain(|l| l.until > now);
        let extra = self.lines.len().saturating_sub(MAX);
        self.lines.drain(..extra);
        if let Some(next) = self.lines.iter().map(|l| l.until).min_by(f64::total_cmp) {
            ctx.request_repaint_after_secs((next - now) as f32);
        }
        keep_order(ctx, self.layer, self.visible());
    }
    fn visible(&self) -> bool {
        !self.lines.is_empty()
    }
    fn show(&mut self, ui: &mut Ui, within: Rect) {
        let width = WIDTH.min(within.width() - 32.0).max(1.0);
        area(self.layer, "Notices", within)
            .pivot(Align2::RIGHT_TOP)
            .fixed_pos(within.right_top() + vec2(-16.0, TOP))
            .interactable(false)
            .show(ui.ctx(), |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                for line in &self.lines {
                    let edge = match line.level {
                        Level::Info => theme::BORDER_A,
                        Level::Warn => theme::BORDER_B,
                        Level::Error => theme::TEXT_BRIGHT,
                    };
                    let frame = Frame::new()
                        .fill(theme::PANEL2)
                        .stroke(Stroke::new(1.0, edge))
                        .corner_radius(8)
                        .inner_margin(Margin::symmetric(10, 7));
                    let inner = width - frame.total_margin().sum().x;
                    frame.show(ui, |ui| {
                        ui.set_width(inner.max(1.0));
                        ui.add(egui::Label::new(&line.text).wrap().selectable(false));
                    });
                }
            });
    }
    /// Esc is for panels and for interrupting.
    fn wants_escape(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::Stage;

    #[test]
    fn toasts_stack_cap_and_expire() {
        let mut s = Stage::all();
        s.settle();
        assert!(!s.overlays[0].visible());
        let bus = s.bed.core.bus.clone();
        for n in 0..4 {
            bus.toast(format!("note {n}"), Level::Info);
        }
        bus.toast("   ", Level::Info);
        s.settle();
        assert!(s.overlays[0].visible() && !s.overlays[0].wants_escape());
        assert_eq!(s.drawn, ["note 1", "note 2", "note 3"]);
        assert!(s.repaint.as_secs_f64() <= 4.0 && s.repaint.as_secs_f64() > 3.0, "{:?}", s.repaint);

        bus.publish(Event::CrashReported { summary: "The camera  stopped.".into() });
        s.settle();
        assert_eq!(s.drawn, ["note 2", "note 3", "The camera stopped."]);
        s.bed.time.advance(4.1);
        s.settle();
        assert_eq!(s.drawn, ["The camera stopped."]);
        s.bed.time.advance(5.0);
        s.settle();
        assert!(s.drawn.is_empty() && !s.overlays[0].visible());
        assert!(s.repaint.as_secs() > 3600, "an idle strip asks for no repaint");
    }
}
