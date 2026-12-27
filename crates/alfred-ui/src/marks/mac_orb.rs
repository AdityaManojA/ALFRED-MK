//! The panels of the orb and of the running jobs: small ones, so that following the pointer only moves a
//! window and draws nothing again. Like all marks they are never in a screenshot of ALFRED's own.
use alfred_core::bus::Event;
use egui::{Pos2, Rect};
use objc2::MainThreadMarker;
use objc2::rc::Retained;

use super::draw::Prim;
use super::game::park;
use super::mac::{Canvas, Glass, Glazing, canvas, glazing, text_width, unflip};
use super::orb::Look;

pub(super) struct Small {
    pub(super) panel: Retained<Glazing>,
    pub(super) canvas: Retained<Canvas>,
}
/// Shows `picture`, drawn in the space of `rect`, at `to` on the desktop.
fn show(
    slot: &mut Option<Small>,
    (rect, to): (Rect, Rect),
    picture: Vec<Prim>,
    (low, clicks): (bool, bool),
    photographed: bool,
    mtm: MainThreadMarker,
) {
    let frame = unflip(to, mtm);
    let small = slot.get_or_insert_with(|| {
        // The orb lies over menus, the jobs under whatever macOS asks.
        let panel = glazing(mtm, frame, low, photographed);
        let canvas = canvas(mtm, rect, frame.size);
        panel.setContentView(Some(&canvas));
        panel.orderFrontRegardless();
        Small { panel, canvas }
    });
    if small.panel.ignoresMouseEvents() == clicks {
        small.panel.setIgnoresMouseEvents(!clicks);
    }
    if small.panel.frame() != frame {
        small.panel.setFrame_display(frame, false);
    }
    small.canvas.place(rect);
    small.canvas.show(picture);
}
fn close(slot: &mut Option<Small>) {
    if let Some(s) = slot.take() {
        s.panel.close();
    }
}

impl Glass {
    /// Seconds until the next look at the orb.
    pub(super) fn sync_orb(
        &mut self,
        now: f64,
        pointer: Pos2,
        allowed: bool,
        mtm: MainThreadMarker,
    ) -> Option<f64> {
        self.orb.still = self.scene.still;
        self.orb.avoid = super::ask::box_place();
        let pointer = self.game.map_or(pointer, park);
        let next = self.orb.step(now, pointer, &self.screens, allowed && self.on);
        if !self.orb.is_up(now) {
            close(&mut self.orb_panel);
            return next;
        }
        let look = Look {
            levels: self.levels.make_contiguous(),
            voice: self.core.meter.out(),
            hint: &self.hint,
            away: self.scene.cursor_at(now).is_some(),
            measure: &text_width,
        };
        let (picture, rect) = self.orb.paint(now, &look);
        let to = rect.translate(self.orb.at.to_vec2().round());
        show(&mut self.orb_panel, (rect, to), picture, (false, false), self.photographed, mtm);
        next
    }
    /// Seconds until the job panel changes.
    pub(super) fn sync_jobs(&mut self, now: f64, mtm: MainThreadMarker) -> Option<f64> {
        self.jobs.still = self.scene.still;
        let next = self.jobs.next(now);
        let screen = self.screens.first().copied().unwrap_or(Rect::ZERO);
        // Not over the buttons of a question.
        if !self.on || self.asking {
            self.scene.panel = None;
        } else {
            self.jobs.settle(&mut self.scene, screen, now);
        }
        let Some(at) = self.scene.panel else {
            close(&mut self.jobs_panel);
            return next.filter(|_| self.on && !self.asking);
        };
        let picture = self.jobs.paint(now, at, &text_width);
        let clicks = self.scene.takes_clicks(now);
        show(&mut self.jobs_panel, (at, at), picture, (true, clicks), self.photographed, mtm);
        // It takes clicks again as soon as ALFRED's own one went through.
        let shut = self.scene.lets_through(now).then_some(0.05);
        next.into_iter().chain(shut).min_by(f64::total_cmp)
    }
    /// A click on the job panel, in points of the desktop.
    pub(super) fn press_job(&mut self, at: Pos2) -> Option<Event> {
        self.jobs.press(self.scene.panel?, at, self.core.clock.mono())
    }
    pub(super) fn close_small(&mut self) {
        close(&mut self.orb_panel);
        close(&mut self.jobs_panel);
    }
}
