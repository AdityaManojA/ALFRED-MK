//! Shapes as square cells on one grid for the whole desktop, and where boxes go. Pure.
use std::collections::BTreeSet;
use std::f32::consts::{PI, TAU};

use egui::{Color32, Pos2, Rect, Vec2, pos2, vec2};

/// The pitch of the grid. A lit square is 2 pt, so it is whole pixels at 1x and at 2x.
pub(crate) const CELL: f32 = 3.0;
pub(crate) const LIT: f32 = 2.0;

/// On the grid of the desktop: `cell * CELL` is its top left.
pub(crate) type Cell = (i32, i32);

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Prim {
    /// `size` is LIT for a square with a gap, CELL for a closed surface.
    Cells {
        at: Vec<Cell>,
        size: f32,
        colour: Color32,
        glow: bool,
    },
    Fill {
        rect: Rect,
        colour: Color32,
    },
    Text {
        at: Pos2,
        text: String,
        size: f32,
        colour: Color32,
        bold: bool,
    },
    /// Only what lies in `rect` is seen.
    Clip {
        rect: Rect,
        of: Vec<Prim>,
    },
}

pub(crate) fn cell(p: Pos2) -> Cell {
    ((p.x / CELL).floor() as i32, (p.y / CELL).floor() as i32)
}
pub(crate) fn centre(c: Cell) -> Pos2 {
    pos2((c.0 as f32 + 0.5) * CELL, (c.1 as f32 + 0.5) * CELL)
}
/// The smallest rectangle of whole cells around `r`.
pub(crate) fn snap(r: Rect) -> Rect {
    Rect::from_min_max((r.min / CELL).floor() * CELL, (r.max / CELL).ceil() * CELL)
}
/// (left, top, right, bottom) in cells, the last two not included.
fn bounds(r: Rect) -> (i32, i32, i32, i32) {
    let ((x0, y0), (x1, y1)) = (cell(r.min + Vec2::splat(0.1)), cell(r.max + Vec2::splat(0.1)));
    (x0, y0, x1, y1)
}
pub(crate) fn cells_in(r: Rect) -> impl Iterator<Item = Cell> {
    let (x0, y0, x1, y1) = bounds(r);
    (y0..y1).flat_map(move |y| (x0..x1).map(move |x| (x, y)))
}

/// A band around the edge of `r`, `thick` cells wide, in drawing order: clockwise from the top left.
fn band(r: Rect, radius: f32, thick: i32) -> Vec<Cell> {
    let (r, reach) = (snap(r), thick as f32 * CELL / 2.0);
    let (c, half) = (r.center(), r.size() / 2.0);
    let radius = radius.min(half.min_elem());
    // Signed distance to a rounded box, the textbook formula.
    let off = |p: Pos2| {
        let q = (p - c).abs() - half + Vec2::splat(radius);
        q.max(Vec2::ZERO).length() + q.max_elem().min(0.0) - radius
    };
    let (x0, y0, x1, y1) = bounds(r);
    let corner = (radius / CELL).ceil() as i32 + thick;
    let mut cells = vec![];
    for y in y0 - thick..y1 + thick {
        // Between the corners only the two sides can be lit: a window-sized ring stays cheap.
        let sides = y > y0 + corner && y < y1 - corner && x1 - x0 > 2 * thick;
        let spans = if sides {
            [x0 - thick..x0 + thick, x1 - thick..x1 + thick]
        } else {
            [x0 - thick..x1 + thick, 0..0]
        };
        cells.extend(spans.into_iter().flatten().map(|x| (x, y)).filter(|k| off(centre(*k)).abs() < reach));
    }
    let turn = |k: &Cell| {
        let d = (centre(*k) - c) / half;
        (d.y.atan2(d.x) + 0.75 * PI).rem_euclid(TAU)
    };
    cells.sort_by(|a, b| turn(a).total_cmp(&turn(b)));
    cells
}
/// `at` for an outline around it: what lies at an edge of the screen is outlined just inside.
pub(crate) fn framed(at: Rect, screen: Rect) -> Rect {
    let room = Rect::from_min_max((screen.min / CELL).ceil() * CELL, (screen.max / CELL).floor() * CELL);
    let room = room.shrink(3.0 * CELL); // as far as a ring reaches
    Rect::from_min_max(at.min.clamp(room.min, room.max), at.max.clamp(room.min, room.max))
}
/// Two cells thick, about 6 pt outside `at`.
pub(crate) fn ring(at: Rect) -> Vec<Cell> {
    band(at.expand(6.0), 12.0, 2) // a rounder one would cut the control's corners
}
/// One cell thick, square corners, about 6 pt outside `at`.
pub(crate) fn frame(at: Rect) -> Vec<Cell> {
    outline(at.expand(6.0), true)
}
/// The outermost cells inside `r`, clockwise; without the corner cells it looks rounded.
pub(crate) fn outline(r: Rect, corners: bool) -> Vec<Cell> {
    let (x0, y0, x1, y1) = bounds(snap(r));
    let (x1, y1) = (x1 - 1, y1 - 1);
    let mut cells: Vec<Cell> = (x0..x1).map(|x| (x, y0)).collect();
    cells.extend((y0..y1).map(|y| (x1, y)));
    cells.extend((x0 + 1..=x1).rev().map(|x| (x, y1)));
    cells.extend((y0 + 1..=y1).rev().map(|y| (x0, y)));
    if !corners {
        cells.retain(|(x, y)| !((*x == x0 || *x == x1) && (*y == y0 || *y == y1)));
    }
    cells
}

/// A dotted circle, a plus in it and a tick on each side.
pub(crate) fn crosshair(c: Pos2) -> Vec<Cell> {
    let (x, y) = cell(c);
    let mut cells: BTreeSet<Cell> = (-2..=2).flat_map(|i| [(x + i, y), (x, y + i)]).collect();
    cells.extend((0..16).map(|i| {
        let (s, c) = ((i as f32 + 0.5) * TAU / 16.0).sin_cos();
        (x + (c * 5.4).round() as i32, y + (s * 5.4).round() as i32)
    }));
    cells.extend(
        [(7, 0), (8, 0), (-7, 0), (-8, 0), (0, 7), (0, 8), (0, -7), (0, -8)].map(|d| (x + d.0, y + d.1)),
    );
    cells.into_iter().collect()
}
/// A filled circle that thins out towards its edge.
pub(crate) fn orb(c: Pos2, radius: f32) -> Vec<Cell> {
    let box_ = snap(Rect::from_center_size(c, Vec2::splat(2.0 * radius + 2.0 * CELL)));
    let far = |k: Cell| centre(k).distance(c) / radius;
    cells_in(box_).filter(|k| far(*k) <= 1.0 && keep(*k, 1.35 - far(*k))).collect()
}

/// A bowed line from `a` to `b` and a head at `b`, in drawing order.
pub(crate) fn arrow(a: Pos2, b: Pos2) -> Vec<Cell> {
    let way = b - a;
    let bend = a + way / 2.0 + way.rot90() * 0.18;
    let steps = (way.length() / CELL * 2.0).ceil().max(1.0) as i32;
    let at = |t: f32| a.lerp(bend, t).lerp(bend.lerp(b, t), t);
    let mut cells: Vec<Cell> = (0..=steps).map(|i| cell(at(i as f32 / steps as f32))).collect();
    let back = (bend - b).normalized();
    for i in 1..=4 {
        for turn in [0.62f32, -0.62] {
            let (s, c) = turn.sin_cos();
            let side = vec2(back.x * c - back.y * s, back.x * s + back.y * c);
            cells.push(cell(b + side * (i as f32 * CELL)));
        }
    }
    let mut seen = BTreeSet::new();
    cells.retain(|c| seen.insert(*c));
    cells
}

/// Tail and tip of an arrow at `at`, from the side where the screen has more room.
pub(crate) fn arrow_to(at: Rect, screen: Rect) -> (Pos2, Pos2) {
    let (room, c, mid) = (screen.shrink(4.0 * CELL), at.center(), screen.center());
    let way = vec2(if c.x > mid.x { -1.0 } else { 1.0 }, if c.y > mid.y { -1.0 } else { 1.0 });
    let to = (c + vec2(0.0, way.y * (at.height() / 2.0 + 6.0))).clamp(room.min, room.max);
    ((to + way * vec2(120.0, 90.0)).clamp(room.min, room.max), to)
}

/// `cells` and their neighbours: the dark bed that keeps light cells visible on a white page.
pub(crate) fn bed(cells: &[Cell]) -> Vec<Cell> {
    let all: BTreeSet<Cell> = cells
        .iter()
        .flat_map(|(x, y)| (-1..=1).flat_map(move |i| (-1..=1).map(move |j| (x + i, y + j))))
        .collect();
    all.into_iter().collect()
}
/// Whether a cell is lit when `share` of a surface is: a 4x4 ordered dither.
pub(crate) fn keep(c: Cell, share: f32) -> bool {
    const ORDER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
    let level = ORDER[c.1.rem_euclid(4) as usize][c.0.rem_euclid(4) as usize];
    (f32::from(level) + 0.5) / 16.0 < share
}

/// A box of whole cells as close to `want` as the screen allows.
pub(crate) fn inside(size: Vec2, want: Pos2, screen: Rect) -> Rect {
    let size = (size / CELL).ceil() * CELL;
    let first = (screen.min / CELL).ceil() * CELL;
    let last = ((screen.max / CELL).floor() * CELL - size).max(first);
    Rect::from_min_size(((want / CELL).floor() * CELL).clamp(first, last), size)
}
/// Above the top left of a ring around `at`; below it when there is no room; else in its corner.
pub(crate) fn place_tag(size: Vec2, at: Rect, screen: Rect) -> Rect {
    let r = snap(at.expand(6.0)).expand(2.0 * CELL);
    let above = r.min.y - size.y;
    let want = match () {
        _ if above >= screen.min.y => pos2(r.min.x + CELL, above),
        _ if r.max.y + size.y <= screen.max.y => pos2(r.min.x + CELL, r.max.y),
        _ => at.min + Vec2::splat(2.0 * CELL),
    };
    inside(size, want, screen)
}
/// Right, left, below, then above `beside`, clear of it and of the caption; else the top right.
pub(crate) fn place_card(size: Vec2, beside: Option<Rect>, screen: Rect) -> Rect {
    const GAP: f32 = 42.0;
    let room = Rect::from_min_max(screen.min + vec2(12.0, 42.0), screen.max - vec2(12.0, 110.0));
    let places = beside.into_iter().flat_map(|b| {
        [
            pos2(b.max.x + GAP, b.min.y),
            pos2(b.min.x - GAP - size.x, b.min.y),
            pos2(b.min.x, b.max.y + GAP),
            pos2(b.min.x, b.min.y - GAP - size.y),
        ]
        .map(|want| (inside(size, want, room), b.expand(GAP / 2.0)))
    });
    let free =
        places.into_iter().find(|(card, b)| room.expand(CELL).contains_rect(*card) && !card.intersects(*b));
    free.map_or_else(|| inside(size, pos2(room.max.x, room.min.y), room), |(card, _)| card)
}
/// As `place_card`, but also clear of the cards that are `taken`; when no place is left, a step
/// further down and left for each of them.
pub(crate) fn place_free(size: Vec2, beside: Option<Rect>, taken: &[Rect], screen: Rect) -> Rect {
    const GAP: f32 = 12.0;
    let free = |r: &Rect| {
        !taken.iter().any(|t| t.expand(GAP).intersects(*r)) && !beside.is_some_and(|b| b.intersects(*r))
    };
    let first = place_card(size, beside, screen);
    if free(&first) {
        return first;
    }
    let room = Rect::from_min_max(screen.min + vec2(12.0, 42.0), screen.max - vec2(12.0, 110.0));
    let (across, down) = ((room.width() - first.width()).max(0.0), (room.height() - first.height()).max(0.0));
    let steps = |of: f32| (0..=(of / 30.0) as i32).map(|i| i as f32 * 30.0);
    let spots = steps(across).flat_map(|x| steps(down).map(move |y| (x, y)));
    let mut spots =
        spots.map(|(x, y)| inside(size, pos2(room.max.x - first.width() - x, room.min.y + y), room));
    let step = taken.len() as f32 * 24.0;
    spots.find(free).unwrap_or_else(|| inside(size, first.min + vec2(-step, step), room))
}

/// A straight line of cells, both ends included.
pub(crate) fn line(a: Cell, b: Cell) -> Vec<Cell> {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let steps = dx.abs().max(dy.abs()).max(1);
    let at = |d: i32, i: i32| (d as f32 * i as f32 / steps as f32).round() as i32;
    (0..=steps).map(|i| (a.0 + at(dx, i), a.1 + at(dy, i))).collect()
}
/// The same picture `by` whole cells further.
pub(crate) fn shift(prim: Prim, by: Cell) -> Prim {
    let way = vec2(by.0 as f32, by.1 as f32) * CELL;
    match prim {
        Prim::Cells { at, size, colour, glow } => {
            Prim::Cells { at: at.into_iter().map(|k| (k.0 + by.0, k.1 + by.1)).collect(), size, colour, glow }
        }
        Prim::Fill { rect, colour } => Prim::Fill { rect: rect.translate(way), colour },
        Prim::Text { at, text, size, colour, bold } => Prim::Text { at: at + way, text, size, colour, bold },
        Prim::Clip { rect, of } => {
            Prim::Clip { rect: rect.translate(way), of: of.into_iter().map(|p| shift(p, by)).collect() }
        }
    }
}
