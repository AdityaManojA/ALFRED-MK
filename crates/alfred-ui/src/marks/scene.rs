//! Which marks are up, for how long, and what they look like at one moment. Pure.
use alfred_core::bus::{Event, Role, State};
use alfred_core::marks::{Area, Mark, MarkOp};
use alfred_core::text::elide;
use alfred_ui_kit::theme;
use egui::{Color32, Pos2, Rect, Vec2, pos2, vec2};

use super::draw::{self, CELL, Cell, LIT, Prim};

/// Columns of the level meter in the "heard" bubble.
pub(crate) const COLUMNS: usize = 24;
const FRAME_S: f64 = 1.0 / 60.0;
const GLIDE_S: f64 = 0.35;
/// The crosshair stays this long after it landed.
const LINGER_S: f64 = 0.4;
const FADE_S: f64 = 0.25;
const DRAW_S: f64 = 0.28;
const POP_S: f64 = 0.12;
const CARD_S: f64 = 1.2;
const CHARS_PER_S: f64 = 40.0;
/// The longest that a name, and that new words in the bubble, take to type.
const TAG_S: f64 = 0.15;
const WORDS_S: f64 = 0.6;
const LINE: f32 = 1.25;
const HEARD: &str = "heard";

struct Shown {
    id: String,
    mark: Mark,
    born: f64,
    until: f64,
    /// Of the user's words: how many characters were there at that time.
    typed: (usize, f64),
}
impl Shown {
    /// How many characters of the user's words are there now.
    fn words(&self, now: f64) -> usize {
        let Mark::Heard { text, .. } = &self.mark else { return 0 };
        let (all, (had, since)) = (text.chars().count(), self.typed);
        had.min(all) + typed(all.saturating_sub(had), now - since, WORDS_S)
    }
}
/// The one crosshair, on its way to `to` or resting there.
struct Glide {
    id: String,
    from: Pos2,
    to: Pos2,
    at: f64,
    takes: f64,
    until: f64,
    bobs: bool,
}
#[derive(Default)]
pub(crate) struct Scene {
    shown: Vec<Shown>,
    cursor: Option<Glide>,
    /// Reduce Motion: everything is complete at once.
    pub(crate) still: bool,
    /// All displays: the crosshair rests on the one its control is on.
    pub(crate) screens: Vec<Rect>,
    /// The pointer is over the card's x.
    pub(crate) hot: bool,
}
/// One display and what is true around it.
pub(crate) struct View<'a> {
    pub(crate) screen: Rect,
    /// It has the pointer: marks that belong to no place show here.
    pub(crate) active: bool,
    /// The last microphone levels, oldest first.
    pub(crate) levels: &'a [f32],
    /// Width of one line: text, size, bold.
    pub(crate) text_width: &'a dyn Fn(&str, f32, bool) -> f32,
}

fn rect(a: &Area) -> Rect {
    Rect::from_min_size(pos2(a.x, a.y), vec2(a.w, a.h))
}
/// A place that can be drawn at all: an unreadable control has no size.
fn usable(mark: &Mark) -> bool {
    let near = |v: f32| v.is_finite() && v.abs() < 1e5;
    let good = |a: &Area| [a.x, a.y, a.w, a.h].into_iter().all(near) && a.w > 0.0 && a.h > 0.0;
    match mark {
        Mark::Target { to: at }
        | Mark::Ring { at, .. }
        | Mark::Hover { at, .. }
        | Mark::Frame { at, .. }
        | Mark::Underline { at }
        | Mark::Spotlight { at }
        | Mark::Highlight { at }
        | Mark::Number { at, .. }
        | Mark::Arrow { at }
        | Mark::Card { beside: Some(at), .. } => good(at),
        Mark::Caption { .. } | Mark::Heard { .. } | Mark::Card { beside: None, .. } => true,
    }
}
/// Seconds until a mark stops moving by itself.
fn settles(mark: &Mark) -> f64 {
    match mark {
        Mark::Target { .. } => 0.0,
        Mark::Ring { tag, .. } | Mark::Hover { tag, .. } | Mark::Frame { tag, .. } => {
            DRAW_S + POP_S + if tag.is_empty() { 0.0 } else { TAG_S }
        }
        Mark::Card { .. } => FADE_S + CARD_S,
        _ => FADE_S,
    }
}
/// Later ones lie on top.
fn layer(mark: &Mark) -> u8 {
    match mark {
        Mark::Spotlight { .. } => 0,
        Mark::Highlight { .. } => 1,
        Mark::Card { .. } => 3,
        Mark::Caption { .. } | Mark::Heard { .. } => 4,
        _ => 2,
    }
}
/// These lie under menus and system windows: they are large enough to hide a question.
fn is_low(mark: &Mark) -> bool {
    matches!(mark, Mark::Card { .. } | Mark::Spotlight { .. })
}
fn part(age: f64, of: f64) -> f32 {
    (age / of).clamp(0.0, 1.0) as f32
}
/// How many of `count` characters are typed after `age`; all of them after `most` seconds.
fn typed(count: usize, age: f64, most: f64) -> usize {
    let takes = (count as f64 / CHARS_PER_S).clamp(0.01, most);
    (count as f32 * part(age, takes)).ceil() as usize
}
fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}
fn ease_in_out(t: f32) -> f32 {
    if t < 0.5 { 4.0 * t.powi(3) } else { 1.0 - (2.0 - 2.0 * t).powi(3) / 2.0 }
}
fn first(mut cells: Vec<Cell>, share: f32) -> Vec<Cell> {
    cells.truncate((cells.len() as f32 * share).ceil() as usize);
    cells
}
/// Lines no wider than `width`; a longer word is cut.
fn wrap(text: &str, width: f32, measure: &dyn Fn(&str) -> f32) -> Vec<String> {
    let mut lines = vec![];
    let mut line = String::new();
    for word in text.split_whitespace() {
        let longer = if line.is_empty() { word.to_owned() } else { format!("{line} {word}") };
        if measure(&longer) <= width {
            line = longer;
            continue;
        }
        if !line.is_empty() {
            lines.push(std::mem::take(&mut line));
        }
        for c in word.chars() {
            line.push(c);
            if measure(&line) > width && line.chars().count() > 1 {
                line.pop();
                lines.push(std::mem::replace(&mut line, c.to_string()));
            }
        }
    }
    lines.push(line);
    lines
}

/// What an event of the running app does to the marks. `heard`: that bubble is up.
/// `allowed`: the setting is on and Alfred's own window is not in front.
pub(crate) fn from_event(event: Event, heard: bool, allowed: bool) -> Option<MarkOp> {
    let clear = |group: &str| Some(MarkOp::Clear { group: group.into() });
    match event {
        Event::Marks { op } => Some(op),
        // Also for a question: a card or a dimmed screen could hide its buttons.
        Event::Interrupt | Event::ShuttingDown | Event::ConfirmRequested { .. } => clear(""),
        // Going to sleep ends the bubble only: a card is still being read.
        Event::StateChanged { state: State::Speaking | State::Sleeping } if heard => clear(HEARD),
        // A typed line only ever comes final, so it opens no bubble.
        Event::Transcript { role: Role::User, text, is_final } if heard || (allowed && !is_final) => {
            let mark = Mark::Heard { text, done: is_final };
            Some(MarkOp::Put { id: HEARD.into(), mark, secs: if is_final { 0.8 } else { 20.0 } })
        }
        _ => None,
    }
}

impl Scene {
    /// `pointer`: where the crosshair starts when none is up.
    pub(crate) fn apply(&mut self, op: MarkOp, now: f64, pointer: Pos2) {
        let (id, mark, secs) = match op {
            MarkOp::Clear { group } => return self.end(now, |id| id.starts_with(&group)),
            MarkOp::Put { id, mark, secs } => (id, tidy(mark), secs),
        };
        let start = self.cursor_at(now).unwrap_or(pointer);
        self.end(now, |other| other == id && !matches!(mark, Mark::Heard { .. }));
        if !usable(&mark) {
            return;
        }
        let secs = if secs.is_finite() { f64::from(secs.clamp(0.5, 60.0)) } else { 60.0 };
        let goal = match &mark {
            Mark::Target { to } => Some(rect(to).center()),
            Mark::Ring { at, .. } | Mark::Hover { at, .. } => Some(self.beside(rect(at))),
            _ => None,
        };
        let mut born = now;
        if let Some(to) = goal {
            let far = start.distance(to) > CELL && !self.still;
            let takes = if far { GLIDE_S } else { 0.0 };
            born += takes;
            let bobs = matches!(mark, Mark::Hover { .. });
            let stays = if bobs { secs } else { LINGER_S };
            self.cursor =
                Some(Glide { id: id.clone(), from: start, to, at: now, takes, until: born + stays, bobs });
        }
        if let Mark::Heard { .. } = mark
            && let Some(old) = self.shown.iter_mut().find(|s| s.id == id && s.until > now)
        {
            // The same bubble goes on: its words are not typed again, new ones are.
            old.typed = (old.words(now), now);
            (old.mark, old.until) = (mark, now + secs);
            return;
        }
        self.shown.push(Shown { id, mark, born, until: born + secs, typed: (0, born) });
    }
    /// Where the crosshair rests: near the control, not on its words.
    fn beside(&self, at: Rect) -> Pos2 {
        const OFF: f32 = 10.0 * CELL; // its ticks end just outside the control
        let low = at.min.x + at.width() * 0.7;
        let places = [
            pos2(low, at.max.y + OFF),
            pos2(at.max.x + OFF, at.center().y),
            pos2(at.min.x - OFF, at.center().y),
            pos2(low, at.min.y - OFF),
        ];
        let Some(screen) = self.screens.iter().find(|s| s.contains(at.center())) else { return places[0] };
        let room = screen.shrink(OFF);
        let places = places.map(|p| p.clamp(room.min, room.max));
        let free = |p: &Pos2| !Rect::from_center_size(*p, Vec2::splat(2.0 * OFF - CELL)).intersects(at);
        places.into_iter().find(free).unwrap_or(places[0])
    }
    /// Another app or Space is in front: what pointed at a place on the old one ends.
    pub(crate) fn moved(&mut self, now: f64) {
        let free = |s: &Shown| matches!(s.mark, Mark::Card { beside: None, .. }) && s.until > now;
        let card = self.shown.iter().find(|s| free(s)).map(|s| s.id.clone());
        self.end(now, |id| id == "task/ring" || (id.starts_with("show/") && card.as_deref() != Some(id)));
    }
    fn end(&mut self, now: f64, which: impl Fn(&str) -> bool) {
        // One that has not appeared yet has nothing to fade.
        self.shown.retain(|s| s.born <= now || !which(&s.id));
        for s in self.shown.iter_mut().filter(|s| which(&s.id)) {
            s.until = s.until.min(now);
        }
        if let Some(c) = self.cursor.as_mut().filter(|c| which(&c.id)) {
            c.until = c.until.min(now);
        }
    }
    pub(crate) fn close_card(&mut self, now: f64) {
        for s in self.shown.iter_mut().filter(|s| matches!(s.mark, Mark::Card { .. })) {
            s.until = s.until.min(now);
        }
    }
    pub(crate) fn heard(&self, now: f64) -> bool {
        self.shown.iter().any(|s| s.id == HEARD && s.until > now)
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.shown.is_empty() && self.cursor.is_none()
    }
    /// Whether anything belongs on the low or on the high panels.
    pub(crate) fn has(&self, low: bool) -> bool {
        self.shown.iter().any(|s| is_low(&s.mark) == low) || (!low && self.cursor.is_some())
    }

    /// Drops what has expired and faded; seconds until the picture changes, None when it never does.
    pub(crate) fn next(&mut self, now: f64) -> Option<f64> {
        let fade = if self.still { 0.0 } else { FADE_S };
        self.shown.retain(|s| now < s.until + fade);
        self.cursor.take_if(|c| now >= c.until + fade);
        let marks = self.shown.iter().map(|s| {
            let moving = now < s.born + settles(&s.mark) && !self.still;
            match s.mark {
                _ if moving || now >= s.until => FRAME_S,
                Mark::Heard { .. } => (2.0 * FRAME_S).min(s.until - now),
                _ => s.until - now,
            }
        });
        let cursor = self.cursor.iter().map(|c| {
            if now < c.at + c.takes || now >= c.until {
                FRAME_S
            } else if c.bobs && !self.still {
                (0.5 - (now - c.at).rem_euclid(0.5)).min(c.until - now).max(FRAME_S)
            } else {
                c.until - now
            }
        });
        marks.chain(cursor).min_by(f64::total_cmp)
    }

    pub(crate) fn cursor_at(&self, now: f64) -> Option<Pos2> {
        let c = self.cursor.as_ref()?;
        let t = if c.takes > 0.0 { ease_in_out(part(now - c.at, c.takes)) } else { 1.0 };
        let bob = c.bobs && !self.still && t >= 1.0 && (now - c.at).rem_euclid(1.0) >= 0.5;
        Some(c.from.lerp(c.to, t) + vec2(0.0, if bob { CELL } else { 0.0 }))
    }
    /// How much is left of something that ends at `until`.
    fn left(&self, now: f64, until: f64) -> f32 {
        if now < until { 1.0 } else { 1.0 - part(now - until, FADE_S) }
    }

    /// What to draw on the low or the high panel of this display, in points of the desktop.
    pub(crate) fn paint(&self, now: f64, view: &View, low: bool) -> Vec<Prim> {
        let mut up: Vec<&Shown> =
            self.shown.iter().filter(|s| s.born <= now && is_low(&s.mark) == low).collect();
        up.sort_by_key(|s| layer(&s.mark));
        let mut ink = Ink { out: vec![], left: 1.0 };
        for s in up {
            ink.left = self.left(now, s.until);
            self.mark(&mut ink, s, now, view);
        }
        if let (Some(c), Some(at)) = (&self.cursor, self.cursor_at(now))
            && !low
            && view.screen.contains(at)
        {
            ink.left = self.left(now, c.until);
            ink.light(draw::crosshair(at));
        }
        ink.out
    }

    fn mark(&self, ink: &mut Ink, shown: &Shown, now: f64, view: &View) {
        let (mark, age) = (&shown.mark, if self.still { 1e3 } else { now - shown.born });
        let here = |a: &Area| view.screen.contains(rect(a).center());
        let (drawn, soft) = (ease_out(part(age, DRAW_S)), ease_out(part(age, FADE_S)));
        match mark {
            Mark::Ring { at, tag } | Mark::Hover { at, tag } | Mark::Frame { at, tag } if here(at) => {
                let at = draw::framed(rect(at), view.screen);
                let cells = if let Mark::Frame { .. } = mark { draw::frame(at) } else { draw::ring(at) };
                let mut cells = first(cells, drawn);
                if let Mark::Hover { .. } = mark {
                    cells.retain(|(x, y)| (x + y) % 2 == 0);
                }
                ink.light(cells);
                ink.tag(at, tag, age - DRAW_S, view);
            }
            Mark::Underline { at } if here(at) => {
                let r = draw::snap(draw::framed(rect(at), view.screen));
                let line = Rect::from_min_size(
                    pos2(r.min.x, r.max.y + CELL),
                    vec2((r.width() * soft / CELL).ceil() * CELL, 2.0 * CELL),
                );
                ink.light(draw::cells_in(line).collect());
            }
            Mark::Highlight { at } if here(at) => {
                let mut r = draw::snap(rect(at));
                r.set_width((r.width() * soft / CELL).ceil() * CELL);
                // Mid grey, not white: it has to show on a white page as well as on a dark one.
                let wash = theme::PRI_DIM.gamma_multiply(0.42);
                let edge = (r.max.x - 4.0 * CELL).max(r.min.x);
                ink.surface(Rect::from_min_max(r.min, pos2(edge, r.max.y)), wash);
                let edge_cell = (edge / CELL) as i32;
                let rest = draw::cells_in(Rect::from_min_max(pos2(edge, r.min.y), r.max));
                ink.cells(
                    rest.filter(|k| draw::keep(*k, 0.9 - 0.22 * (k.0 - edge_cell) as f32)).collect(),
                    CELL,
                    wash,
                    false,
                );
            }
            Mark::Spotlight { at } if here(at) => {
                let (s, hole) = (view.screen, draw::snap(rect(at).expand(4.0 * CELL)));
                // Too many cells to dissolve: this one fades.
                let dark = theme::DARK.gamma_multiply(0.6 * soft * ink.left);
                for (min, max) in [
                    (s.min, pos2(s.max.x, hole.min.y)),
                    (pos2(s.min.x, hole.max.y), s.max),
                    (pos2(s.min.x, hole.min.y), pos2(hole.min.x, hole.max.y)),
                    (pos2(hole.max.x, hole.min.y), pos2(s.max.x, hole.max.y)),
                ] {
                    let rect = Rect::from_min_max(min, max).intersect(s);
                    if rect.is_positive() {
                        ink.out.push(Prim::Fill { rect, colour: dark });
                    }
                }
                for i in 0..3 {
                    let edge = draw::outline(hole.shrink(i as f32 * CELL), true);
                    let edge = edge.into_iter().filter(|k| draw::keep(*k, 0.75 - 0.25 * i as f32)).collect();
                    ink.out.push(Prim::Cells { at: edge, size: CELL, colour: dark, glow: false });
                }
            }
            Mark::Number { at, n } if here(at) => {
                let (text, size) = (n.to_string(), Vec2::splat(8.0 * CELL));
                let r = draw::inside(size, rect(at).min - size / 2.0, view.screen);
                let width = (view.text_width)(&text, 14.0, true);
                ink.slab(r, part(age, POP_S), true);
                let at = pos2(r.center().x - width / 2.0, r.center().y - 14.0 * 0.6);
                ink.text(at, text, 14.0, theme::DARK, true);
            }
            Mark::Arrow { at } if here(at) => {
                let (from, to) = draw::arrow_to(rect(at), view.screen);
                ink.light(first(draw::arrow(from, to), soft));
            }
            Mark::Caption { text } if view.active => {
                let measure = |t: &str| (view.text_width)(t, 14.0, false);
                let mut lines = wrap(text, 690.0f32.min(view.screen.width() - 60.0), &measure);
                lines.truncate(2);
                let wide = lines.iter().map(|l| measure(l)).fold(0.0, f32::max);
                let size = vec2(wide + 30.0, lines.len() as f32 * 14.0 * LINE + 20.0);
                let s = view.screen;
                let r = draw::inside(size, pos2(s.center().x - size.x / 2.0, s.max.y - 48.0 - size.y), s);
                ink.slab(r, part(age, 0.15), false);
                if age >= 0.15 {
                    for (i, line) in lines.into_iter().enumerate() {
                        let at = r.min + vec2(15.0, 10.0 + i as f32 * 14.0 * LINE);
                        ink.text(at, line, 14.0, theme::TEXT_BRIGHT, false);
                    }
                }
            }
            Mark::Heard { text, done } if view.active => {
                let words = if self.still { usize::MAX } else { shown.words(now) };
                ink.heard(text, words, *done, age, view);
            }
            Mark::Card { title, lines, beside } => {
                let beside = beside.as_ref().map(rect);
                if beside.map_or(view.active, |b| view.screen.contains(b.center())) {
                    self.card(ink, title, lines, beside, age, view);
                }
            }
            _ => {}
        }
    }

    fn card(
        &self,
        ink: &mut Ink,
        title: &str,
        lines: &[String],
        beside: Option<Rect>,
        age: f64,
        view: &View,
    ) {
        let c = Card::lay_out(title, lines, beside, view);
        let age_text = age - FADE_S;
        if let Some(b) = beside {
            // From the card's nearest edge to just outside the thing.
            let from = c.rect.clamp(b.center().lerp(c.rect.center(), 0.6));
            let to = b.expand(9.0).clamp(c.rect.clamp(b.center()));
            let mut pointer = draw::arrow(from, to);
            pointer.retain(|k| !c.rect.contains(draw::centre(*k))); // the card is not quite opaque
            ink.light(first(pointer, ease_out(part(age_text, FADE_S))));
        }
        ink.slab(c.rect, part(age, FADE_S), false);
        if age_text < 0.0 {
            return;
        }
        let bar = Rect::from_min_size(c.rect.min, vec2(c.rect.width(), BAR));
        let rule = draw::cells_in(Rect::from_min_max(
            pos2(bar.min.x + CELL, bar.max.y - CELL),
            pos2(bar.max.x - CELL, bar.max.y),
        ));
        ink.cells(rule.filter(|k| k.0 % 2 == 0).collect(), LIT, theme::PRI_DIM, false);
        ink.text(bar.min + vec2(12.0, 6.0), "answer".into(), 11.0, theme::TEXT_MED, false);
        let (x, y) = draw::cell(c.close().center());
        let x_mark = (-2..=2).flat_map(|i| [(x + i, y + i), (x + i, y - i)]).collect::<Vec<_>>();
        let x_mark = x_mark.into_iter().enumerate().filter(|(i, _)| *i != 5).map(|(_, k)| k).collect();
        ink.cells(x_mark, LIT, if self.hot { theme::TEXT_BRIGHT } else { theme::PRI_DIM }, false);

        let all: usize = c.rows.iter().map(|r| r.text.chars().count()).sum();
        let mut budget = (all as f32 * part(age_text, CARD_S)).ceil() as usize;
        for row in c.rows {
            let typed: String = row.text.chars().take(budget).collect();
            budget -= typed.chars().count();
            let colour = if row.bold { theme::TEXT_BRIGHT } else { theme::TEXT };
            ink.text(c.rect.min + row.at, typed, row.size, colour, row.bold);
        }
    }
    /// Where the x of the card is while there is one on this display.
    pub(crate) fn close_box(&self, now: f64, view: &View) -> Option<Rect> {
        self.shown.iter().rev().filter(|s| s.until > now).find_map(|s| match &s.mark {
            Mark::Card { title, lines, beside } => {
                let beside = beside.as_ref().map(rect);
                let here = beside.map_or(view.active, |b| view.screen.contains(b.center()));
                here.then(|| Card::lay_out(title, lines, beside, view).close())
            }
            _ => None,
        })
    }
}

/// Names and answers come from pages and models: one line each, and never endless.
fn tidy(mark: Mark) -> Mark {
    match mark {
        Mark::Ring { at, tag } => Mark::Ring { at, tag: elide(&tag, 32) },
        Mark::Hover { at, tag } => Mark::Hover { at, tag: elide(&tag, 32) },
        Mark::Frame { at, tag } => Mark::Frame { at, tag: elide(&tag, 32) },
        Mark::Caption { text } => Mark::Caption { text: elide(&text, 140) },
        Mark::Card { title, lines, beside } => Mark::Card {
            title: elide(&title, 48),
            lines: lines.iter().take(8).map(|l| elide(l, 90)).collect(),
            beside,
        },
        other => other,
    }
}

const BAR: f32 = 9.0 * CELL;
struct Row {
    at: Vec2,
    text: String,
    size: f32,
    bold: bool,
}
struct Card {
    rect: Rect,
    rows: Vec<Row>,
}
impl Card {
    fn lay_out(title: &str, lines: &[String], beside: Option<Rect>, view: &View) -> Self {
        const PAD: f32 = 15.0;
        let (widest, mut rows, mut y) = (380.0 - 2.0 * PAD, vec![], BAR + 12.0);
        for line in wrap(title, widest, &|t| (view.text_width)(t, theme::LARGE, true)) {
            rows.push(Row { at: vec2(PAD, y), text: line, size: theme::LARGE, bold: true });
            y += theme::LARGE * LINE;
        }
        y += 6.0;
        let indent = (view.text_width)("- ", theme::BODY, false);
        for line in lines {
            let parts = wrap(line, widest - indent, &|t| (view.text_width)(t, theme::BODY, false));
            for (i, part) in parts.into_iter().enumerate() {
                let (x, text) = if i == 0 { (PAD, format!("- {part}")) } else { (PAD + indent, part) };
                rows.push(Row { at: vec2(x, y), text, size: theme::BODY, bold: false });
                y += theme::BODY * LINE;
            }
            y += 4.0;
        }
        let right = |r: &Row| r.at.x + (view.text_width)(&r.text, r.size, r.bold) + PAD;
        let width = rows.iter().map(right).fold(300.0, f32::max);
        Self { rect: draw::place_card(vec2(width, y + 9.0), beside, view.screen), rows }
    }
    fn close(&self) -> Rect {
        Rect::from_min_size(self.rect.right_top() + vec2(-28.5, 1.5), Vec2::splat(24.0))
    }
}

/// Collects the picture. `left`: how much of the current mark has not dissolved.
struct Ink {
    out: Vec<Prim>,
    left: f32,
}
impl Ink {
    fn cells(&mut self, mut at: Vec<Cell>, size: f32, colour: Color32, glow: bool) {
        at.retain(|k| draw::keep(*k, self.left));
        if !at.is_empty() {
            self.out.push(Prim::Cells { at, size, colour, glow });
        }
    }
    /// Light squares on a dark bed.
    fn light(&mut self, cells: Vec<Cell>) {
        self.cells(draw::bed(&cells), CELL, theme::DARK.gamma_multiply(0.8), false);
        self.cells(cells, LIT, theme::WHITE, true);
    }
    /// A closed surface; in cells only while it dissolves.
    fn surface(&mut self, rect: Rect, colour: Color32) {
        if self.left >= 1.0 {
            self.out.push(Prim::Fill { rect, colour });
        } else {
            self.cells(draw::cells_in(rect).collect(), CELL, colour, false);
        }
    }
    /// A box: dark with a light border, or light with a dark one.
    fn slab(&mut self, rect: Rect, share: f32, light: bool) {
        let kept = self.left;
        self.left = kept.min(share);
        let (edge, inner) = (draw::outline(rect, false), rect.shrink(CELL));
        if light {
            self.cells(edge, CELL, theme::DARK.gamma_multiply(0.75), false);
            self.surface(inner, theme::WHITE);
        } else {
            let dark = theme::BG.gamma_multiply(0.92);
            self.surface(inner, dark);
            // Also outside the border: light on a white page is no border.
            let mut bed = draw::bed(&edge);
            bed.retain(|k| !inner.contains(draw::centre(*k)));
            self.cells(bed, CELL, dark, false);
            self.cells(edge, LIT, theme::WHITE, true);
        }
        self.left = kept;
    }
    fn text(&mut self, at: Pos2, text: String, size: f32, colour: Color32, bold: bool) {
        if !text.is_empty() && self.left > 0.0 {
            self.out.push(Prim::Text { at, text, size, colour: colour.gamma_multiply(self.left), bold });
        }
    }
    /// The name of a ring: rises two cells, then types.
    fn tag(&mut self, at: Rect, name: &str, age: f64, view: &View) {
        if name.is_empty() || age < 0.0 {
            return;
        }
        let size = vec2((view.text_width)(name, 12.0, true) + 18.0, 8.0 * CELL);
        let up = part(age, POP_S);
        let r = draw::place_tag(size, at, view.screen);
        let r = r.translate(vec2(0.0, ((1.0 - up) * 2.0).round() * CELL));
        self.slab(r, up, true);
        let typed = name.chars().take(typed(name.chars().count(), age - POP_S, TAG_S)).collect();
        self.text(r.min + vec2(9.0, 4.5), typed, 12.0, theme::DARK, true);
    }
    /// The user's words, a level meter under them, and a stem to a small orb.
    /// Its width is fixed, so what was read stays where it is; it grows upwards.
    fn heard(&mut self, text: &str, mut words: usize, done: bool, age: f64, view: &View) {
        const METER: f32 = 5.0 * CELL;
        const WIDE: f32 = 360.0;
        let quiet = [0.0; COLUMNS];
        let levels = if done { &quiet[..] } else { view.levels };
        let measure = |t: &str| (view.text_width)(t, 14.0, false);
        let mut lines = wrap(text, WIDE, &measure);
        for line in &mut lines {
            let typed: String = line.chars().take(words).collect();
            words -= typed.chars().count();
            *line = typed;
        }
        lines.drain(..lines.len().saturating_sub(3)); // a long sentence: its end
        let meter = (2 * COLUMNS) as f32 * CELL;
        let size = vec2(WIDE + 30.0, lines.len() as f32 * 14.0 * LINE + METER + 30.0);
        let s = view.screen;
        let orb = draw::centre(draw::cell(pos2(s.center().x, s.max.y - 48.0 - 66.0 - 24.0)));
        let r = draw::inside(size, pos2(orb.x - size.x / 2.0, orb.y - 33.0 - size.y), s);

        let level = levels.last().copied().unwrap_or_default();
        let (x, y) = draw::cell(orb);
        self.light((0..5).map(|i| (x, y - 10 + i)).filter(|k| k.1 * CELL as i32 >= r.max.y as i32).collect());
        self.light(draw::orb(orb, 4.0 * CELL + 2.0 * CELL * level));
        self.slab(r, part(age, 0.15), false);
        for (i, line) in lines.into_iter().enumerate() {
            self.text(
                r.min + vec2(15.0, 10.0 + i as f32 * 14.0 * LINE),
                line,
                14.0,
                theme::TEXT_BRIGHT,
                false,
            );
        }
        let (left, floor) = draw::cell(pos2(r.center().x - meter / 2.0, r.max.y - 12.0));
        let rows = (METER / CELL) as i32;
        let (mut lit, mut dim) = (vec![], vec![]);
        for (i, level) in levels.iter().enumerate() {
            let high = (level * rows as f32).round() as i32;
            for row in 0..rows {
                let to = if row <= high { &mut lit } else { &mut dim };
                to.push((left + 2 * i as i32, floor - row));
            }
        }
        self.cells(dim, LIT, theme::BORDER_B, false);
        self.cells(lit, LIT, theme::WHITE, false);
    }
}
