//! The panel of jobs with many steps, at the top right: what each does now, for how long, and Stop. Pure.
use alfred_core::bus::Event;
use alfred_core::job::{JobEnd, Part};
use alfred_core::marks::plain_line;
use alfred_ui_kit::theme;
use egui::{Pos2, Rect, pos2, vec2};

use super::draw::{self, CELL, Prim};
use super::orb::{part_sign, plate, sign};
use super::scene::{FADE_S, Ink, Scene, part};
use super::sheets::Measure;

const WIDE: f32 = 300.0;
const ROW: f32 = 60.0;
/// The model that decides, or one part of a divided job, under its row.
const PART: f32 = 18.0;
/// Above several rows: how many still work.
const HEAD: f32 = 24.0;
/// A finished job stays this long, and longer when it has something to open.
const HOLD_S: f64 = 3.0;
const OPEN_S: f64 = 15.0;
/// Stop has to be pressed again within this time, but a double click is one press.
const SURE_S: f64 = 4.0;
const TWICE_S: f64 = 0.3;
/// The spinner turns.
const TURN_S: f64 = 1.0 / 8.0;

struct Row {
    id: u64,
    title: String,
    /// What it does now; at the end what it answered.
    step: String,
    parts: Vec<(String, Part)>,
    /// Who answered last; "" before the first answer.
    model: String,
    born: f64,
    end: Option<(JobEnd, f64)>,
    /// When Stop was pressed for the first time.
    pressed: f64,
    /// Stop was confirmed; the job ends as soon as the step it is in lets it.
    stopping: bool,
}
impl Row {
    fn opens(&self) -> bool {
        self.end.is_some_and(|e| e.0 != JobEnd::Stopped) && !self.step.is_empty()
    }
    fn hold(&self) -> f64 {
        if self.opens() { OPEN_S } else { HOLD_S }
    }
    fn tall(&self) -> f32 {
        let lines = self.above() + self.parts.len();
        ROW + if lines == 0 { 0.0 } else { lines as f32 * PART + 9.0 }
    }
    /// Lines between the step and the parts.
    fn above(&self) -> usize {
        usize::from(!self.model.is_empty())
    }
    fn button(&self, row: Rect, now: f64) -> Option<(Rect, &'static str)> {
        let word = match self.end {
            Some(_) if self.opens() => "Open",
            None if self.stopping => return None,
            None if now < self.pressed + SURE_S => "Sure?",
            None => "Stop",
            Some(_) => return None,
        };
        let end = pos2(row.max.x, row.min.y + ROW - CELL);
        let button = Rect::from_min_max(end - vec2(63.0, 30.0), end - vec2(9.0, 6.0));
        Some((draw::snap(button), word))
    }
}
#[derive(Default)]
pub(crate) struct Jobs {
    rows: Vec<Row>,
    pub(crate) still: bool,
    /// A card that has no other place is at the right.
    left: bool,
}
impl Jobs {
    pub(crate) fn event(&mut self, event: &Event, now: f64) {
        if let Event::JobParts { id, parts } = event {
            self.rows.iter_mut().filter(|r| r.id == *id).for_each(|r| r.parts.clone_from(parts));
        }
        if let Event::JobModel { id, model } = event {
            self.rows.iter_mut().filter(|r| r.id == *id).for_each(|r| r.model.clone_from(model));
        }
        let Event::Job { id, name, title, step, end } = event else { return };
        if let Some(row) = self.rows.iter_mut().find(|r| r.id == *id) {
            if let Some(step) = step {
                row.step.clone_from(step);
            }
            if let Some(end) = end {
                (row.step, row.end) = (step.clone().unwrap_or_default(), Some((*end, now)));
            }
        } else if let (Some(step), None) = (step, end) {
            let kind = match name.as_str() {
                "app_task" => "App job",
                "delegate_task" => "Task",
                _ => "Browser job",
            };
            let title = if title.is_empty() { kind.into() } else { title.clone() };
            let (step, pressed) = (step.clone(), f64::NEG_INFINITY);
            let parts = vec![];
            self.rows.push(Row {
                id: *id,
                title,
                step,
                parts,
                model: String::new(),
                born: now,
                end: None,
                pressed,
                stopping: false,
            });
        }
    }
    /// Drops what is over; seconds until the picture changes, None while there is none.
    pub(crate) fn next(&mut self, now: f64) -> Option<f64> {
        let fade = if self.still { 0.0 } else { FADE_S };
        self.rows.retain(|r| r.end.is_none_or(|e| now < e.1 + r.hold() + fade));
        self.left &= !self.rows.is_empty();
        let row = |r: &Row| match r.end {
            _ if now < r.born + FADE_S && !self.still => 1.0 / 60.0,
            None if self.still => 1.0, // only the clock
            None => TURN_S,
            Some((_, at)) if now < at + r.hold() => at + r.hold() - now,
            Some(_) => 1.0 / 60.0,
        };
        self.rows.iter().map(row).min_by(f64::total_cmp)
    }
    pub(crate) fn working(&self) -> bool {
        self.rows.iter().any(|r| r.end.is_none())
    }
    /// None while there is no job. On the other side when something there is pointed at.
    pub(crate) fn place(&self, screen: Rect, pointed: &[Rect]) -> Option<Rect> {
        let size = vec2(WIDE, self.head() + self.rows.iter().map(Row::tall).sum::<f32>());
        let at = |x: f32| draw::inside(size, pos2(x, screen.min.y + 42.0), screen);
        let right = at(screen.max.x - 12.0 - WIDE);
        let left = at(screen.min.x + 12.0);
        let hides = |r: Rect| pointed.iter().any(|p| p.intersects(r.expand(9.0)));
        let turns = hides(right) || (self.left && !hides(left));
        (!self.rows.is_empty()).then_some(if turns { left } else { right })
    }
    /// Puts the panel on the screen: cards that lie there move aside; where one cannot, the panel takes
    /// the left side, away from the card's buttons.
    pub(crate) fn settle(&mut self, scene: &mut Scene, screen: Rect, now: f64) -> Option<Rect> {
        let pointed = scene.pointed(now);
        for _ in 0..2 {
            let at = self.place(screen, &pointed);
            if at == scene.panel {
                break;
            }
            scene.panel = at;
            if at.is_none_or(|r| scene.make_room(r, now, false)) {
                break;
            }
            self.left = true;
        }
        scene.panel
    }
    fn head(&self) -> f32 {
        if self.rows.len() > 1 { HEAD } else { 0.0 }
    }
    fn row(&self, at: Rect, i: usize) -> Rect {
        let above: f32 = self.rows[..i].iter().map(Row::tall).sum();
        let size = vec2(at.width(), self.rows[i].tall() - CELL);
        Rect::from_min_size(at.min + vec2(0.0, self.head() + above), size)
    }
    /// A click at `p` on the panel at `at`: what to tell the others.
    pub(crate) fn press(&mut self, at: Rect, p: Pos2, now: f64) -> Option<Event> {
        let hit = |i: &usize| self.rows[*i].button(self.row(at, *i), now).is_some_and(|b| b.0.contains(p));
        let i = (0..self.rows.len()).find(hit)?;
        let row = &mut self.rows[i];
        if let Some((_, ended)) = &mut row.end {
            *ended = ended.min(now - OPEN_S); // it was looked at: the row goes
            return Some(Event::ShowContent { title: row.title.clone(), text: row.step.clone() });
        }
        if now >= row.pressed + SURE_S {
            row.pressed = now;
        } else if now >= row.pressed + TWICE_S {
            row.stopping = true;
            return Some(Event::StopJob { id: row.id });
        }
        None
    }
    /// The middle of the button of the first job.
    pub(crate) fn button(&self, at: Rect, now: f64) -> Option<Pos2> {
        self.rows.first()?.button(self.row(at, 0), now).map(|b| b.0.center())
    }
    pub(crate) fn paint(&self, now: f64, at: Rect, measure: Measure) -> Vec<Prim> {
        let mut ink = Ink { out: vec![], left: 1.0 };
        if self.rows.len() > 1 {
            let r = Rect::from_min_size(at.min, vec2(at.width(), HEAD));
            plate(&mut ink, r.shrink2(vec2(CELL, 0.0)), None);
            let running = self.rows.iter().filter(|r| r.end.is_none()).count();
            let words = if running > 0 { format!("{running} working") } else { "Finished".into() };
            ink.text(r.min + vec2(15.0, 4.5), words, 12.0, theme::TEXT_MED, false);
        }
        for (i, row) in self.rows.iter().enumerate() {
            let r = self.row(at, i);
            let gone = row.end.map_or(0.0, |e| part(now - e.1 - row.hold(), FADE_S));
            ink.left = if self.still { 1.0 } else { part(now - row.born, FADE_S).min(1.0 - gone) };
            plate(&mut ink, r.shrink(CELL), None);
            sign(
                &mut ink,
                r.min + vec2(21.0, 19.0),
                row.end.map(|e| e.0),
                if self.still { 0.0 } else { now },
            );
            let secs = (row.end.map_or(now, |e| e.1) - row.born).max(0.0) as u64;
            let clock = format!("{}:{:02}", secs / 60, secs % 60);
            let x = r.max.x - 15.0 - measure(&clock, 12.0, false);
            ink.text(pos2(x, r.min.y + 10.0), clock, 12.0, theme::TEXT_MED, false);
            // Wide letters: a text ends where the next thing begins.
            let line = |ink: &mut Ink, room: Rect, text: &str, colour, bold| {
                let fits = (room.width() / measure("x", 12.0, bold)) as usize;
                let mut words = Ink { out: vec![], left: ink.left };
                words.text(room.min, plain_line(text, fits), 12.0, colour, bold);
                ink.out.push(Prim::Clip { rect: room, of: words.out });
            };
            let room = Rect::from_min_max(r.min + vec2(36.0, 10.0), pos2(x - 9.0, r.min.y + 28.0));
            line(&mut ink, room, &row.title, theme::TEXT_BRIGHT, true);

            let (step, colour) = match row.end {
                Some(_) if row.opens() => (row.step.as_str(), theme::TEXT_BRIGHT),
                Some((JobEnd::Done, _)) => ("Done", theme::TEXT_BRIGHT),
                Some((JobEnd::Asks, _)) => ("Needs your answer", theme::TEXT_BRIGHT),
                Some((JobEnd::Stopped, _)) => ("Stopped", theme::TEXT_BRIGHT),
                Some((JobEnd::Failed, _)) => ("Did not finish", theme::TEXT_BRIGHT),
                None if row.stopping => ("Stopping after this step", theme::TEXT),
                None => (row.step.as_str(), theme::TEXT),
            };
            let button = row.button(r, now);
            let end = button.map_or(r.max.x - 15.0, |b| b.0.min.x - 9.0);
            let room = Rect::from_min_max(r.min + vec2(15.0, 32.0), pos2(end, r.min.y + ROW - CELL - 6.0));
            line(&mut ink, room, step, colour, false);
            if let Some((b, word)) = button {
                ink.slab(b, ink.left, true);
                let at = b.center() - vec2(measure(word, 12.0, true) / 2.0, 7.5);
                ink.text(at, word.into(), 12.0, theme::DARK, true);
            }
            if !row.model.is_empty() {
                let top = r.min + vec2(15.0, ROW - CELL);
                let room = Rect::from_min_max(top, pos2(r.max.x - 15.0, top.y + PART));
                line(&mut ink, room, &format!("Model: {}", row.model), theme::TEXT_MED, false);
            }
            for (n, (title, part)) in (row.above()..).zip(&row.parts) {
                let top = r.min.y + ROW - CELL + n as f32 * PART;
                let turn = if self.still { 0.0 } else { now };
                part_sign(&mut ink, pos2(r.min.x + 21.0, top + 7.0), *part, row.end.is_some(), turn);
                let room = Rect::from_min_max(pos2(r.min.x + 36.0, top), pos2(r.max.x - 15.0, top + PART));
                line(&mut ink, room, title, theme::TEXT, false);
            }
        }
        ink.out
    }
}
