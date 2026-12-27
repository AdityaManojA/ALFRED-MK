//! The capsule at the notch: where it goes, what it says and what the mouse does to it. Pure.
use alfred_core::bus::{Event, Link, Role, State};
use alfred_core::job::{JobEnd, Part};
use alfred_core::marks::{MarkOp, plain_line};
use alfred_ui_kit::theme;
use egui::{Color32, Pos2, Rect, Vec2, pos2, vec2};

use super::draw::{self, CELL, LIT, Prim};
use super::orb::{doing, meter, part_sign, sign};
use super::scene::{Ink, THROUGH_S, wrap};
use super::sheets::Measure;
use crate::window::{View, status_word};

const FRAME_S: f64 = 1.0 / 60.0;
/// It grows and shrinks this fast.
const EASE_S: f64 = 0.06;
/// A pointer on its way to something else does not open it, and one that slips off does not close it.
const DWELL_S: f64 = 0.15;
const LEAVE_S: f64 = 0.35;
/// Stop of a job has to be pressed again within this time, but a double click is one press: as in its panel.
const SURE_S: f64 = 4.0;
const TWICE_S: f64 = 0.3;
const SIZE: f32 = 12.0;
/// The line and the drop-down.
const WIDEST: f32 = 420.0;
/// Its line during a game.
const ASIDE: f32 = 300.0;
const LINE_H: f32 = 26.0;
const OPEN: Vec2 = vec2(318.0, 116.0);
/// One part of a divided job in it.
const PART: f32 = 18.0;
const PAD: f32 = 15.0;
/// The most characters of the line.
const LINE: usize = 80;

/// One line that ends with "…" where the room ends, also in wide letters.
fn fit(text: &str, room: f32, measure: Measure) -> String {
    let text = plain_line(text, 120);
    if measure(&text, SIZE, false) <= room {
        return text;
    }
    let cut = |i: usize| format!("{}…", text[..i].trim_end());
    let ends: Vec<usize> = text.char_indices().map(|c| c.0).collect();
    let fits = ends.partition_point(|i| measure(&cut(*i), SIZE, false) <= room);
    cut(ends[fits.saturating_sub(1)])
}
fn answering(state: State) -> bool {
    matches!(state, State::Thinking | State::Speaking)
}

/// A display, in points of the desktop.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Display {
    pub(crate) frame: Rect,
    /// The height of its menu bar; 0 while it hides.
    pub(crate) menu: f32,
    pub(crate) notch: Option<Rect>,
    pub(crate) built_in: bool,
}
/// The gap between the two parts of the menu bar, as high as the area that is not safe.
pub(crate) fn gap(frame: Rect, safe_top: f32, left: Rect, right: Rect) -> Option<Rect> {
    let r = Rect::from_min_max(pos2(left.max.x, frame.min.y), pos2(right.min.x, frame.min.y + safe_top));
    (left.is_positive() && right.is_positive() && r.is_positive()).then_some(r)
}
/// The display with a notch, else the built-in one, else the main one (the lid is closed).
pub(crate) fn home(all: &[Display]) -> Option<Display> {
    let found = all.iter().find(|d| d.notch.is_some()).or_else(|| all.iter().find(|d| d.built_in));
    found.or(all.first()).copied()
}
/// Where a capsule of `size` hangs: from the notch and never narrower than it, so the menus beside it stay
/// free; else just under the menu bar.
pub(crate) fn place(on: &Display, size: Vec2) -> Rect {
    let (mid, top, least) = match on.notch {
        Some(n) => (n.center().x, n.max.y, n.width()),
        None => (on.frame.center().x, on.frame.min.y + on.menu + 3.0, 0.0),
    };
    let size = vec2(size.x.max(least).round(), size.y.round());
    Rect::from_min_size(pos2((mid - size.x / 2.0).round(), top), size)
}

/// Where it is while it shows a line, at its widest: no card goes there.
pub(crate) fn widest(on: &Display) -> Rect {
    place(on, vec2(WIDEST, LINE_H))
}

struct Job {
    id: u64,
    title: String,
    /// Only a job of many steps has one, and can be stopped.
    step: Option<String>,
    parts: Vec<(String, Part)>,
    /// Stop was confirmed; it ends as soon as the step it is in lets it.
    stopping: bool,
}
#[derive(Debug, Clone, Copy, PartialEq)]
enum Sign {
    Dot(Color32),
    Dash,
    Meter,
    Dots,
    Spins,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Key {
    Stop,
    Mute,
    Open,
}
/// What the panel shows. The body is black, the keys lie on it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Look {
    pub(crate) body: Rect,
    /// It hangs from the notch: no round corners at the top.
    pub(crate) hangs: bool,
    pub(crate) keys: Vec<(Rect, Color32)>,
    pub(crate) prims: Vec<Prim>,
}
pub(crate) struct Capsule {
    view: View,
    jobs: Vec<Job>,
    /// (text, until)
    line: Option<(String, f64)>,
    /// The reply it showed in this turn: the complete text can come twice.
    told: String,
    /// A reply came in part; its complete text is still to come.
    partial: bool,
    /// The user stopped the reply or talked over it: its complete text is not news.
    cut: bool,
    /// Why he is offline, once it was said: every attempt to connect fails with it again.
    offline: Option<String>,
    /// Reduce Motion.
    pub(crate) still: bool,
    /// A game fills a display: it goes to the corner, stays shut and takes no clicks.
    pub(crate) game: bool,
    pub(crate) open: bool,
    /// The pointer is on it (or not), since when.
    over: (bool, f64),
    /// Stop was pressed once for this job.
    pressed: Option<(u64, f64)>,
    /// Until then clicks go through: ALFRED himself clicks.
    through: f64,
    /// That click moves the pointer, and where it leaves it the capsule does not open.
    own: bool,
    parked: Option<Pos2>,
    size: Vec2,
    looked: f64,
}
impl Capsule {
    pub(crate) fn new() -> Self {
        Self {
            view: View::new(String::new()),
            jobs: vec![],
            line: None,
            told: String::new(),
            partial: false,
            cut: false,
            offline: None,
            still: false,
            game: false,
            open: false,
            over: (false, f64::NEG_INFINITY),
            pressed: None,
            through: f64::NEG_INFINITY,
            own: false,
            parked: None,
            size: Vec2::ZERO,
            looked: 0.0,
        }
    }
    pub(crate) fn event(&mut self, event: &Event, now: f64) {
        let (muted, was) = (self.view.is_muted(), self.view.state);
        self.view.apply(event);
        match event {
            Event::Transcript { role: Role::Alfred, is_final: false, .. } => {
                (self.partial, self.cut) = (true, false);
            }
            Event::Transcript { role: Role::Alfred, text, .. } => {
                self.partial = false;
                if !self.cut && *text != self.told {
                    self.told.clone_from(text);
                    self.say(text, now);
                }
            }
            Event::Transcript { role: Role::User, .. } => {
                // Typed words cut a reply off too, and its text comes just before them.
                let old = plain_line(&std::mem::take(&mut self.told), LINE);
                self.line.take_if(|l| l.0 == old);
            }
            Event::StateChanged { state } => match (answering(was), answering(*state)) {
                (false, true) => {
                    self.told.clear();
                    self.cut = false;
                }
                // A reply that ends by itself is complete before the state changes.
                (true, false) if *state != State::Muted => self.cut |= self.partial,
                _ => {}
            },
            Event::ChatCleared => self.told.clear(),
            Event::LinkStatus { link: Link::Online, .. } => self.offline = None,
            Event::LinkStatus { link: Link::Offline, detail, .. }
                if self.offline.as_ref() != Some(detail) =>
            {
                self.offline = Some(detail.clone());
                self.say(&self.view.link.clone(), now);
            }
            Event::Toast { text, .. } => self.say(text, now),
            Event::Interrupt => (self.line, self.cut) = (None, true),
            Event::Marks { op: MarkOp::Through } => {
                (self.through, self.own, self.open) = (now + THROUGH_S, true, false);
            }
            Event::Job { id, name, title, step, end } => self.job(*id, (name, title), step, *end, now),
            Event::JobParts { id, parts } => {
                self.jobs.iter_mut().filter(|j| j.id == *id).for_each(|j| j.parts.clone_from(parts));
            }
            _ => {}
        }
        if self.view.is_muted() != muted {
            self.say(if muted { "Mic on" } else { "Muted" }, now);
        }
    }
    fn job(
        &mut self,
        id: u64,
        (name, title): (&str, &str),
        step: &Option<String>,
        end: Option<JobEnd>,
        now: f64,
    ) {
        let known = self.jobs.iter().position(|j| j.id == id);
        match (known, end) {
            (Some(i), Some(end)) => {
                self.pressed.take_if(|p| p.0 == id);
                if self.jobs.remove(i).step.is_some() {
                    let word = match end {
                        JobEnd::Done => "Done",
                        JobEnd::Asks => "Needs your answer",
                        JobEnd::Stopped => "Stopped",
                        JobEnd::Failed => "Did not finish",
                    };
                    self.say(step.as_deref().filter(|s| !s.is_empty()).unwrap_or(word), now);
                }
            }
            (Some(i), None) => {
                if step.is_some() {
                    self.jobs[i].step.clone_from(step);
                }
            }
            (None, None) => {
                let label = doing(name).map(|(verb, thing)| format!("{verb} {thing}"));
                let title = if title.is_empty() { label.unwrap_or("Working".into()) } else { title.into() };
                if step.is_some() {
                    self.say(&title, now);
                }
                self.jobs.push(Job { id, title, step: step.clone(), parts: vec![], stopping: false });
            }
            (None, Some(_)) => {}
        }
    }
    /// It widens for one line, as long as it takes to read what fits.
    fn say(&mut self, text: &str, now: f64) {
        let text = plain_line(text, LINE);
        let stays = (text.chars().count() as f64 * 0.06).clamp(2.0, 5.0);
        self.line = (!text.is_empty()).then_some((text, now + stays));
    }
    /// The newest job that can be stopped, else the newest tool.
    fn current(&self) -> Option<&Job> {
        self.jobs.iter().rev().find(|j| j.step.is_some()).or(self.jobs.last())
    }
    fn parts(&self) -> &[(String, Part)] {
        self.current().map_or(&[], |j| &j.parts)
    }
    pub(crate) fn speaks(&self) -> bool {
        self.view.state == State::Speaking
    }
    fn sign(&self) -> Sign {
        match self.view.state {
            State::Speaking => Sign::Meter,
            _ if !self.jobs.is_empty() => Sign::Spins,
            _ if self.view.is_muted() => Sign::Dash,
            State::Listening => Sign::Meter,
            State::Thinking => Sign::Dots,
            State::Idle => Sign::Dot(theme::PRI_DIM),
            _ => Sign::Dot(theme::BORDER_B),
        }
    }
    fn word(&self) -> &'static str {
        if self.jobs.is_empty() || self.speaks() {
            status_word(self.view.state, self.view.muted)
        } else {
            "Working"
        }
    }

    /// Whether clicks go through it now.
    pub(crate) fn lets_through(&self, now: f64) -> bool {
        now < self.through
    }
    /// The pointer is at `at`; `on`: that is on the capsule.
    pub(crate) fn hover(&mut self, on: bool, at: Pos2, now: f64) {
        if self.own {
            // The first look after that second still counts.
            (self.parked, self.own) = (Some(at), self.lets_through(now));
        }
        let rests = on && self.parked == Some(at);
        if rests || self.over.0 != on {
            self.over = (on, if rests { f64::INFINITY } else { now });
        }
    }
    fn wants_open(&self) -> Vec2 {
        OPEN + vec2(0.0, self.parts().len() as f32 * PART)
    }
    fn most(&self) -> f32 {
        if self.game { ASIDE } else { WIDEST }
    }
    /// Its place on this display.
    fn at(&self, on: &Display, size: Vec2) -> Rect {
        if self.game {
            Rect::from_min_size(on.frame.min + vec2(12.0, 3.0), size.round())
        } else {
            place(on, size)
        }
    }
    fn wants(&self, hangs: bool, measure: Measure) -> Vec2 {
        if self.open {
            return self.wants_open();
        }
        if let Some((text, _)) = &self.line {
            return vec2((measure(text, SIZE, false) + 3.0 * PAD).min(self.most()), LINE_H);
        }
        match self.sign() {
            Sign::Dot(_) | Sign::Dash => vec2(42.0, if hangs { 9.0 } else { 12.0 }),
            _ => vec2(96.0, 18.0),
        }
    }
    /// Goes on to `now`: its place, and the seconds until it changes by itself.
    pub(crate) fn step(&mut self, now: f64, on: &Display, measure: Measure) -> (Rect, Option<f64>) {
        self.line.take_if(|l| now >= l.1);
        self.pressed.take_if(|p| now >= p.1 + SURE_S);
        let (over, since) = self.over;
        match (self.open, over) {
            (false, true) => self.open = now >= since + DWELL_S && !self.lets_through(now),
            (true, false) => self.open = now < since + LEAVE_S,
            _ => {}
        }
        self.open &= !self.game;
        let to = self.at(on, self.wants(on.notch.is_some() && !self.game, measure)).size();
        let dt = (now - self.looked).clamp(0.001, 0.05);
        self.looked = now;
        let way = to - self.size;
        let rests = self.still || self.size == Vec2::ZERO || way.length() < 0.5;
        self.size = if rests { to } else { self.size + way * (1.0 - (-dt / EASE_S).exp()) as f32 };

        let sign = match self.sign() {
            _ if !rests => Some(FRAME_S),
            Sign::Meter => Some(2.0 * FRAME_S),
            Sign::Dots if !self.still => Some(1.0 / 6.0),
            Sign::Spins if !self.still => Some(1.0 / 8.0),
            _ => None,
        };
        let due = [
            self.line.as_ref().map(|l| l.1),
            self.pressed.map(|p| p.1 + SURE_S),
            (over && !self.open).then_some(since + DWELL_S),
            (!over && self.open).then_some(since + LEAVE_S),
            Some(self.through),
        ];
        let due = due.into_iter().flatten().filter(|t| t.is_finite() && *t > now).map(|t| t - now);
        (self.at(on, self.size), due.chain(sign).min_by(f64::total_cmp))
    }

    /// The job that Stop is for; None: it is for the reply.
    fn stoppable(&self) -> Option<&Job> {
        self.current().filter(|j| j.step.is_some() && !self.speaks())
    }
    /// Not twice for one job. While the mic is muted nobody says whether he speaks, so it stays.
    fn stops(&self) -> bool {
        self.view.is_muted() || self.stoppable().is_none_or(|j| !j.stopping)
    }
    /// The three keys of the drop-down.
    pub(crate) fn keys(&self, body: Rect) -> [(Key, Rect, &'static str); 3] {
        let asks = self.pressed.is_some_and(|p| self.stoppable().is_some_and(|j| j.id == p.0));
        let stop = if asks { "Sure?" } else { "Stop" };
        let mute = if self.view.is_muted() { "Unmute mic" } else { "Mute mic" };
        let (wide, top) = ((OPEN.x - 2.0 * PAD - 12.0) / 3.0, body.min.y + self.wants_open().y - 36.0);
        let left = body.center().x - OPEN.x / 2.0 + PAD;
        let mut i = -1.0;
        [(Key::Stop, stop), (Key::Mute, mute), (Key::Open, "Open ALFRED")].map(|(key, word)| {
            i += 1.0;
            (key, Rect::from_min_size(pos2(left + i * (wide + 6.0), top), vec2(wide, 24.0)), word)
        })
    }
    /// A click at `p`: what to tell the others.
    pub(crate) fn press(&mut self, p: Pos2, body: Rect, now: f64) -> Option<Event> {
        if !self.open {
            (self.open, self.over) = (true, (true, now));
            return None;
        }
        let (key, ..) = self.keys(body).into_iter().find(|k| k.1.contains(p))?;
        match key {
            Key::Mute => Some(Event::SetMuted { muted: !self.view.is_muted() }),
            Key::Open => {
                self.open = false;
                self.over = (true, f64::INFINITY); // it opens again after the pointer was away
                Some(Event::ShowWindow)
            }
            Key::Stop => {
                // As in the window: harmless when there is nothing to stop.
                let Some(id) = self.stoppable().filter(|j| !j.stopping).map(|j| j.id) else {
                    return self.stops().then_some(Event::Interrupt);
                };
                match self.pressed {
                    Some((of, at)) if of == id => {
                        if now < at + TWICE_S {
                            return None;
                        }
                        self.pressed = None;
                        self.jobs.iter_mut().filter(|j| j.id == id).for_each(|j| j.stopping = true);
                        Some(Event::StopJob { id })
                    }
                    _ => {
                        self.pressed = Some((id, now));
                        None
                    }
                }
            }
        }
    }

    /// `levels`: of the voice that is heard, oldest first.
    pub(crate) fn paint(
        &self,
        now: f64,
        (body, hangs): (Rect, bool),
        pointer: Pos2,
        levels: &[f32],
        measure: Measure,
    ) -> Look {
        let mut ink = Ink { out: vec![], left: 1.0 };
        let (mid, top) = (body.center().x, body.min.y);
        let mut keys = vec![];
        if self.open {
            let left = mid - OPEN.x / 2.0 + PAD;
            let wide = OPEN.x - 2.0 * PAD;
            ink.text(pos2(left, top + 9.0), self.word().into(), SIZE, theme::TEXT_BRIGHT, true);
            let half = if self.sign() == Sign::Meter { 36.0 } else { 9.0 };
            self.draw_sign(&mut ink, pos2(left + wide - half, top + 17.0), now, levels);
            let fits = (wide / measure("x", SIZE, false)) as usize;
            let (first, second) = match self.current() {
                Some(j) if j.stopping => (j.title.clone(), "Stopping after this step".into()),
                Some(j) => (j.title.clone(), j.step.clone().unwrap_or_default()),
                None => {
                    let said = plain_line(&self.view.caption, 2 * fits - 6);
                    let mut lines = wrap(&said, wide, &|t| measure(t, SIZE, false)).into_iter();
                    (lines.next().unwrap_or_default(), lines.collect::<Vec<_>>().join(" "))
                }
            };
            ink.text(pos2(left, top + 34.0), fit(&first, wide, measure), SIZE, theme::TEXT, false);
            let colour = if self.jobs.is_empty() { theme::TEXT } else { theme::TEXT_MED };
            ink.text(pos2(left, top + 52.0), fit(&second, wide, measure), SIZE, colour, false);
            for (n, (title, part)) in self.parts().iter().enumerate() {
                let y = top + 72.0 + n as f32 * PART;
                part_sign(
                    &mut ink,
                    pos2(left + 6.0, y + 7.0),
                    *part,
                    false,
                    if self.still { 0.0 } else { now },
                );
                let room = wide - 21.0;
                ink.text(pos2(left + 21.0, y), fit(title, room, measure), SIZE, theme::TEXT, false);
            }
            for (key, r, word) in self.keys(body) {
                let on = key != Key::Stop || self.stops();
                let lit = on && r.contains(pointer);
                keys.push((r, if lit { theme::BORDER_A } else { theme::PRI_GHO }));
                let at = r.center() - vec2(measure(word, SIZE, false) / 2.0, 7.5);
                ink.text(at, word.into(), SIZE, if on { theme::TEXT } else { theme::MUTED }, false);
            }
        } else if let Some((text, _)) = &self.line {
            let wide = (measure(text, SIZE, false) + 3.0 * PAD).min(self.most());
            let left = mid - wide / 2.0;
            let sign = if self.sign() == Sign::Meter { Sign::Dot(theme::WHITE) } else { self.sign() };
            self.draw(&mut ink, sign, pos2(left + 15.0, top + LINE_H / 2.0), now, levels);
            let at = pos2(left + 27.0, top + 5.0);
            ink.text(at, fit(text, wide - 2.5 * PAD, measure), SIZE, theme::TEXT_BRIGHT, false);
        } else {
            self.draw_sign(&mut ink, body.center(), now, levels);
        }
        Look { body, hangs, keys, prims: ink.out }
    }
    fn draw_sign(&self, ink: &mut Ink, at: Pos2, now: f64, levels: &[f32]) {
        self.draw(ink, self.sign(), at, now, levels);
    }
    fn draw(&self, ink: &mut Ink, what: Sign, at: Pos2, now: f64, levels: &[f32]) {
        // The whole cells nearest to a box of this many around `at`: the notch must not hide a row.
        let near = |w: f32, h: f32| {
            let p = (at.to_vec2() / CELL - vec2(w, h) / 2.0).round();
            (p.x as i32, p.y as i32)
        };
        let square = |x: i32, y: i32| vec![(x, y), (x + 1, y), (x, y + 1), (x + 1, y + 1)];
        let now = if self.still { 0.0 } else { now };
        match what {
            Sign::Dot(colour) => {
                let (x, y) = near(2.0, 2.0);
                ink.cells(square(x, y), LIT, colour, false);
            }
            Sign::Dash => {
                let (x, y) = near(5.0, 1.0);
                ink.cells((0..5).map(|i| (x + i, y)).collect(), LIT, theme::MUTED_C, false);
            }
            Sign::Spins => sign(ink, at, None, now),
            Sign::Meter => meter(ink, draw::centre(near(23.0, 4.0)), levels), // 12 bars
            Sign::Dots => {
                let ((x, y), on) = (near(8.0, 2.0), (now * 3.0).rem_euclid(3.0) as i32);
                for i in 0..3 {
                    let colour = if i == on { theme::WHITE } else { theme::PRI_DIM };
                    ink.cells(square(x + 3 * i, y), LIT, colour, false);
                }
            }
        }
    }
}
