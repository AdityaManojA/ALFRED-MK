//! The picture area and the transport bar.
use alfred_core::bus::{Bus, Event, Playback, VideoCmd};
use alfred_core::ui::HostRect;
use alfred_ui_kit::theme;
use egui::emath::GuiRounding;
use egui::{Align, Layout, Rect, RichText, Slider, Ui, UiBuilder, vec2};

const BAR: f32 = 44.0;

/// 75 -> "1:15", 3723 -> "1:02:03".
pub(crate) fn clock_text(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    let (h, m, s) = (s / 3600, s % 3600 / 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// The panel in the middle of `area`, and the picture above its bar.
pub(crate) fn place(area: Rect) -> (Rect, Rect) {
    let w = (area.width() - 80.0).clamp(320.0, 960.0);
    let h = (area.height() - 12.0).min(w * 9.0 / 16.0 + BAR).max(220.0);
    let panel = Rect::from_center_size(area.center(), vec2(w, h)).round_ui();
    let mut picture = panel.shrink(1.0);
    picture.max.y = panel.max.y - BAR;
    (panel, picture)
}
pub(crate) fn host(r: Rect) -> HostRect {
    HostRect { x: r.min.x, y: r.min.y, w: r.width(), h: r.height() }
}

pub(crate) struct Transport {
    /// Where the slider is while the user drags it.
    drag: Option<f64>,
    /// The player starts at 75 and does not say; every change passes over the bus.
    pub(crate) volume: u8,
}
impl Default for Transport {
    fn default() -> Self {
        Self { drag: None, volume: 75 }
    }
}
impl Transport {
    /// The panel with its bar. The native picture goes on top of the part above the bar.
    pub(crate) fn show(
        &mut self,
        ui: &Ui,
        panel: Rect,
        bus: &Bus,
        (title, state, at, total): (String, Playback, f64, f64),
    ) {
        let id = egui::Id::unique("video");
        // The overlays below it ask for the top too; among those that ask, the last one added wins.
        let layer = egui::LayerId::new(egui::Order::Middle, id);
        ui.ctx().memory_mut(|m| m.areas_mut().move_to_top(layer));
        let area = egui::Area::new(id).fixed_pos(panel.min).constrain(false).fade_in(false);
        area.show(ui.ctx(), |ui| {
            // Takes the clicks, so that none reaches the orb behind it.
            ui.allocate_rect(panel, egui::Sense::click_and_drag());
            ui.painter().rect(
                panel,
                14,
                theme::PANEL, // solid: the orb and the input bar are behind it
                (1.0, theme::BORDER_A),
                egui::StrokeKind::Inside,
            );
            let mut bar = panel.shrink2(vec2(12.0, 0.0));
            bar.min.y = panel.max.y - BAR;
            let row = UiBuilder::new().max_rect(bar).layout(Layout::left_to_right(Align::Center));
            self.bar(&mut ui.new_child(row), bus, &title, state, at, total);
        });
    }

    fn bar(&mut self, ui: &mut Ui, bus: &Bus, title: &str, state: Playback, at: f64, total: f64) {
        let look = ui.visuals_mut();
        look.widgets.inactive.bg_fill = theme::BORDER_B; // the kit's rail is lost on this panel
        look.selection.bg_fill = theme::PRI_DIM;
        look.slider_trailing_fill = true;
        let send = |cmd| bus.publish(Event::VideoCommand { cmd });
        let playing = matches!(state, Playback::Playing | Playback::Loading);
        if ui.button(if playing { "Pause" } else { "Play" }).on_hover_text(title).clicked() {
            send(if playing { VideoCmd::Pause } else { VideoCmd::Resume });
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button("Close").clicked() {
                send(VideoCmd::Stop);
            }
            if ui.button("Full screen").clicked() {
                send(VideoCmd::Fullscreen);
            }
            ui.spacing_mut().slider_width = 70.0;
            let volume = ui.add(Slider::new(&mut self.volume, 0..=100).show_value(false));
            name(ui, &volume, "Volume");
            if volume.changed() {
                send(VideoCmd::Volume(self.volume));
            }
            let mut to = self.drag.unwrap_or(at).clamp(0.0, total.max(0.0));
            let times = format!("{} / {}", clock_text(to), clock_text(total));
            ui.label(RichText::new(times).size(theme::SMALL).color(theme::TEXT_MED));
            ui.spacing_mut().slider_width = (ui.available_width() - 8.0).max(40.0);
            // A live stream has no length and cannot be sought.
            let slider = Slider::new(&mut to, 0.0..=total.max(1.0)).show_value(false);
            let seek = ui.add_enabled(total > 0.0, slider);
            name(ui, &seek, "Position");
            if seek.changed() {
                self.drag = Some(to);
            }
            if !seek.dragged()
                && let Some(to) = self.drag.take()
            {
                send(VideoCmd::Seek(to));
            }
        });
    }
}

/// A slider has no text of its own for a screen reader.
fn name(ui: &Ui, slider: &egui::Response, label: &str) {
    ui.ctx().accesskit_node_builder(slider.id, |node| node.set_label(label));
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    #[test]
    fn times() {
        let shown = [(-4.0, "0:00"), (75.9, "1:15"), (3723.0, "1:02:03"), (f64::NAN, "0:00")];
        for (s, text) in shown {
            assert_eq!(clock_text(s), text);
        }
    }

    #[test]
    fn the_picture_keeps_its_shape_and_leaves_room_for_the_bar() {
        for (w, h) in [(920.0, 530.0), (1120.0, 650.0), (3000.0, 1600.0)] {
            let area = Rect::from_min_size(pos2(0.0, 44.0), vec2(w, h));
            let (panel, picture) = place(area);
            assert!(area.contains_rect(panel) && panel.contains_rect(picture));
            assert_eq!(panel.max.y - picture.max.y, BAR);
            assert!(panel.width() <= 960.0);
        }
        let r = host(Rect::from_min_size(pos2(1.0, 2.0), vec2(3.0, 4.0)));
        assert_eq!(r, HostRect { x: 1.0, y: 2.0, w: 3.0, h: 4.0 });
    }
}
