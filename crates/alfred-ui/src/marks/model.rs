//! A molecule or a wire model on a card: from points in space to cells. Pure.
use std::collections::BTreeMap;

use alfred_ui_kit::theme;
use egui::{Color32, Pos2, Vec2, pos2, vec2};

use super::draw::{self, CELL, Cell, LIT};
use super::scene::{Ink, LINE};
use super::sheets::{Measure, Sheet};

type Point = [f32; 3];
/// How it is seen first: turned to the left, so that its front comes past, and a little from above. In radians.
pub(crate) const START: Vec2 = vec2(-0.5, 0.35);
/// It turns by itself so fast, and for so long.
pub(crate) const SPEED: f32 = 0.35;
pub(crate) const TURN_S: f64 = 30.0;
/// Radians for a point of dragging.
pub(crate) const GRIP: f32 = 0.01;
/// The eye is so far from the middle; the model reaches 1.
const EYE: f32 = 3.5;
/// The height of the picture while nobody resized the card.
const TALL: f32 = 300.0;
/// The largest ball.
const BALL: f32 = 16.0;

/// Where `p` is seen when the model is turned by `turn` (right, down), and how near it is: 1 to -1.
pub(crate) fn project(p: Point, turn: Vec2) -> (Pos2, f32) {
    let ((s, c), [x, y, z]) = (turn.x.sin_cos(), p);
    let (x, z) = (x * c + z * s, z * c - x * s);
    let (s, c) = turn.y.sin_cos();
    let (y, z) = (y * c - z * s, y * s + z * c);
    let near = EYE / (EYE - z);
    (pos2(x * near, -y * near), z)
}
/// 0 is at the back, 2 in front.
fn layer(near: f32) -> usize {
    usize::from(near > -0.2) + usize::from(near > 0.25)
}

pub(crate) fn sheet(
    points: &[Point],
    names: &[String],
    lines: &[(usize, usize, u8)],
    room: Vec2,
    turn: Vec2,
    measure: Measure,
) -> Sheet {
    let size = vec2(room.x, if room.y > 0.0 { room.y } else { TALL });
    let margin = if names.is_empty() { CELL } else { (BALL * 1.4 + CELL).min(size.min_elem() / 5.0) };
    // The nearest point of a ball around the model is seen at 1.05.
    let scale = ((size.min_elem() / 2.0 - margin) / 1.05).max(CELL);
    let middle = draw::centre(draw::cell((size / 2.0).to_pos2()));
    let seen: Vec<(Pos2, f32)> = points
        .iter()
        .map(|p| {
            let (at, near) = project(*p, turn);
            (middle + at.to_vec2() * scale, near)
        })
        .collect();
    let ends = |l: &(usize, usize, u8)| Some((*seen.get(l.0)?, *seen.get(l.1)?));
    let mut ink = Ink { out: vec![], left: 1.0 };
    if names.is_empty() {
        wires(&mut ink, lines.iter().filter_map(ends));
    } else {
        let long = |l: &(usize, usize, u8)| {
            let (a, b) = (points.get(l.0)?, points.get(l.1)?);
            Some((0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f32>().sqrt())
        };
        let shortest = lines.iter().filter_map(long).fold(f32::MAX, f32::min);
        let ball = (shortest * scale * 0.36).clamp(2.5 * CELL, BALL);
        let radius = |i: usize| {
            let near = EYE / (EYE - seen[i].1);
            ball * near * if names[i] == "H" { 0.8 } else { 1.0 }
        };
        // From the back to the front.
        let mut order: Vec<(f32, Result<usize, usize>)> =
            (0..seen.len().min(names.len())).map(|i| (seen[i].1, Ok(i))).collect();
        let bonds = lines.iter().enumerate().filter_map(|(i, l)| Some((i, ends(l)?)));
        order.extend(bonds.map(|(i, (a, b))| ((a.1 + b.1) / 2.0, Err(i))));
        order.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (near, what) in order {
            let level = layer(near);
            match what {
                Ok(i) => atom(&mut ink, seen[i].0, radius(i), &names[i], level, measure),
                Err(i) => {
                    let (a, b, count) = lines[i];
                    let ((from, _), (to, _)) = (seen[a], seen[b]);
                    let side = (to - from).normalized().rot90() * 1.3 * CELL;
                    let mut cells = vec![];
                    for k in 0..count {
                        let off = side * (2.0 * f32::from(k) - f32::from(count - 1));
                        cells.extend(draw::line(draw::cell(from + off), draw::cell(to + off)));
                    }
                    let (one, two) = (radius(a), radius(b));
                    cells.retain(|k| {
                        let at = draw::centre(*k);
                        at.distance(from) > one && at.distance(to) > two
                    });
                    ink.cells(cells, LIT, [theme::BORDER_B, theme::PRI_DIM, theme::PRI][level], false);
                }
            }
        }
    }
    Sheet { size, prims: ink.out, ..Sheet::default() }
}

/// What is behind is dimmer, and what is in front covers it.
fn wires(ink: &mut Ink, lines: impl Iterator<Item = ((Pos2, f32), (Pos2, f32))>) {
    let mut cells: BTreeMap<Cell, usize> = BTreeMap::new();
    for ((a, near), (b, far)) in lines {
        let way = draw::line(draw::cell(a), draw::cell(b));
        let last = (way.len() - 1).max(1) as f32;
        for (i, k) in way.into_iter().enumerate() {
            let level = layer(near + (far - near) * i as f32 / last);
            cells.entry(k).and_modify(|l| *l = level.max(*l)).or_insert(level);
        }
    }
    for (level, colour) in [theme::BORDER_B, theme::PRI_DIM, theme::WHITE].into_iter().enumerate() {
        ink.cells(cells.iter().filter(|c| *c.1 == level).map(|c| *c.0).collect(), LIT, colour, false);
    }
}

/// A ball with its letters: carbon and hydrogen dark, all others light.
fn atom(ink: &mut Ink, at: Pos2, radius: f32, name: &str, level: usize, measure: Measure) {
    let at = draw::centre(draw::cell(at));
    let all = draw::cells_in(draw::snap(egui::Rect::from_center_size(at, Vec2::splat(2.0 * radius + CELL))));
    let (inner, edge): (Vec<Cell>, Vec<Cell>) = all
        .filter(|k| draw::centre(*k).distance(at) <= radius)
        .partition(|k| draw::centre(*k).distance(at) <= radius - CELL);
    let rim = [theme::BORDER_B, theme::PRI_DIM, theme::WHITE][level];
    let (fill, letters): (Color32, Color32) = if matches!(name, "C" | "H") {
        (theme::PANEL2, [theme::PRI_DIM, theme::PRI, theme::TEXT_BRIGHT][level])
    } else {
        ([theme::PRI_DIM, theme::ACC2, theme::WHITE][level], theme::DARK)
    };
    ink.cells(inner, CELL, fill, false);
    ink.cells(edge, CELL, rim, false);
    let size = (radius * 0.95).clamp(8.0, 15.0);
    let wide = measure(name, size, true);
    ink.text(at - vec2(wide / 2.0, size * LINE * 0.48), name.into(), size, letters, true);
}

#[cfg(test)]
mod tests {
    use super::super::draw::Prim;
    use super::*;
    use egui::Rect;

    fn width(text: &str, size: f32, _bold: bool) -> f32 {
        text.chars().count() as f32 * size * 0.6
    }

    #[test]
    fn a_point_is_seen_where_it_belongs() {
        let near = |p: Point, turn: Vec2, x: f32, y: f32, z: f32| {
            let (at, depth) = project(p, turn);
            assert!(
                at.distance(pos2(x, y)) < 1e-3 && (depth - z).abs() < 1e-3,
                "{p:?} {turn:?}: {at:?} {depth}"
            );
        };
        let quarter = std::f32::consts::FRAC_PI_2;
        near([0.0; 3], START, 0.0, 0.0, 0.0);
        near([1.0, 0.0, 0.0], Vec2::ZERO, 1.0, 0.0, 0.0);
        near([0.0, 1.0, 0.0], Vec2::ZERO, 0.0, -1.0, 0.0); // up on the screen
        near([0.0, 0.0, 1.0], Vec2::ZERO, 0.0, 0.0, 1.0);
        near([0.0, 0.0, 1.0], vec2(quarter, 0.0), 1.0, 0.0, 0.0); // the front goes to the right
        near([0.0, 0.0, 1.0], vec2(0.0, quarter), 0.0, 1.0, 0.0); // and down
        let front = project([0.5, 0.0, 0.5], Vec2::ZERO).0.x;
        assert!(front > project([0.5, 0.0, -0.5], Vec2::ZERO).0.x, "what is near is larger");
        for i in 0..200 {
            let (s, c) = (i as f32 * 0.37).sin_cos();
            let at = project([c * 0.6, 0.8, s * 0.6], vec2(i as f32 * 0.1, i as f32 * 0.07)).0;
            assert!(at.to_vec2().length() < 1.05);
        }
    }

    #[test]
    fn it_stays_on_its_card_and_what_is_behind_is_dimmer() {
        let corner = |i: usize| [0, 1, 2].map(|k| if i >> k & 1 == 0 { -0.577 } else { 0.577 });
        let cube: Vec<Point> = (0..8).map(corner).collect();
        let edges = (0..8usize).flat_map(|a| (0..3).map(move |k| (a, a | 1 << k, 1))).filter(|l| l.0 != l.1);
        let edges: Vec<_> = edges.collect();
        assert_eq!(edges.len(), 12);
        let names: Vec<String> = ["C", "H", "O", "Cl", "C", "C", "N", "H"].map(String::from).into();
        for names in [vec![], names] {
            for room in [vec2(380.0, 0.0), vec2(300.0, 60.0), vec2(1500.0, 900.0)] {
                for turn in 0..12 {
                    let turn = vec2(turn as f32 * 0.5, turn as f32 * 0.3);
                    let s = sheet(&cube, &names, &edges, room, turn, &width);
                    let page = Rect::from_min_size(Pos2::ZERO, s.size).expand(CELL);
                    let cells = s
                        .prims
                        .iter()
                        .filter_map(|p| if let Prim::Cells { at, .. } = p { Some(at) } else { None });
                    assert!(cells.flatten().all(|k| page.contains(draw::centre(*k))), "{room:?} {turn:?}");
                    let texts = s.prims.iter().filter(|p| matches!(p, Prim::Text { .. })).count();
                    assert_eq!(texts, names.len());
                }
            }
        }
        let s = sheet(&cube, &[], &edges, vec2(380.0, 0.0), START, &width);
        let shades = s
            .prims
            .iter()
            .filter_map(|p| if let Prim::Cells { colour, .. } = p { Some(colour.r()) } else { None });
        assert_eq!(shades.collect::<Vec<_>>(), [0x5a, 0x8c, 0xf5]);
        // A line to nowhere is left out; a single atom is drawn.
        assert!(
            sheet(&cube[..1], &["He".into()], &[(0, 9, 1)], vec2(300.0, 200.0), START, &width).prims.len()
                == 3
        );
        assert!(sheet(&[], &[], &[(0, 1, 1)], vec2(300.0, 200.0), START, &width).prims.is_empty());
    }

    #[test]
    fn a_double_bond_is_two_lines() {
        let cells = |order| {
            let two = [[-1.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
            let s = sheet(
                &two,
                &["O".into(), "O".into()],
                &[(0, 1, order)],
                vec2(300.0, 300.0),
                Vec2::ZERO,
                &width,
            );
            let bond = s.prims.iter().find_map(|p| match p {
                Prim::Cells { at, size: LIT, .. } => Some(at.clone()),
                _ => None,
            });
            bond.unwrap().into_iter().map(|k| k.1).collect::<std::collections::BTreeSet<_>>().len()
        };
        assert_eq!([cells(1), cells(2), cells(3)], [1, 2, 3]);
    }
}
