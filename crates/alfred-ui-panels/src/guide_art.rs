//! The small drawings of the guide, in square cells like the marks on the screen: how to draw around a
//! word, and the tick for a finished step. What is drawn depends only on the age in seconds.
use std::f32::consts::TAU;

use alfred_ui_kit::theme;
use egui::{Align2, Color32, Painter, Pos2, Rect, Response, Sense, Ui, Vec2, WidgetInfo, vec2};

/// The pitch of the cells and the size of a lit one, as in the marks.
const CELL: f32 = 3.0;
const LIT: f32 = 2.0;
/// Seconds between two pictures while something moves.
pub(crate) const FRAME_S: f64 = 1.0 / 30.0;

type Cell = (i32, i32);

fn cells(painter: &Painter, origin: Pos2, at: impl IntoIterator<Item = Cell>, colour: Color32) {
    for (x, y) in at {
        let corner = origin + vec2(x as f32, y as f32) * CELL;
        painter.rect_filled(Rect::from_min_size(corner, Vec2::splat(LIT)), 0.0, colour);
    }
}
/// How far something that begins at `from` and takes `secs` is, from 0 to 1.
fn part(age: f64, from: f64, secs: f64) -> f32 {
    ((age - from) / secs).clamp(0.0, 1.0) as f32
}

// ---- how to draw around something ----
/// Of the drawing, in cells.
const WIDE: i32 = 80;
const HIGH: i32 = 33;
/// One round, and when nothing moves any more in it.
const ROUND_S: f64 = 5.5;
const RESTS_S: f64 = 3.4;
/// After four rounds the finished picture stays.
pub(crate) const LESSON_S: f64 = 4.0 * ROUND_S;
const WORD: &str = "pelican";
const QUESTION: &str = "What is this?";
const WORD_AT: Cell = (25, 11);
const RING: (f32, f32) = (14.0, 6.0);

/// One moment of the lesson.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Lesson {
    /// Parts of the ring, of the box and of the question that are there.
    ring: f32,
    opened: f32,
    typed: f32,
    pointer: Cell,
}
fn on_ring(share: f32) -> Cell {
    let (s, c) = (share * TAU + 0.25 * TAU).sin_cos();
    (WORD_AT.0 + (RING.0 * c).round() as i32, WORD_AT.1 + (RING.1 * s).round() as i32)
}
/// None: the finished picture, for who wants no motion.
fn lesson(age: Option<f64>) -> Lesson {
    let t = age.map_or(RESTS_S, |age| age.rem_euclid(ROUND_S));
    let ring = part(t, 0.7, 1.3);
    let (from, to, way) = ((56, 22), on_ring(ring), part(t, 0.0, 0.6));
    let between = |a: i32, b: i32| a + ((b - a) as f32 * way).round() as i32;
    Lesson {
        ring,
        opened: part(t, 2.1, 0.25),
        typed: part(t, 2.5, 0.8),
        pointer: (between(from.0, to.0), between(from.1, to.1)),
    }
}
/// Seconds until the lesson looks different.
fn lesson_waits(age: f64) -> f64 {
    let t = age.rem_euclid(ROUND_S);
    if t < RESTS_S { FRAME_S } else { (ROUND_S - t).max(FRAME_S) }
}
/// An arrow whose tip is at (0, 0).
fn arrow() -> impl Iterator<Item = Cell> {
    let rows = [1, 2, 3, 4, 5, 6, 7, 4].into_iter().zip(0..);
    let head = rows.flat_map(|(wide, y)| (0..wide).map(move |x| (x, y)));
    head.chain([(0, 8), (3, 8), (4, 8), (3, 9), (4, 9)])
}

/// Draws the lesson; `age`: seconds since it began, None for the still picture. Asks for its next picture.
pub(crate) fn show_lesson(ui: &mut Ui, age: Option<f64>) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(WIDE as f32, HIGH as f32) * CELL, Sense::hover());
    let about = "Drawing: the pointer draws a ring around a word, and a box for your question opens.";
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Image, true, about));
    let age = age.filter(|age| *age < LESSON_S);
    if let Some(age) = age {
        ui.ctx().request_repaint_after_secs(lesson_waits(age) as f32);
    }
    let (now, painter, origin) = (lesson(age), ui.painter_at(rect), rect.min);
    let at = |c: Cell| origin + vec2(c.0 as f32, c.1 as f32) * CELL;
    painter.rect_filled(rect, 6.0, theme::BG);
    // The other words of the page.
    for (y, words) in
        [(3, vec![4..14, 16..31, 33..52, 54..66]), (11, vec![42..55, 57..73]), (19, vec![4..23, 25..36])]
    {
        cells(
            &painter,
            origin,
            words.into_iter().flatten().flat_map(|x| [(x, y), (x, y + 1)]),
            theme::BORDER_A,
        );
    }
    painter.text(
        at(WORD_AT) + Vec2::splat(1.0),
        Align2::CENTER_CENTER,
        WORD,
        theme::font(theme::BODY),
        theme::TEXT,
    );
    let steps = (now.ring * 90.0) as i32;
    let mut ring: Vec<Cell> = (0..steps).map(|i| on_ring(i as f32 / 90.0)).collect();
    ring.dedup();
    cells(&painter, origin, ring, theme::WHITE);
    if now.opened > 0.0 {
        let low = 17 + (12.0 * now.opened) as i32;
        let frame = Rect::from_min_max(at((38, 16)), at((77, low)));
        painter.rect_filled(frame, 0.0, theme::PANEL2);
        let sides = (16..=low).flat_map(|y| [(38, y), (77, y)]);
        cells(&painter, origin, (39..77).flat_map(|x| [(x, 16), (x, low)]).chain(sides), theme::PRI);
    }
    if now.typed > 0.0 {
        let words = &QUESTION[..(now.typed * QUESTION.len() as f32).ceil() as usize];
        painter.text(at((42, 23)), Align2::LEFT_CENTER, words, theme::font(theme::BODY), theme::TEXT_BRIGHT);
    }
    let tip = |(x, y): Cell| (x + now.pointer.0, y + now.pointer.1);
    let bed = arrow().map(tip).flat_map(|(x, y)| [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)]);
    for (x, y) in bed {
        painter.rect_filled(Rect::from_min_size(at((x, y)), Vec2::splat(CELL)), 0.0, theme::DARK);
    }
    cells(&painter, origin, arrow().map(tip), theme::WHITE);
    response
}

// ---- a finished step ----
/// After this the tick is still.
pub(crate) const TICK_S: f64 = 0.9;
/// In the order of a pen, in a square of 11 cells.
const TICK: [Cell; 8] = [(3, 5), (4, 6), (5, 7), (6, 6), (7, 5), (8, 4), (9, 3), (10, 2)];

/// The tick, then a few dots that fly off a little and stay.
fn tick(age: f64) -> (Vec<Cell>, Vec<Cell>) {
    let drawn = (part(age, 0.0, 0.4) * TICK.len() as f32).ceil() as usize;
    let far = part(age, 0.4, TICK_S - 0.4);
    let dot = |turn: f32| {
        let (s, c) = (turn * TAU).sin_cos();
        let reach = 2.5 + 3.0 * far;
        (6 + (reach * c).round() as i32, 5 + (reach * s).round() as i32)
    };
    let dots = [0.02, 0.23, 0.4, 0.55, 0.74].map(dot);
    let dots = if far > 0.0 { dots.to_vec() } else { vec![] };
    (TICK[..drawn].to_vec(), dots)
}
/// `still`: at once as it ends.
pub(crate) fn show_tick(ui: &mut Ui, age: f64, still: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(12.0 * CELL), Sense::hover());
    if !still && age < TICK_S {
        ui.ctx().request_repaint_after_secs(FRAME_S as f32);
    }
    let (tick, dots) = tick(if still { TICK_S } else { age });
    cells(ui.painter(), rect.min, dots, theme::PRI_DIM);
    cells(ui.painter(), rect.min, tick, theme::WHITE);
}

// ---- small signs in a list, in a square of 5 cells ----
pub(crate) const FOUND: [Cell; 5] = [(0, 2), (1, 3), (2, 2), (3, 1), (4, 0)];
pub(crate) const DOT: [Cell; 9] = [(1, 1), (2, 1), (3, 1), (1, 2), (2, 2), (3, 2), (1, 3), (2, 3), (3, 3)];
pub(crate) const HOLLOW: [Cell; 8] = [(1, 1), (2, 1), (3, 1), (1, 2), (3, 2), (1, 3), (2, 3), (3, 3)];
pub(crate) const POINT: [Cell; 1] = [(2, 2)];
pub(crate) fn pixels(ui: &mut Ui, sign: &[Cell], colour: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(5.0 * CELL), Sense::hover());
    cells(ui.painter(), rect.min, sign.iter().copied(), colour);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lesson_draws_the_ring_first_then_opens_the_box_then_rests() {
        let at = |t| lesson(Some(t));
        assert_eq!((at(0.0).ring, at(0.0).opened, at(0.0).typed), (0.0, 0.0, 0.0));
        assert!(at(1.3).ring > 0.3 && at(1.3).ring < 0.7 && at(1.3).opened == 0.0);
        assert_eq!(at(1.3).pointer, on_ring(at(1.3).ring), "the pointer draws it");
        assert!(
            at(2.05).ring == 1.0 && at(2.05).opened == 0.0 && at(2.4).opened == 1.0 && at(2.4).typed == 0.0
        );
        let end = Lesson { ring: 1.0, opened: 1.0, typed: 1.0, pointer: on_ring(1.0) };
        assert_eq!((at(RESTS_S), at(ROUND_S - 0.01), lesson(None)), (end, end, end));
        assert_eq!(at(ROUND_S), at(0.0), "and again");
        // While it rests nothing is drawn until the next round.
        assert_eq!(lesson_waits(1.0), FRAME_S);
        assert!((lesson_waits(ROUND_S + RESTS_S) - (ROUND_S - RESTS_S)).abs() < 1e-9);
    }

    #[test]
    fn the_lesson_stays_on_its_paper() {
        let inside = |(x, y): Cell| (0..WIDE).contains(&x) && (0..HIGH).contains(&y);
        for i in 0..110 {
            let p = lesson(Some(f64::from(i) * 0.05)).pointer;
            assert!(arrow().all(|(x, y)| inside((x + p.0, y + p.1))), "{p:?}");
        }
        assert!((0..90).all(|i| inside(on_ring(i as f32 / 90.0))));
    }

    #[test]
    fn the_tick_draws_itself_and_then_the_dots_come() {
        assert_eq!(tick(0.0), (vec![], vec![]));
        let (half, none) = tick(0.2);
        assert_eq!((half.len(), none.len()), (4, 0));
        let (all, dots) = tick(TICK_S);
        assert_eq!((all.len(), dots.len()), (8, 5));
        assert_eq!(tick(60.0), (all.clone(), dots.clone()), "still from then on");
        assert!(all.iter().chain(&dots).all(|(x, y)| (0..12).contains(x) && (0..12).contains(y)));
        assert!(!dots.iter().any(|d| all.contains(d)), "{dots:?}");
    }
}
