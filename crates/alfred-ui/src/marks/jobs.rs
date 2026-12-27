//! The panel of jobs with many steps, at the top right: what each does now, for how long, and Stop. Pure.
use alfred_core::bus::Event;
use alfred_core::job::JobEnd;
use alfred_core::text::elide;
use alfred_ui_kit::theme;
use egui::{Pos2, Rect, pos2, vec2};

use super::draw::{self, CELL, Prim};
use super::orb::{plate, sign};
use super::scene::{FADE_S, Ink, part};
use super::sheets::Measure;

const WIDE: f32 = 300.0;
const ROW: f32 = 60.0;
/// A finished job stays this long.
const HOLD_S: f64 = 3.0;
/// The spinner turns.
const TURN_S: f64 = 1.0 / 8.0;

struct Row {
    id: u64,
    title: &'static str,
    step: String,
    born: f64,
    end: Option<(JobEnd, f64)>,
    /// Stop was pressed; the job ends as soon as the step it is in lets it.
    stopping: bool,
}
impl Row {
    fn stop(&self, row: Rect) -> Option<Rect> {
        let button = Rect::from_min_max(row.max - vec2(63.0, 30.0), row.max - vec2(9.0, 6.0));
        (self.end.is_none() && !self.stopping).then_some(draw::snap(button))
    }
}
#[derive(Default)]
pub(crate) struct Jobs {
    rows: Vec<Row>,
    pub(crate) still: bool,
}
impl Jobs {
    pub(crate) fn event(&mut self, event: &Event, now: f64) {
        let Event::Job { id, name, step, end } = event else { return };
        if let Some(row) = self.rows.iter_mut().find(|r| r.id == *id) {
            if let Some(step) = step {
                row.step.clone_from(step);
            }
            row.end = end.map(|e| (e, now));
        } else if let Some(step) = step {
            let title = if name == "app_task" { "App job" } else { "Browser job" };
            let step = step.clone();
            self.rows.push(Row { id: *id, title, step, born: now, end: None, stopping: false });
        }
    }
    /// Drops what is over; seconds until the picture changes, None while there is none.
    pub(crate) fn next(&mut self, now: f64) -> Option<f64> {
        let fade = if self.still { 0.0 } else { FADE_S };
        self.rows.retain(|r| r.end.is_none_or(|e| now < e.1 + HOLD_S + fade));
        let row = |r: &Row| match r.end {
            _ if now < r.born + FADE_S && !self.still => 1.0 / 60.0,
            None if self.still => 1.0, // only the clock
            None => TURN_S,
            Some((_, at)) if now < at + HOLD_S => at + HOLD_S - now,
            Some(_) => 1.0 / 60.0,
        };
        self.rows.iter().map(row).min_by(f64::total_cmp)
    }
    /// None while there is no job. On the other side when something there is pointed at.
    pub(crate) fn place(&self, screen: Rect, pointed: &[Rect]) -> Option<Rect> {
        let size = vec2(WIDE, self.rows.len() as f32 * ROW);
        let at = |x: f32| draw::inside(size, pos2(x, screen.min.y + 42.0), screen);
        let right = at(screen.max.x - 12.0 - WIDE);
        let hides = pointed.iter().any(|p| p.intersects(right.expand(9.0)));
        (!self.rows.is_empty()).then(|| if hides { at(screen.min.x + 12.0) } else { right })
    }
    fn row(at: Rect, i: usize) -> Rect {
        Rect::from_min_size(at.min + vec2(0.0, i as f32 * ROW), vec2(at.width(), ROW - CELL))
    }
    /// A click at `p` on the panel at `at`: the job to stop.
    pub(crate) fn press(&mut self, at: Rect, p: Pos2) -> Option<u64> {
        let hit = |(i, r): &(usize, &mut Row)| r.stop(Self::row(at, *i)).is_some_and(|b| b.contains(p));
        let (_, row) = self.rows.iter_mut().enumerate().find(hit)?;
        row.stopping = true;
        Some(row.id)
    }
    /// The middle of the Stop button of the first job.
    pub(crate) fn button(&self, at: Rect) -> Option<Pos2> {
        self.rows.first()?.stop(Self::row(at, 0)).map(|r| r.center())
    }
    pub(crate) fn paint(&self, now: f64, at: Rect, measure: Measure) -> Vec<Prim> {
        let mut ink = Ink { out: vec![], left: 1.0 };
        for (i, row) in self.rows.iter().enumerate() {
            let r = Self::row(at, i);
            let gone = row.end.map_or(0.0, |e| part(now - e.1 - HOLD_S, FADE_S));
            ink.left = if self.still { 1.0 } else { part(now - row.born, FADE_S).min(1.0 - gone) };
            plate(&mut ink, r.shrink(CELL), None);
            sign(
                &mut ink,
                r.min + vec2(21.0, 19.0),
                row.end.map(|e| e.0),
                if self.still { 0.0 } else { now },
            );
            ink.text(r.min + vec2(36.0, 10.0), row.title.into(), 12.0, theme::TEXT_BRIGHT, true);
            let secs = (row.end.map_or(now, |e| e.1) - row.born).max(0.0) as u64;
            let clock = format!("{}:{:02}", secs / 60, secs % 60);
            let x = r.max.x - 15.0 - measure(&clock, 12.0, false);
            ink.text(pos2(x, r.min.y + 10.0), clock, 12.0, theme::TEXT_MED, false);

            let (step, colour) = match row.end {
                Some((JobEnd::Done, _)) => ("Done", theme::TEXT_BRIGHT),
                Some((JobEnd::Asks, _)) => ("Needs your answer", theme::TEXT_BRIGHT),
                Some((JobEnd::Stopped, _)) => ("Stopped", theme::TEXT_BRIGHT),
                Some((JobEnd::Failed, _)) => ("Did not finish", theme::TEXT_BRIGHT),
                None if row.stopping => ("Stopping after this step", theme::TEXT),
                None => (row.step.as_str(), theme::TEXT),
            };
            let button = row.stop(r);
            let end = button.map_or(r.max.x - 15.0, |b| b.min.x - 9.0);
            let room = Rect::from_min_max(r.min + vec2(15.0, 32.0), pos2(end, r.max.y - 6.0));
            let fits = (room.width() / measure("x", 12.0, false)) as usize;
            let mut words = Ink { out: vec![], left: ink.left };
            words.text(room.min, elide(step, fits), 12.0, colour, false);
            ink.out.push(Prim::Clip { rect: room, of: words.out }); // wide letters: they end at the button
            if let Some(b) = button {
                ink.slab(b, ink.left, true);
                let at = b.center() - vec2(measure("Stop", 12.0, true) / 2.0, 7.5);
                ink.text(at, "Stop".into(), 12.0, theme::DARK, true);
            }
        }
        ink.out
    }
}
