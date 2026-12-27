//! The cards: where each one lies, what the mouse does to it, and what it looks like. Pure.
use alfred_core::marks::{Body, Mark};
use alfred_ui_kit::theme;
use egui::{Pos2, Rect, Vec2, pos2, vec2};

use super::draw::{self, CELL, LIT, Prim};
use super::game::{parked, sides};
use super::model;
use super::scene::{
    CARD_S, FADE_S, GLIDE_S, Ink, LINE, Scene, Shown, ease_in_out, ease_out, part, place_of, rect, wrap,
};
use super::sheets::{self, Hit, Measure, Sheet, sheet};

const PAD: f32 = 5.0 * CELL;
const BAR: f32 = 9.0 * CELL;
/// Room for the title bar with all its buttons.
const LEAST: Vec2 = vec2(330.0, 150.0);
/// How far the wash and the ring of a diagram may reach into the margin.
const MARGIN: Vec2 = vec2(12.0, 9.0);
/// More than that and the oldest one that is not pinned goes.
const MOST: usize = 8;
/// A card that is used stays at least this long.
const USED_S: f64 = 60.0;
/// Dots run along the arrows of a diagram once it is there: so long for one pass, and so many.
pub(super) const RUN_S: f64 = 1.1;
const PASSES: f64 = 3.0;
/// So long after its last step a walkthrough may still go on.
const WALK_S: f64 = 30.0;

/// What the user and the walkthrough did to a card.
#[derive(Clone, Default)]
pub(crate) struct Desk {
    /// None until it has a place.
    pub(super) rect: Option<Rect>,
    /// Where it was before a game.
    before: Option<Rect>,
    /// It is new: from here the crosshair comes to open it.
    pub(super) pull: Option<Pos2>,
    /// The user put it there, or made it that large.
    held: bool,
    sized: bool,
    pinned: bool,
    full: bool,
    scroll: Vec2,
    step: Option<Step>,
    /// The highlighted boxes have to come into view.
    seek: bool,
    /// The user turned the model himself: from then on it stays so.
    turn: Option<Vec2>,
    /// Nothing of its panel can be seen.
    hidden: bool,
    /// A checklist as it was sent, before the user ticked anything.
    sent: Vec<(String, bool)>,
}
impl Desk {
    pub(crate) fn is_kept(&self) -> bool {
        self.pinned || self.held
    }
}
#[derive(Clone)]
struct Step {
    from: Vec<usize>,
    to: Vec<usize>,
    at: f64,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Button {
    Close,
    Full,
    Pin,
    Save,
    ClearAll,
}
/// What the panels must do after a click.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Act {
    Save(String),
    Open(String),
}
/// The mouse button is down on this card, `grip` away from the corner it moves.
pub(crate) struct Hold {
    id: String,
    grip: Vec2,
    sizing: bool,
    /// It turns the model instead; `grip` is where the mouse was.
    turning: bool,
}
pub(crate) struct Frame {
    pub(crate) id: String,
    pub(crate) rect: Rect,
    pub(crate) prims: Vec<Prim>,
}

/// One card, measured.
struct Face {
    rect: Rect,
    title: Vec<String>,
    /// Where the body is seen.
    view: Rect,
    sheet: Sheet,
    scroll: Vec2,
    buttons: Vec<(Button, &'static str, Rect)>,
}
fn titles(title: &str, width: f32, measure: Measure) -> (Vec<String>, f32) {
    let mut lines = wrap(title, width, &|t| measure(t, theme::LARGE, true));
    lines.truncate(3);
    let tall = if title.is_empty() { 0.0 } else { lines.len() as f32 * theme::LARGE * LINE + 6.0 };
    (lines, ((BAR + 12.0 + tall) / CELL).ceil() * CELL)
}
fn room_on(screen: Rect) -> Rect {
    draw::snap(Rect::from_min_max(screen.min + vec2(12.0, 42.0), screen.max - vec2(12.0, 12.0)))
}
/// The size it asks for on this display.
fn natural(title: &str, body: &Body, screen: Rect, measure: Measure) -> Vec2 {
    let most = screen.size() - vec2(24.0, 152.0);
    let wide = sheets::width(body).min(most.x - 2.0 * PAD);
    let inner = sheet(body, vec2(wide, 0.0), false, &[], measure).size;
    let (lines, head) = titles(title, wide, measure);
    let widest = lines.iter().map(|l| measure(l, theme::LARGE, true)).fold(inner.x, f32::max);
    vec2(widest + 2.0 * PAD, head + inner.y + PAD).max(vec2(LEAST.x, 0.0)).min(most)
}
/// Seconds that dots run along its arrows.
pub(super) fn runs(body: &Body) -> f64 {
    if matches!(body, Body::Flow { edges, .. } if !edges.is_empty()) { RUN_S * PASSES } else { 0.0 }
}
fn parts(s: &Shown) -> Option<(&str, &Body)> {
    if let Mark::Board { title, body, .. } = &s.mark { Some((title, body)) } else { None }
}
pub(crate) fn beside(s: &Shown) -> Option<Rect> {
    if let Mark::Board { beside: Some(at), .. } = &s.mark { Some(rect(at)) } else { None }
}

impl Shown {
    pub(crate) fn is_card(&self) -> bool {
        matches!(self.mark, Mark::Board { .. })
    }
    /// It stays when something else ends the marks of an explanation.
    pub(crate) fn is_pinned(&self) -> bool {
        self.desk.pinned
    }
    /// A model turns by itself for a while, and only where somebody can see it.
    pub(crate) fn turns(&self, now: f64) -> bool {
        let model = matches!(parts(self), Some((_, Body::Model { .. })));
        model && self.desk.turn.is_none() && !self.desk.hidden && now < self.born + model::TURN_S
    }
    fn turned(&self, now: f64, still: bool) -> Vec2 {
        let age = if still { 0.0 } else { (now - self.born).clamp(0.0, model::TURN_S) };
        self.desk.turn.unwrap_or(model::START + vec2(model::SPEED * age as f32, 0.0))
    }
    /// The highlight is on its way.
    pub(crate) fn steps(&self, now: f64) -> bool {
        self.desk.step.as_ref().is_some_and(|s| now < s.at + GLIDE_S)
    }
}

impl Scene {
    /// A card that is sent again keeps its place, its pin and what the user ticked; the oldest goes when
    /// there are too many.
    pub(crate) fn admit(&mut self, new: &mut Shown, now: f64) {
        let mut sent = vec![];
        if let Mark::Board { body: Body::Checklist(all), .. } = &new.mark {
            sent.clone_from(all);
        }
        if let Some(i) = self.shown.iter().position(|s| s.id == new.id && s.is_card()) {
            let old = self.shown.remove(i);
            if old.until > now {
                if let (
                    Mark::Board { body: Body::Checklist(all), .. },
                    Mark::Board { body: Body::Checklist(had), .. },
                ) = (&mut new.mark, &old.mark)
                {
                    // Whoever sends it does not know what the user did: only what it changed itself counts.
                    for item in all {
                        if let Some(i) = old.desk.sent.iter().position(|s| s == item) {
                            item.1 = had[i].1;
                        }
                    }
                }
                let Desk { rect, before, held, sized, pinned, full, hidden, .. } = old.desk;
                let (rect, before) = (rect.filter(|_| held), before.filter(|_| held));
                new.desk = Desk { rect, before, held, sized, pinned, full, hidden, ..Desk::default() };
                new.until = if pinned { f64::INFINITY } else { new.until };
            }
        }
        new.desk.sent = sent;
        let alive = |s: &&mut Shown| s.is_card() && s.until > now;
        if self.shown.iter_mut().filter(alive).count() >= MOST
            && let Some(old) = self.shown.iter_mut().filter(alive).find(|s| !s.desk.pinned)
        {
            old.until = now;
        }
    }
    pub(crate) fn step(&mut self, id: &str, nodes: Vec<usize>, now: f64) {
        let Some(s) = self.card(id, now) else { return };
        if !matches!(parts(s), Some((_, Body::Flow { .. }))) {
            return;
        }
        let from = s.desk.step.take().map(|s| s.to).unwrap_or_default();
        s.desk.step = Some(Step { from, to: nodes, at: now });
        s.desk.seek = true;
        s.until = s.until.max(now + USED_S);
    }
    /// The panel of a card can no longer be seen, or can again.
    pub(crate) fn hide(&mut self, id: &str, hidden: bool) {
        self.shown.iter_mut().filter(|s| s.id == id && s.is_card()).for_each(|s| s.desk.hidden = hidden);
    }
    fn card(&mut self, id: &str, now: f64) -> Option<&mut Shown> {
        self.shown.iter_mut().find(|s| s.id == id && s.is_card() && s.until > now)
    }
    /// Where no card may lie: on the others, and on what a mark points at.
    fn taken(&self, id: &str, now: f64) -> Vec<Rect> {
        let others = self.shown.iter().filter(|o| o.id != id && o.until > now);
        let place = |o: &Shown| if o.is_card() { o.desk.rect } else { place_of(&o.mark).map(rect) };
        others.filter_map(place).chain(self.panel).chain(self.capsule).collect()
    }
    fn is_full(&self, s: &Shown) -> bool {
        s.desk.full && (self.game.is_none() || s.desk.rect.map(|r| self.screen_of(r)) != self.game)
    }
    /// A free place for the card `id`.
    fn spot(
        &self,
        id: &str,
        size: Vec2,
        by: Option<Rect>,
        also: Option<Rect>,
        screen: Rect,
        now: f64,
    ) -> Rect {
        let mut taken = self.taken(id, now);
        taken.extend(also);
        if self.game != Some(screen) {
            return draw::place_free(size, by, &taken, screen);
        }
        taken.extend(by);
        // Clear of the orb too when that is possible; it lies over the cards.
        taken.push(parked(screen));
        let first = |taken: &[Rect]| {
            let places = sides(screen).map(|side| draw::place_free(size, None, taken, side));
            places.into_iter().find(|r| !taken.iter().any(|t| t.intersects(*r)))
        };
        let place = first(&taken).or_else(|| first(&taken[..taken.len() - 1]));
        place.unwrap_or_else(|| draw::place_free(size, None, &taken, sides(screen)[0]))
    }
    /// A game begins on this display: the cards there go to its sides. It ends: they go back.
    pub(crate) fn play(&mut self, game: Option<Rect>) {
        let old = std::mem::replace(&mut self.game, game);
        if old == game {
            return;
        }
        (self.hold, self.hot) = (None, None);
        for i in 0..self.shown.len() {
            let Some(r) = self.shown[i].desk.rect else { continue };
            let on = Some(self.screen_of(r));
            let d = &mut self.shown[i].desk;
            if on == old {
                d.rect = d.before.take();
            } else if on == game {
                d.before = d.rect.take();
            }
        }
    }
    /// Something at `at` is about to be pointed at: a card that hides it moves, or ends when there is no
    /// other place and it is not pinned. The panel of the jobs `ends` none. False: one is still there.
    pub(crate) fn make_room(&mut self, at: Rect, now: f64, ends: bool) -> bool {
        let (around, mut free) = (at.expand(9.0), true);
        for i in 0..self.shown.len() {
            let s = &self.shown[i];
            let Some(r) = s.desk.rect.filter(|_| s.is_card() && s.until > now) else { continue };
            let screen = self.screen_of(r);
            let seen = if self.is_full(s) { room_on(screen) } else { r };
            if !seen.intersects(around) {
                continue;
            }
            let mut place = r;
            if r.intersects(around) {
                place = self.spot(&s.id, r.size(), beside(s), Some(at), screen, now);
            }
            let s = &mut self.shown[i];
            s.desk.full = false;
            if !place.intersects(around) {
                s.desk.rect = Some(place);
            } else if ends && !s.desk.pinned {
                s.until = now;
            } else {
                free = false;
            }
        }
        free
    }
    fn screen_of(&self, r: Rect) -> Rect {
        let on = self.screens.iter().find(|s| s.contains(r.center()));
        on.or(self.screens.first()).copied().unwrap_or(r)
    }

    /// Gives every card a place that has none, or whose display is gone.
    pub(crate) fn arrange(&mut self, now: f64, pointer: Pos2, measure: Measure) {
        for i in 0..self.shown.len() {
            let s = &self.shown[i];
            let Some((title, body)) = parts(s) else { continue };
            let lost = |r: &Rect| !self.screens.iter().any(|s| s.intersects(r.shrink(CELL)));
            if s.desk.rect.as_ref().is_none_or(lost) {
                let by = beside(s);
                // In a game it stays on its display, wherever the pointer is.
                let about = s.desk.before.filter(|_| self.game.is_some()).or(by);
                let about = Rect::from_center_size(about.map_or(pointer, |b| b.center()), Vec2::ZERO);
                let screen = self.screen_of(about);
                let room = if self.game == Some(screen) { sides(screen)[0] } else { screen };
                let size = natural(title, body, room, measure);
                let place = self.spot(&s.id, size, by, None, screen, now);
                self.shown[i].desk.rect = Some(place);
            }
            self.pull(i, now);
            if self.shown[i].desk.seek {
                let s = &self.shown[i];
                let f = self.face(s, now, measure);
                let to = s.desk.step.as_ref().and_then(|t| sheets::around(&f.sheet.boxes, &t.to));
                if let (Some(to), size) = (to, f.view.size()) {
                    let seen = Rect::from_min_size(f.scroll.to_pos2(), size);
                    let want = to.center().to_vec2() - size / 2.0;
                    let scroll = if seen.contains_rect(to) { f.scroll } else { want };
                    self.shown[i].desk.scroll = scroll.max(Vec2::ZERO);
                }
                self.shown[i].desk.seek = false;
            }
        }
        self.wait(now, measure);
    }
    /// Beside the card, as high as the box that its walkthrough is at: on the card it would hide words.
    pub(super) fn step_at(&self, now: f64, measure: Measure) -> Option<Pos2> {
        let on = |s: &&Shown| s.until > now && !s.steps(now);
        let steps = self.shown.iter().filter(on).filter_map(|s| Some((s, s.desk.step.as_ref()?)));
        let (s, step) = steps.max_by(|a, b| a.1.at.total_cmp(&b.1.at)).filter(|s| now < s.1.at + WALK_S)?;
        let f = self.face(s, now, measure);
        let at = sheets::around(&f.sheet.boxes, &step.to)?.translate(f.view.min.to_vec2() - f.scroll);
        let room = self.screen_of(f.rect).shrink(10.0 * CELL);
        let left = f.rect.min.x - 10.0 * CELL;
        let x = if left >= room.min.x { left } else { f.rect.max.x + 10.0 * CELL };
        f.view.intersects(at).then(|| pos2(x, at.center().y).clamp(room.min, room.max))
    }

    fn face(&self, s: &Shown, now: f64, measure: Measure) -> Face {
        let empty = Body::Points(vec![]);
        let (title, body) = parts(s).unwrap_or(("", &empty));
        let mut rect = s.desk.rect.unwrap_or(Rect::ZERO);
        let full = self.is_full(s);
        if full {
            rect = room_on(self.screen_of(rect));
        }
        let (lines, head) = titles(title, rect.width() - 2.0 * PAD, measure);
        let view = Rect::from_min_max(
            pos2(rect.min.x + PAD, rect.min.y + head),
            (rect.max - Vec2::splat(PAD)).max(rect.min + vec2(PAD, head)),
        );
        let step = s.desk.step.as_ref().filter(|t| self.still || now >= t.at + GLIDE_S);
        let lit = step.map_or(&[][..], |t| &t.to);
        let sheet = match body {
            Body::Model { points, names, lines } => {
                model::sheet(points, names, lines, view.size(), s.turned(now, self.still), measure)
            }
            _ => sheet(body, view.size(), full || s.desk.sized, lit, measure),
        };
        let last = (sheet.size - view.size()).max(Vec2::ZERO);
        let scroll = (s.desk.scroll.min(last) / CELL).ceil() * CELL;

        let mut buttons = vec![(
            Button::Close,
            "",
            Rect::from_min_size(rect.right_top() + vec2(-28.5, 1.5), Vec2::splat(24.0)),
        )];
        let several = self.shown.iter().filter(|o| o.is_card() && o.until > now).count() > 1;
        let mut end = rect.max.x - 33.0;
        for (button, word) in [
            (Button::Full, if full { "Small" } else { "Full" }),
            (Button::Pin, if s.desk.pinned { "Unpin" } else { "Pin" }),
            (Button::Save, "Save"),
            (Button::ClearAll, if several { "Clear all" } else { "" }),
        ] {
            let wide = measure(word, theme::SMALL, false) + 9.0;
            if !word.is_empty() {
                let at = Rect::from_min_max(pos2(end - wide, rect.min.y + 1.5), pos2(end, rect.min.y + 25.5));
                buttons.push((button, word, at));
                end -= wide;
            }
        }
        Face { rect, title: lines, view, sheet, scroll, buttons }
    }

    /// Every card as it looks now, the oldest first.
    pub(crate) fn frames(&self, now: f64, measure: Measure) -> Vec<Frame> {
        let up = self.shown.iter().filter(|s| s.is_card() && s.born <= now && s.desk.rect.is_some());
        up.map(|s| {
            let mut face = self.face(s, now, measure);
            if now < s.born + FADE_S && !self.still {
                let (min, t) = (face.rect.min, ease_out(part(now - s.born, FADE_S)));
                let size = (face.rect.size() * t).max(Vec2::splat(3.0 * CELL));
                face.rect = draw::snap(Rect::from_min_size(min, size));
            }
            let (rect, id) = (face.rect, s.id.clone());
            let prims = self.draw_card(s, face, now, false);
            Frame { id, rect, prims: sheets::faded(prims, self.left(now, s.until)) }
        })
        .collect()
    }
    /// The whole card without its controls, for a picture file: its title, its size and what is on it.
    pub(crate) fn whole(&self, id: &str, now: f64, measure: Measure) -> Option<(String, Rect, Vec<Prim>)> {
        let s = self.shown.iter().find(|s| s.id == id && s.is_card())?;
        let mut face = self.face(s, now, measure);
        let grow = (face.sheet.size - face.view.size()).max(Vec2::ZERO);
        face.rect = draw::snap(Rect::from_min_size(face.rect.min, face.rect.size() + grow));
        face.view.max += grow;
        face.scroll = Vec2::ZERO;
        let rect = face.rect;
        Some((parts(s)?.0.to_owned(), rect, self.draw_card(s, face, 1e12, true)))
    }

    fn draw_card(&self, s: &Shown, f: Face, now: f64, whole: bool) -> Vec<Prim> {
        let age = if self.still { 1e3 } else { now - s.born };
        let mut ink = Ink { out: vec![], left: 1.0 };
        ink.slab(f.rect, 1.0, false); // while it opens, as large as it is so far
        if age < FADE_S {
            return ink.out;
        }
        let rule = draw::cells_in(Rect::from_min_max(
            f.rect.min + vec2(CELL, BAR - CELL),
            pos2(f.rect.max.x - CELL, f.rect.min.y + BAR),
        ));
        ink.cells(rule.filter(|k| k.0 % 2 == 0).collect(), LIT, theme::PRI_DIM, false);
        let kind = parts(s).map_or("", |(_, body)| sheets::name(body));
        ink.text(f.rect.min + vec2(12.0, 6.0), kind.into(), theme::SMALL, theme::TEXT_MED, false);
        for (button, word, at) in f.buttons.iter().filter(|_| !whole) {
            let hot = self.hot.as_ref().is_some_and(|(id, b)| *id == s.id && b == button);
            let colour = if hot { theme::TEXT_BRIGHT } else { theme::PRI_DIM };
            ink.text(at.min + vec2(4.5, 4.5), (*word).into(), theme::SMALL, colour, false);
            if *button == Button::Close {
                let (x, y) = draw::cell(at.center());
                let mut cross = draw::line((x - 2, y - 2), (x + 2, y + 2));
                cross.extend(draw::line((x + 2, y - 2), (x - 2, y + 2)).into_iter().filter(|k| *k != (x, y)));
                ink.cells(cross, LIT, colour, false);
            }
        }
        if parts(s).is_some_and(|(title, _)| !title.is_empty()) {
            for (i, line) in f.title.iter().enumerate() {
                let at = f.rect.min + vec2(PAD, BAR + 12.0 + i as f32 * theme::LARGE * LINE);
                ink.text(at, line.clone(), theme::LARGE, theme::TEXT_BRIGHT, true);
            }
        }

        let origin = draw::cell(f.view.min - f.scroll + Vec2::splat(0.1));
        let mut of = sheets::typed(f.sheet.prims, part(age - FADE_S, CARD_S));
        if let Some(step) = &s.desk.step
            && let Some(to) = sheets::around(&f.sheet.boxes, &step.to)
        {
            let from = sheets::around(&f.sheet.boxes, &step.from).unwrap_or(to);
            let t = if self.still { 1.0 } else { ease_in_out(part(now - step.at, GLIDE_S)) };
            let at = Rect::from_min_max(from.min.lerp(to.min, t), from.max.lerp(to.max, t));
            let mut ring = Ink { out: vec![], left: 1.0 };
            ring.light(draw::ring(at));
            of.extend(ring.out);
        }
        let run = age - FADE_S - CARD_S;
        if (0.0..RUN_S * PASSES).contains(&run) {
            let dot = |way: &Vec<Option<draw::Cell>>| {
                let head = (part(run % RUN_S, RUN_S) * way.len() as f32) as usize;
                [head, head.wrapping_sub(2), head.wrapping_sub(4)].map(|i| way.get(i).copied().flatten())
            };
            let ways = f.sheet.ways.iter().filter(|w| !w.is_empty());
            let mut dots = Ink { out: vec![], left: 1.0 };
            dots.cells(ways.flat_map(dot).flatten().collect(), CELL, theme::WHITE, false);
            of.extend(dots.out);
        }
        let of = of.into_iter().map(|p| draw::shift(p, origin)).collect();
        ink.out.push(Prim::Clip { rect: f.view.expand2(MARGIN), of });
        if whole {
            return ink.out;
        }

        // How much of it is seen, and where.
        let (size, view) = (f.sheet.size, f.view);
        let thumb = |all: f32, seen: f32, at: f32| {
            let long = (seen * seen / all).max(6.0 * CELL);
            let start = (seen - long) * at / (all - seen);
            ((start / CELL) as i32, ((start + long) / CELL) as i32)
        };
        let (left, top) = draw::cell(view.min);
        let (right, bottom) = draw::cell(f.rect.max - Vec2::splat(2.5 * CELL));
        let mut bars = vec![];
        if size.y > view.height() + CELL {
            let (a, b) = thumb(size.y, view.height(), f.scroll.y);
            bars.extend((a..b).map(|y| (right, top + y)));
        }
        if size.x > view.width() + CELL {
            let (a, b) = thumb(size.x, view.width(), f.scroll.x);
            bars.extend((a..b).map(|x| (left + x, bottom)));
        }
        ink.cells(bars, LIT, theme::PRI_DIM, false);
        if !self.is_full(s) {
            let grip = (0..3).flat_map(|i| (0..=i).map(move |k| (right - k, bottom - i + k)));
            ink.cells(grip.collect(), LIT, theme::PRI_DIM, false);
        }
        ink.out
    }

    /// The arrow from a card to the thing it explains.
    pub(crate) fn pointer_of(&self, ink: &mut Ink, s: &Shown, age: f64, view: Rect) {
        let (Some(b), Some(card)) = (beside(s), s.desk.rect) else { return };
        if !view.contains(b.center()) || self.is_full(s) || card.intersects(b) {
            return;
        }
        // From the card's nearest edge to just outside the thing.
        let from = card.clamp(b.center().lerp(card.center(), 0.6));
        let to = b.expand(9.0).clamp(card.clamp(b.center()));
        let mut arrow = draw::arrow(from, to);
        arrow.retain(|k| !card.contains(draw::centre(*k))); // the card is not quite opaque
        let share = ease_out(part(age - FADE_S, FADE_S));
        arrow.truncate((arrow.len() as f32 * share).ceil() as usize);
        ink.light(arrow);
    }

    // ---- the mouse ----
    pub(crate) fn press(&mut self, id: &str, p: Pos2, now: f64, measure: Measure) -> Option<Act> {
        let s = self.shown.iter().find(|s| s.id == id && s.is_card() && s.until > now)?;
        let f = self.face(s, now, measure);
        let button = f.buttons.iter().find(|b| b.2.contains(p)).map(|b| b.0);
        let hit = |f: &Face| {
            let at = p - f.view.min.to_vec2() + f.scroll;
            f.view.contains(p).then(|| f.sheet.hits.iter().find(|h| h.0.contains(at)).map(|h| h.1.clone()))?
        };
        let corner = Rect::from_min_max(f.rect.max - Vec2::splat(6.0 * CELL), f.rect.max);
        let (hit, area, sizing) = (hit(&f), f.rect, corner.contains(p));
        let on_bar = p.y < f.rect.min.y + BAR;
        let turning = f.view.contains(p) && matches!(parts(s), Some((_, Body::Model { .. })));
        if button == Some(Button::ClearAll) {
            self.shown.iter_mut().filter(|s| s.is_card()).for_each(|s| s.until = s.until.min(now));
            return None;
        }
        let s = self.card(id, now)?;
        s.until = s.until.max(now + USED_S);
        match button {
            Some(Button::Close) => s.until = now,
            Some(Button::Pin) => {
                s.desk.pinned = !s.desk.pinned;
                s.until = if s.desk.pinned { f64::INFINITY } else { now + USED_S };
            }
            Some(Button::Full) => s.desk.full = !s.desk.full,
            Some(Button::Save) => return Some(Act::Save(id.into())),
            _ if (sizing || on_bar) && !s.desk.full => {
                let grip = if sizing { area.max - p } else { area.min - p };
                self.hold = Some(Hold { id: id.into(), grip, sizing, turning: false });
            }
            _ if turning => {
                self.hold = Some(Hold { id: id.into(), grip: p.to_vec2(), sizing: false, turning });
            }
            _ => match hit {
                Some(Hit::Open(url)) => return Some(Act::Open(url)),
                Some(Hit::Tick(i)) => {
                    if let Mark::Board { body: Body::Checklist(all), .. } = &mut s.mark
                        && let Some(item) = all.get_mut(i)
                    {
                        item.1 = !item.1;
                    }
                }
                None => {}
            },
        }
        None
    }
    pub(crate) fn drag(&mut self, p: Pos2, now: f64) {
        let Some(Hold { id, grip, sizing, turning }) = self.hold.take() else { return };
        if turning {
            return self.turn(id, grip, p, now);
        }
        let screen = self.screen_of(Rect::from_center_size(p, Vec2::ZERO));
        let on_grid = |p: Pos2| (p / CELL).round() * CELL;
        if let Some(s) = self.card(&id, now)
            && let Some(r) = s.desk.rect
        {
            s.until = s.until.max(now + USED_S);
            s.desk.held = true;
            s.desk.rect = Some(if sizing {
                s.desk.sized = true;
                let far = (p + grip).min(screen.max);
                Rect::from_min_max(r.min, on_grid(far.max(r.min + LEAST)))
            } else {
                // Its title bar can always be reached again.
                let first = screen.min + vec2(90.0 - r.width(), 24.0);
                let min = (p + grip).clamp(first, screen.max - vec2(90.0, BAR));
                Rect::from_min_size(on_grid(min), r.size())
            });
            self.hold = Some(Hold { id, grip, sizing, turning });
        }
    }
    fn turn(&mut self, id: String, from: Vec2, p: Pos2, now: f64) {
        let still = self.still;
        if let Some(s) = self.card(&id, now) {
            s.until = s.until.max(now + USED_S);
            let to = s.turned(now, still) + (p.to_vec2() - from) * model::GRIP;
            let most = std::f32::consts::FRAC_PI_2; // never upside down
            s.desk.turn = Some(vec2(to.x, to.y.clamp(-most, most)));
            self.hold = Some(Hold { id, grip: p.to_vec2(), sizing: false, turning: true });
        }
    }
    pub(crate) fn release(&mut self) {
        self.hold = None;
    }
    /// `by`: how far the content goes down and right.
    pub(crate) fn wheel(&mut self, id: &str, by: Vec2, now: f64, measure: Measure) {
        let Some(s) = self.shown.iter().find(|s| s.id == id && s.is_card()) else { return };
        let f = self.face(s, now, measure);
        let last = (f.sheet.size - f.view.size()).max(Vec2::ZERO);
        if let Some(s) = self.card(id, now) {
            s.desk.scroll = (s.desk.scroll.min(last) + by).clamp(Vec2::ZERO, last);
            s.until = s.until.max(now + USED_S);
        }
    }
    /// The pointer is at `p` on this card, or left it.
    pub(crate) fn hover(&mut self, id: &str, p: Option<Pos2>, now: f64, measure: Measure) {
        let on = self.shown.iter().find(|s| s.id == id && s.is_card()).zip(p).and_then(|(s, p)| {
            self.face(s, now, measure).buttons.iter().find(|b| b.2.contains(p)).map(|b| b.0)
        });
        self.hot = on.map(|b| (id.to_owned(), b));
    }
    pub(crate) fn body(&self, id: &str) -> Option<&Body> {
        self.shown.iter().find(|s| s.id == id).and_then(parts).map(|p| p.1)
    }
    /// The middle of the `n`th item or source of a card, for tests and the demo.
    pub(crate) fn thing(&self, id: &str, n: usize, now: f64, measure: Measure) -> Option<Pos2> {
        let s = self.shown.iter().find(|s| s.id == id && s.is_card() && s.until > now)?;
        let f = self.face(s, now, measure);
        Some(f.sheet.hits.get(n)?.0.center() + f.view.min.to_vec2() - f.scroll)
    }
    /// The middle of a button, for tests and the demo.
    pub(crate) fn button(&self, id: &str, which: Button, now: f64, measure: Measure) -> Option<Pos2> {
        let s = self.shown.iter().find(|s| s.id == id && s.is_card() && s.until > now)?;
        self.face(s, now, measure).buttons.iter().find(|b| b.0 == which).map(|b| b.2.center())
    }
}
