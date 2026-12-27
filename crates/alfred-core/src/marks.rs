//! What Alfred points at on the screen, over all apps: only what is said, no drawing.
use std::cell::Cell;

use crate::bus::{Event, EventKind};
use crate::job::{JobEnd, Working};
use crate::text::elide;
use crate::tool::Cancel;
use crate::{Core, Res, ToolCtx, bail};

/// Seconds between showing a mark and acting: the crosshair arrives, the ring closes and its name
/// is there to read (the times are in alfred-ui's marks/scene.rs).
const LEAD_S: f64 = 0.95;
/// The screen needs this long at most to let a click through the cards.
const PART_S: f64 = 0.15;
/// The longest caption.
const CAPTION: usize = 80;

/// Points on the desktop: origin at the top left of the main display, y down. The space
/// Accessibility, CGEvent and AppleScript use; a display to the left or above has negative values.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}
impl Area {
    /// Around one point, for the crosshair.
    pub fn point(x: i32, y: i32) -> Self {
        Self { x: x as f32 - 1.0, y: y as f32 - 1.0, w: 2.0, h: 2.0 }
    }
    pub fn is_empty(&self) -> bool {
        !(self.w > 0.0 && self.h > 0.0)
    }
}

/// A control that was found on the screen.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Spot {
    pub name: String,
    /// In words: "button", "pop up button".
    pub kind: String,
    /// Empty when the place is not certain.
    pub at: Area,
    /// "File > Export…" when only the menu it is in can be seen; `at` is then that menu's title.
    pub via: String,
    /// Who found it: "accessibility" or "page".
    pub from: &'static str,
    /// Of several things that are one place: how many of them can be seen.
    pub parts: usize,
}

/// One piece of text or one control of a window or a page, with what tells its meaning. Lengths are in
/// the space of whoever read it: only the driver turns them into places on the screen.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Bit {
    /// Never what the user typed.
    pub text: String,
    /// In words: "button", "column header", "text".
    pub kind: String,
    /// Where it is when that is not the main content: "side panel", "navigation", "toolbar".
    pub part: String,
    pub control: bool,
    /// Not scrolled out of view, and as far as is known not covered.
    pub seen: bool,
    pub at: Area,
    /// The table cell around it; empty outside tables.
    pub cell: Area,
}

/// The part of `screen` that a line drawn by hand is about. A flat line is an underline: what it marks
/// is above it. None for a click or a twitch.
pub fn drawn(line: &[(f32, f32)], screen: Area) -> Option<Area> {
    let (mut x0, mut y0) = line.first().copied()?;
    let (mut x1, mut y1) = (x0, y0);
    for (x, y) in line {
        (x0, y0, x1, y1) = (x0.min(*x), y0.min(*y), x1.max(*x), y1.max(*y));
    }
    let (w, mut h) = (x1 - x0, y1 - y0);
    if w.max(h) < 12.0 {
        return None;
    }
    if h < 14.0f32.max(w * 0.15) {
        y0 -= 40.0;
        h += 40.0;
    }
    // Room around it, and never a sliver.
    let (more_x, more_y) = (12.0f32.max((80.0 - w) / 2.0), 12.0f32.max((40.0 - h) / 2.0));
    let (left, top) = ((x0 - more_x).max(screen.x), (y0 - more_y).max(screen.y));
    let (right, bottom) = ((x1 + more_x).min(screen.x + screen.w), (y1 + more_y).min(screen.y + screen.h));
    Some(Area { x: left, y: top, w: right - left, h: bottom - top }).filter(|a| !a.is_empty())
}

#[derive(Debug, Clone, PartialEq)]
pub enum Mark {
    /// Only the crosshair, for a bare click point.
    Target {
        to: Area,
    },
    Ring {
        at: Area,
        tag: String,
    },
    /// The pointer rests here: a dotted ring, and the crosshair stays.
    Hover {
        at: Area,
        tag: String,
    },
    Frame {
        at: Area,
        tag: String,
    },
    Underline {
        at: Area,
    },
    /// Everything else on that display goes dim.
    Spotlight {
        at: Area,
    },
    Highlight {
        at: Area,
    },
    Number {
        at: Area,
        n: u8,
    },
    /// Comes from the side where the display has more room.
    Arrow {
        at: Area,
    },
    Caption {
        text: String,
    },
    /// The user's words while they speak; `done` once the sentence is complete.
    Heard {
        text: String,
        done: bool,
    },
    /// `title` is the heading, `lines` are the bullets.
    Card {
        title: String,
        lines: Vec<String>,
        beside: Option<Area>,
    },
    /// A card with something other than bullets.
    Board {
        title: String,
        body: Body,
        beside: Option<Area>,
    },
}

/// What a card shows under its heading.
#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    Points(Vec<String>),
    Flow {
        nodes: Vec<Node>,
        edges: Vec<Edge>,
    },
    Sources(Vec<Source>),
    /// Bars, or one line through the points.
    Chart {
        line: bool,
        points: Vec<(String, f64)>,
    },
    /// (when, what)
    Timeline(Vec<(String, String)>),
    /// (what, done)
    Checklist(Vec<(String, bool)>),
    /// It turns. Every point is within 1 of the origin, y up; a line joins two of them, as 1 to 3 bonds.
    Model {
        points: Vec<[f32; 3]>,
        /// The elements of a molecule, one for each point; none for a wire model.
        names: Vec<String>,
        lines: Vec<(usize, usize, u8)>,
    },
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Node {
    pub text: String,
    /// Drawn as a diamond.
    pub decision: bool,
}
/// An arrow between two nodes, by their index.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Edge {
    pub from: usize,
    pub to: usize,
    pub label: String,
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Source {
    pub title: String,
    /// The host of `url`, shown under the title.
    pub site: String,
    /// http or https; a click opens it.
    pub url: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MarkOp {
    /// The same id replaces. Ids are "group/part": "task/ring", "show/1".
    Put { id: String, mark: Mark, secs: f32 },
    /// Everything whose id starts with this; "" is everything.
    Clear { group: String },
    /// Moves the highlight of the diagram `id` to these nodes.
    Step { id: String, nodes: Vec<usize> },
    /// For a moment the cards let clicks through: ALFRED is about to make one.
    Through,
    /// The screen says that the card `id` is no longer there: closed, cleared or expired.
    Gone { id: String },
}

/// One harmless line for the screen. Names come from pages and apps: control characters and the
/// invisible ones that reorder or hide text go, and it is never longer than `max`.
pub fn plain_line(text: &str, max: usize) -> String {
    let hidden = |c: char| matches!(c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}');
    let text: String =
        text.chars().filter(|c| !hidden(*c)).map(|c| if c.is_control() { ' ' } else { c }).collect();
    elide(&text, max)
}
pub fn caption(text: &str) -> Mark {
    Mark::Caption { text: plain_line(text, CAPTION) }
}

/// How well a label fits the words someone said: 0 the whole label, 1 whole words in it. Case, "…"
/// and punctuation around a word do not count, nor the # of "#1042"; part of a word never fits.
pub fn rank(label: &str, words: &str) -> Option<u8> {
    let bare = |s: &str| -> Vec<String> {
        let around = |c: char| c.is_whitespace() || ",.;:()[]\"'…!?“”‘’".contains(c);
        s.split_whitespace()
            .map(|w| w.trim_matches(around).trim_start_matches('#').to_lowercase())
            .filter(|w| !w.is_empty())
            .collect()
    };
    let (label, words) = (bare(label), bare(words));
    match () {
        _ if words.is_empty() => None,
        _ if label == words => Some(0),
        _ => label.windows(words.len()).any(|w| w == words).then_some(1),
    }
}

/// Whether marks may be drawn: the setting is on and something draws them.
pub fn enabled(ctx: &ToolCtx) -> bool {
    shown(&ctx.core)
}
fn shown(core: &Core) -> bool {
    core.config.flag("screen_marks") && core.bus.has_subscribers(EventKind::Marks)
}
/// Call it right before a click or a turn of the wheel of ALFRED's own: a card may lie over that place,
/// and would take it.
pub fn let_through(core: &Core) {
    // The capsule at the notch takes clicks too, also without the marks.
    let capsule = core.config.flag("notch_capsule") && core.bus.has_subscribers(EventKind::Marks);
    if shown(core) || capsule {
        core.bus.publish(Event::Marks { op: MarkOp::Through });
        core.clock.wait(PART_S, &Cancel::default());
    }
}
pub fn put(ctx: &ToolCtx, id: &str, mark: Mark, secs: f32) {
    ctx.core.bus.publish(Event::Marks { op: MarkOp::Put { id: id.into(), mark, secs } });
}
pub fn clear(ctx: &ToolCtx, group: &str) {
    ctx.core.bus.publish(Event::Marks { op: MarkOp::Clear { group: group.into() } });
}

/// The marks of one job that clicks and types. Dropping it clears them, on every way out.
pub struct Pointing<'a> {
    ctx: &'a ToolCtx,
    used: Cell<bool>,
    job: Option<Working<'a>>,
    end: Cell<JobEnd>,
}
impl<'a> Pointing<'a> {
    pub fn new(ctx: &'a ToolCtx) -> Self {
        Self { ctx, used: Cell::new(false), job: None, end: Cell::new(JobEnd::Failed) }
    }
    /// Of a job of many steps: its panel shows the same words.
    pub fn job(ctx: &'a ToolCtx, name: &'a str, goal: &str) -> Self {
        let (used, end) = (Cell::new(false), Cell::new(JobEnd::Failed));
        Self { ctx, used, job: Some(Working::steps(ctx, name, goal)), end }
    }
    /// How the job ended, for the one it is a part of.
    pub fn ended(&self) -> JobEnd {
        self.end.get()
    }
    pub fn ends(&self, end: JobEnd) {
        self.end.set(end);
        self.job.iter().for_each(|j| j.ends(end));
    }
    pub fn model(&self, model: &str) {
        self.job.iter().for_each(|j| j.model(model));
    }
    pub fn told(&self, answer: &Res<String>) {
        self.job.iter().for_each(|j| j.told(answer));
    }
    /// Asked at every step: the setting may change during a job.
    pub fn on(&self) -> bool {
        enabled(self.ctx)
    }
    /// Says what comes next and points at it; then waits until the eye is there. Without a mark
    /// nothing waits. An error when the job was cancelled meanwhile: the step must not happen.
    pub fn show(&self, words: &str, mark: Option<Mark>) -> Res<()> {
        if let Some(job) = &self.job {
            job.step(&plain_line(words, CAPTION)); // the capsule shows it without the marks too
        }
        if !self.on() {
            return Ok(());
        }
        self.used.set(true);
        put(self.ctx, "task/caption", caption(words), 20.0);
        let Some(mark) = mark else {
            clear(self.ctx, "task/ring");
            return Ok(());
        };
        put(self.ctx, "task/ring", mark, 3.0);
        if self.ctx.wait(LEAD_S) {
            bail!("stopped before this step");
        }
        Ok(())
    }
}
impl Drop for Pointing<'_> {
    fn drop(&mut self) {
        if self.used.get() {
            clear(self.ctx, "task/");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_words_fit_a_label() {
        for (label, words, want) in [
            ("Save", "save", Some(0)),
            ("Export…", "export", Some(0)),
            ("Name:", "Name", Some(0)),
            ("Save changes", "save", Some(1)),
            ("Don't Save, please", "save", Some(1)),
            ("Order #1042", "1042", Some(1)),
            ("#1042", "#1042", Some(0)),
            ("#", "#", None),
            ("Saved", "save", None),
            ("clip:speed.mp4", "speed", None),
            ("New Note", "note new", None),
            ("Anything", " … ", None),
            ("", "x", None),
        ] {
            assert_eq!(rank(label, words), want, "{label:?} {words:?}");
        }
    }

    #[test]
    fn a_drawn_line_becomes_the_place_it_is_about() {
        let screen = Area { x: 0.0, y: 0.0, w: 1000.0, h: 800.0 };
        let area = |x, y, w, h| Some(Area { x, y, w, h });
        let circle = [(200.0, 100.0), (300.0, 150.0), (200.0, 200.0), (100.0, 150.0), (195.0, 101.0)];
        assert_eq!(drawn(&circle, screen), area(88.0, 88.0, 224.0, 124.0));
        let underline = [(100.0, 300.0), (200.0, 304.0), (400.0, 300.0)];
        assert_eq!(drawn(&underline, screen), area(88.0, 248.0, 324.0, 68.0), "what is above the line");
        let beside = [(500.0, 100.0), (502.0, 300.0)];
        assert_eq!(drawn(&beside, screen), area(461.0, 88.0, 80.0, 224.0), "not a sliver");
        let corner = [(-20.0, -20.0), (50.0, 60.0)];
        assert_eq!(drawn(&corner, screen), area(0.0, 0.0, 62.0, 72.0), "cut at the edge");
        assert_eq!(drawn(&[(5.0, 5.0), (9.0, 8.0)], screen), None);
        assert_eq!(drawn(&[], screen), None);
        assert_eq!(drawn(&[(2000.0, 10.0), (2100.0, 90.0)], screen), None, "on another display");
    }

    #[test]
    fn text_of_others_becomes_one_short_plain_line() {
        assert_eq!(plain_line("a\n\u{1b}[31mb\u{202e}c\u{200b}", 80), "a [31mbc");
        let Mark::Caption { text } = caption(&"é".repeat(5000)) else { unreachable!() };
        assert_eq!(text.chars().count(), 80);
    }
}
