//! Where the boxes and arrows of a diagram go: layers from top to bottom. Arrows run only in the
//! channels between the layers and in lanes on the right, so none crosses a box. Pure.
use egui::{Pos2, Rect, Vec2, pos2, vec2};

use super::draw::CELL;

const GAP: f32 = 8.0 * CELL;
/// Room that an arrow takes when it passes a layer without a stop there.
const PASS: f32 = 4.0 * CELL;
const LANE: f32 = 6.0 * CELL;

pub(crate) struct Line {
    /// Corners from the start to the tip.
    pub(crate) points: Vec<Pos2>,
    pub(crate) label: Option<Rect>,
}
pub(crate) struct Flow {
    pub(crate) size: Vec2,
    pub(crate) boxes: Vec<Rect>,
    /// One for each edge, in their order.
    pub(crate) lines: Vec<Line>,
}

/// The way of one arrow through one channel.
struct Hop {
    edge: usize,
    channel: usize,
    /// Where it touches the top and the bottom of the channel; None at a lane.
    top: Option<f32>,
    bottom: Option<f32>,
    from: f32,
    to: f32,
    /// Its label, x only; without one the width is 0.
    label: Rect,
    row: usize,
}
impl Hop {
    fn straight(&self) -> bool {
        self.from == self.to
    }
    fn span(&self) -> (f32, f32) {
        let (mut a, mut b) = (self.from.min(self.to), self.from.max(self.to));
        if self.label.width() > 0.0 {
            (a, b) = (a.min(self.label.min.x), b.max(self.label.max.x));
        }
        (a - 2.0 * CELL, b + 2.0 * CELL)
    }
    /// Must turn above `other`: otherwise the two would look like one line.
    fn above(&self, other: &Hop) -> bool {
        let same = |a: Option<f32>, b: Option<f32>| matches!((a, b), (Some(a), Some(b)) if (a - b).abs() <= 2.0 * CELL);
        self.edge != other.edge
            && (same(self.top, other.bottom)
                || (same(self.top, other.top) && !self.straight() && other.straight()))
    }
}

/// Edges that lead back to where the walk came from.
fn backward(count: usize, edges: &[(usize, usize)]) -> Vec<bool> {
    fn walk(at: usize, edges: &[(usize, usize)], state: &mut [u8], back: &mut [bool]) {
        state[at] = 1;
        for (i, (_, to)) in edges.iter().enumerate().filter(|(_, e)| e.0 == at) {
            match state[*to] {
                0 => walk(*to, edges, state, back),
                1 => back[i] = true,
                _ => {}
            }
        }
        state[at] = 2;
    }
    let (mut state, mut back) = (vec![0; count], vec![false; edges.len()]);
    let mut starts: Vec<usize> = (0..count).collect();
    starts.sort_by_key(|n| edges.iter().any(|e| e.1 == *n)); // those that nothing leads to first
    for n in starts {
        if state[n] == 0 {
            walk(n, edges, &mut state, &mut back);
        }
    }
    back
}

/// `sizes` of the boxes; `edges` as (from, to, size of the label or zero).
pub(crate) fn lay_out(sizes: &[Vec2], edges: &[(usize, usize, Vec2)]) -> Flow {
    let count = sizes.len();
    let ends: Vec<(usize, usize)> = edges.iter().map(|e| (e.0, e.1)).collect();
    let back = backward(count, &ends);
    let mut layer = vec![0usize; count];
    for _ in 0..count {
        for (i, (a, b)) in ends.iter().enumerate() {
            if !back[i] {
                layer[*b] = layer[*b].max(layer[*a] + 1);
            }
        }
    }
    let depth = layer.iter().max().map_or(0, |l| l + 1);

    // Every layer an arrow passes gets a stop for it.
    let even = |v: f32| (v / (2.0 * CELL)).ceil() * 2.0 * CELL;
    let mut wide: Vec<f32> = sizes.iter().map(|s| even(s.x)).collect();
    let mut rows: Vec<Vec<usize>> = vec![vec![]; depth];
    (0..count).for_each(|n| rows[layer[n]].push(n));
    let mut chains: Vec<Vec<usize>> = vec![];
    for (i, (a, b)) in ends.iter().enumerate() {
        let mut chain = vec![*a];
        if !back[i] {
            for row in &mut rows[layer[*a] + 1..layer[*b]] {
                row.push(wide.len());
                chain.push(wide.len());
                wide.push(PASS);
            }
            chain.push(*b);
        }
        chains.push(chain);
    }
    let (mut up, mut down) = (vec![vec![]; wide.len()], vec![vec![]; wide.len()]);
    for pair in chains.iter().flat_map(|c| c.windows(2)) {
        down[pair[0]].push(pair[1]);
        up[pair[1]].push(pair[0]);
    }

    let mut x = vec![0.0f32; wide.len()];
    let pack = |row: &[usize], x: &mut [f32]| {
        let all: f32 = row.iter().map(|n| wide[*n] + GAP).sum();
        let mut at = -all / 2.0;
        for n in row {
            x[*n] = at + (wide[*n] + GAP) / 2.0;
            at += wide[*n] + GAP;
        }
    };
    let mean = |of: &[usize], x: &[f32], or: f32| {
        if of.is_empty() { or } else { of.iter().map(|n| x[*n]).sum::<f32>() / of.len() as f32 }
    };
    rows.iter().for_each(|row| pack(row, &mut x));
    // First the order in each layer, by the middle of what it hangs on; then the places.
    for sweep in 0..16 {
        let (falling, sorting) = (sweep % 2 == 0, sweep < 8);
        for i in 0..depth {
            let row = &mut rows[if falling { i } else { depth - 1 - i }];
            let near = if falling { &up } else { &down };
            let want: Vec<f32> = (0..wide.len()).map(|n| mean(&near[n], &x, x[n])).collect();
            if sorting {
                row.sort_by(|a, b| want[*a].total_cmp(&want[*b]));
                pack(row, &mut x);
                continue;
            }
            // As close to the wish as the neighbours allow, pushed from the left and from the right.
            let apart = |a: usize, b: usize| (wide[a] + wide[b]) / 2.0 + GAP;
            let mut left: Vec<f32> = row.iter().map(|n| want[*n]).collect();
            let mut right = left.clone();
            for k in 1..row.len() {
                left[k] = left[k].max(left[k - 1] + apart(row[k - 1], row[k]));
            }
            for k in (1..row.len()).rev() {
                right[k - 1] = right[k - 1].min(right[k] - apart(row[k - 1], row[k]));
            }
            for (k, n) in row.iter().enumerate() {
                x[*n] = (left[k] + right[k]) / 2.0;
            }
        }
    }
    x.iter_mut().for_each(|x| *x = (*x / CELL).round() * CELL);
    let edge_of_all = (0..wide.len()).map(|n| x[n] + wide[n] / 2.0).fold(0.0, f32::max);

    let mut hops: Vec<Hop> = vec![];
    let mut lanes = 0;
    for (i, chain) in chains.iter().enumerate() {
        let (a, b) = ends[i];
        let mut add = |channel, top: Option<f32>, bottom: Option<f32>, lane: f32, size: Vec2| {
            let (from, to) = (top.unwrap_or(lane), bottom.unwrap_or(lane));
            // On the line when it is long enough, else outside its second corner.
            let middle = if from == to || (from - to).abs() > size.x + 6.0 * CELL {
                (from + to) / 2.0
            } else {
                to + (to - from).signum() * (size.x / 2.0 + 2.0 * CELL)
            };
            let label = Rect::from_center_size(pos2(middle, 0.0), size);
            hops.push(Hop { edge: i, channel, top, bottom, from, to, label, row: 0 });
        };
        if back[i] {
            lanes += 1;
            let lane = ((edge_of_all / CELL).ceil() * CELL) + LANE * lanes as f32;
            add(layer[a] + 1, Some(x[a]), None, lane, edges[i].2);
            add(layer[b], None, Some(x[b]), lane, Vec2::ZERO);
            continue;
        }
        for (k, pair) in chain.windows(2).enumerate() {
            let (from, mut to) = (x[pair[0]], x[pair[1]]);
            if pair[1] < count && (from - to).abs() <= 2.0 * CELL {
                to = from; // no kink for a hair's breadth
            }
            let size = if k == 0 { edges[i].2 } else { Vec2::ZERO };
            add(layer[a] + k + 1, Some(from), Some(to), 0.0, size);
        }
    }

    // A label on a long line keeps clear of the arrows that cross it.
    for i in 0..hops.len() {
        let h = &hops[i];
        let (size, way) = (h.label.size(), h.to - h.from);
        if size.x == 0.0 || way.abs() <= size.x + 6.0 * CELL {
            continue;
        }
        let others = hops.iter().filter(|o| o.channel == h.channel && o.edge != h.edge);
        let stems: Vec<f32> = others.flat_map(|o| [o.top, o.bottom]).flatten().collect();
        let ends = (size.x / 2.0 + 3.0 * CELL) / way.abs();
        let spots = [0.5, 0.35, 0.65, 0.2, 0.8].map(|t: f32| h.from + way * t.clamp(ends, 1.0 - ends));
        let clear = |x: &f32| !stems.iter().any(|s| (s - x).abs() < size.x / 2.0 + CELL);
        let x = spots.into_iter().find(clear).unwrap_or(spots[0]);
        hops[i].label = Rect::from_center_size(pos2(x, 0.0), size);
    }

    // Each hop turns in a row of its channel; those that would touch get rows of their own.
    let mut heights: Vec<Vec<f32>> = vec![vec![]; depth + 1];
    for (channel, tall) in heights.iter_mut().enumerate() {
        let here = |h: &Hop| h.channel == channel && (!h.straight() || h.label.width() > 0.0);
        let mut left: Vec<usize> = (0..hops.len()).filter(|i| here(&hops[*i])).collect();
        let mut placed: Vec<usize> = vec![];
        while !left.is_empty() {
            let first = |i: &usize| !left.iter().any(|o| o != i && hops[*o].above(&hops[*i]));
            let at = left.iter().position(first).unwrap_or(0); // a ring of them: any order is as good
            let i = left.remove(at);
            let (a, b) = hops[i].span();
            let mut row = 0;
            for o in &placed {
                if hops[*o].above(&hops[i]) {
                    row = row.max(hops[*o].row + 1);
                }
            }
            while placed.iter().any(|o| {
                let (c, d) = hops[*o].span();
                hops[*o].row == row && a < d && c < b
            }) {
                row += 1;
            }
            hops[i].row = row;
            tall.resize(tall.len().max(row + 1), 3.0 * CELL);
            tall[row] = tall[row].max((hops[i].label.height() / CELL).ceil() * CELL + CELL);
            placed.push(i);
        }
    }

    // From the top: channel 0, layer 0, channel 1, ...
    let (mut y, mut boxes, mut turns) = (0.0, vec![Rect::ZERO; count], vec![vec![]; depth + 1]);
    for channel in 0..=depth {
        let used = hops.iter().any(|h| h.channel == channel);
        if used {
            y += 3.0 * CELL;
            for tall in &heights[channel] {
                turns[channel].push(((y + tall / 2.0) / CELL).floor() * CELL);
                y += tall;
            }
            y += if channel < depth { 5.0 * CELL } else { 0.0 };
        } else if channel > 0 && channel < depth {
            y += GAP;
        }
        let Some(row) = rows.get(channel) else { break };
        let real = || row.iter().filter(|n| **n < count);
        let tall = real().map(|n| even(sizes[*n].y)).fold(0.0, f32::max);
        for n in real() {
            let size = vec2(wide[*n], even(sizes[*n].y));
            let top = y + ((tall - size.y) / 2.0 / CELL).floor() * CELL;
            boxes[*n] = Rect::from_min_size(pos2(x[*n] - size.x / 2.0, top), size);
        }
        y += tall;
    }

    let mut lines: Vec<Line> = vec![];
    for (i, (a, b)) in ends.iter().enumerate() {
        let mut points = vec![pos2(x[*a], boxes[*a].max.y)];
        let mut label = None;
        for h in hops.iter().filter(|h| h.edge == i) {
            let turn = turns[h.channel].get(h.row).copied().unwrap_or_default();
            if !h.straight() {
                points.extend([pos2(h.from, turn), pos2(h.to, turn)]);
            }
            if h.label.width() > 0.0 {
                label = Some(h.label.translate(vec2(0.0, turn + CELL / 2.0)));
            }
        }
        let last = points.last().map_or(0.0, |p| p.x);
        points.push(pos2(last, boxes[*b].min.y));
        lines.push(Line { points, label });
    }
    let mut all = Rect::NOTHING;
    boxes.iter().for_each(|r| all = all.union(*r));
    for l in &lines {
        l.points.iter().for_each(|p| all.extend_with(*p));
        all = l.label.map_or(all, |r| all.union(r));
    }
    if count == 0 {
        return Flow { size: Vec2::ZERO, boxes, lines };
    }
    let way = -vec2((all.min.x / CELL).floor(), (all.min.y / CELL).floor()) * CELL;
    boxes.iter_mut().for_each(|r| *r = r.translate(way));
    for l in &mut lines {
        l.points.iter_mut().for_each(|p| *p += way);
        l.label = l.label.map(|r| r.translate(way));
    }
    Flow { size: (all.max + way).to_vec2() + Vec2::splat(CELL), boxes, lines }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow(count: usize, edges: &[(usize, usize)], label: Vec2) -> Flow {
        let sizes: Vec<Vec2> = (0..count).map(|i| vec2(60.0 + (i * 37 % 90) as f32, 30.0)).collect();
        let edges: Vec<_> = edges.iter().map(|e| (e.0, e.1, label)).collect();
        lay_out(&sizes, &edges)
    }
    /// What must hold for every diagram.
    fn check(count: usize, edges: &[(usize, usize)]) {
        let f = flow(count, edges, vec2(24.0, 15.0));
        let room = Rect::from_min_size(Pos2::ZERO, f.size).expand(0.1);
        for (i, a) in f.boxes.iter().enumerate() {
            assert!(room.contains_rect(*a), "{edges:?}: box {i} is outside");
            assert!(
                f.boxes[..i].iter().all(|b| !a.expand(3.0).intersects(*b)),
                "{edges:?}: box {i} covers one"
            );
        }
        for (l, (a, b)) in f.lines.iter().zip(edges) {
            assert!(f.boxes[*a].expand(0.1).contains(l.points[0]), "{edges:?}: starts at its box");
            assert!(
                f.boxes[*b].expand(0.1).contains(*l.points.last().unwrap()),
                "{edges:?}: ends at its box"
            );
            for p in l.points.windows(2) {
                assert!(p[0].x == p[1].x || p[0].y == p[1].y, "{edges:?}: only straight pieces");
                let piece = Rect::from_two_pos(p[0], p[1]);
                assert!(room.contains_rect(piece));
                let hit = f.boxes.iter().position(|r| r.shrink(1.0).intersects(piece.expand(0.1)));
                assert_eq!(hit, None, "{edges:?}: {a} -> {b} crosses a box");
            }
            let label = l.label.unwrap();
            assert!(room.contains_rect(label) && f.boxes.iter().all(|r| !r.intersects(label)), "{edges:?}");
        }
        for (i, a) in f.lines.iter().enumerate() {
            for (k, b) in f.lines.iter().enumerate().take(i) {
                assert!(!a.label.unwrap().intersects(b.label.unwrap()), "{edges:?}: labels {i} and {k}");
            }
        }
    }

    #[test]
    fn no_arrow_crosses_a_box_whatever_the_diagram() {
        check(1, &[]);
        check(4, &[(0, 1), (1, 2), (1, 3), (3, 1)]);
        check(3, &[(0, 1), (1, 2), (2, 0), (0, 2)]);
        check(16, &(0..15).map(|i| (0, i + 1)).collect::<Vec<_>>());
        let mut seed = 7usize;
        let mut dice = |n: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345) & 0x7fff_ffff;
            (seed >> 8) % n
        };
        for _ in 0..300 {
            let count = 2 + dice(15);
            let mut edges = vec![];
            for _ in 0..dice(24) {
                let e = (dice(count), dice(count));
                if e.0 != e.1 && !edges.contains(&e) {
                    edges.push(e);
                }
            }
            check(count, &edges);
        }
    }

    #[test]
    fn it_reads_from_top_to_bottom() {
        let f = flow(4, &[(0, 1), (1, 2), (1, 3), (3, 0)], Vec2::ZERO);
        let top = |i: usize| f.boxes[i].min.y;
        assert!(top(0) < top(1) && top(1) < top(2) && top(2) == top(3));
        // the way back goes round on the right
        let right = f.boxes.iter().map(|r| r.max.x).fold(0.0, f32::max);
        assert!(f.lines[3].points.iter().any(|p| p.x > right));
        // a chain is one straight line
        let f = flow(3, &[(0, 1), (1, 2)], Vec2::ZERO);
        assert!(f.lines.iter().all(|l| l.points.len() == 2));
    }

    /// Two arrows may share a piece only where they start or end together.
    #[test]
    fn different_arrows_never_look_like_one() {
        let edges = [(0, 3), (1, 2), (0, 2), (1, 3), (2, 4), (3, 4), (3, 5)];
        let f = flow(6, &edges, Vec2::ZERO);
        for (i, a) in f.lines.iter().enumerate() {
            for (k, b) in f.lines.iter().enumerate().take(i) {
                let kin = edges[i].0 == edges[k].0 || edges[i].1 == edges[k].1;
                for (p, q) in a.points.windows(2).flat_map(|p| b.points.windows(2).map(move |q| (p, q))) {
                    let (p, q) = (Rect::from_two_pos(p[0], p[1]), Rect::from_two_pos(q[0], q[1]));
                    let both = p.intersect(q);
                    let shared =
                        both.is_positive() || both.width().max(both.height()) > 1.0 && p.intersects(q);
                    assert!(kin || !shared, "{:?} and {:?}", edges[i], edges[k]);
                }
            }
        }
    }
}
