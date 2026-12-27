//! What a card shows under its heading, from its own top left corner. Pure.
use alfred_core::marks::{Body, Edge, Node, Source};
use alfred_core::text::commas;
use alfred_ui_kit::theme;
use egui::{Color32, Rect, Vec2, pos2, vec2};

use super::draw::{self, CELL, Cell, LIT, Prim};
use super::flow;
use super::model;
use super::scene::{Ink, LINE, wrap};

/// Width of one line: text, size, bold.
pub(crate) type Measure<'a> = &'a dyn Fn(&str, f32, bool) -> f32;

/// What a click in the body does.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Hit {
    Open(String),
    Tick(usize),
}
#[derive(Default)]
pub(crate) struct Sheet {
    pub(crate) size: Vec2,
    pub(crate) prims: Vec<Prim>,
    /// Of a diagram: its nodes.
    pub(crate) boxes: Vec<Rect>,
    pub(crate) hits: Vec<(Rect, Hit)>,
    /// Of a diagram: its arrows from the start to the tip; None where a label covers one.
    pub(crate) ways: Vec<Vec<Option<Cell>>>,
}

pub(crate) fn name(body: &Body) -> &'static str {
    match body {
        Body::Points(_) => "answer",
        Body::Flow { .. } => "diagram",
        Body::Sources(_) => "sources",
        Body::Chart { .. } => "chart",
        Body::Timeline(_) => "timeline",
        Body::Checklist(_) => "checklist",
        Body::Model { names, .. } => {
            if names.is_empty() {
                "3D model"
            } else {
                "molecule"
            }
        }
    }
}
/// The width a card asks for before anyone resized it.
pub(crate) fn width(body: &Body) -> f32 {
    match body {
        Body::Flow { .. } => 760.0,
        Body::Chart { .. } => 420.0,
        Body::Model { .. } => 380.0,
        _ => 350.0,
    }
}
/// `grown`: the user made the card larger, so what can grow fills `room`. `lit`: highlighted nodes.
pub(crate) fn sheet(body: &Body, room: Vec2, grown: bool, lit: &[usize], measure: Measure) -> Sheet {
    let mut pen = Pen { ink: Ink { out: vec![], left: 1.0 }, y: 0.0, right: 0.0, measure };
    let (mut boxes, mut hits, mut ways) = (vec![], vec![], vec![]);
    match body {
        Body::Points(lines) => {
            for line in lines {
                pen.ink.text(pos2(0.0, pen.y), "-".into(), theme::BODY, theme::TEXT, false);
                let indent = measure("- ", theme::BODY, false);
                pen.lines(line, indent, room.x, theme::BODY, theme::TEXT, false);
                pen.y += 4.0;
            }
        }
        Body::Sources(all) => {
            for (i, Source { title, site, url }) in all.iter().enumerate() {
                let top = pen.y;
                pen.ink.text(pos2(0.0, top), format!("{}", i + 1), theme::BODY, theme::TEXT_MED, true);
                pen.lines(title, 27.0, room.x, theme::BODY, theme::TEXT_BRIGHT, false);
                pen.lines(site, 27.0, room.x, theme::SMALL, theme::TEXT_MED, false);
                hits.push((Rect::from_min_max(pos2(0.0, top), pos2(room.x, pen.y)), Hit::Open(url.clone())));
                pen.y += 9.0;
            }
        }
        Body::Timeline(all) => {
            let mut dots = vec![];
            for (when, what) in all {
                dots.push(draw::cell(pos2(3.0, pen.y + 6.0)));
                pen.lines(when, 21.0, room.x, theme::SMALL, theme::TEXT_MED, true);
                pen.lines(what, 21.0, room.x, theme::BODY, theme::TEXT, false);
                pen.y += 9.0;
            }
            if let (Some(a), Some(b)) = (dots.first(), dots.last()) {
                pen.cells(draw::line(*a, *b), theme::PRI_DIM);
            }
            pen.solid(dots.into_iter().flat_map(square).collect(), theme::WHITE);
        }
        Body::Checklist(all) => {
            for (i, (what, done)) in all.iter().enumerate() {
                let top = (pen.y / CELL).round() * CELL;
                pen.cells(
                    draw::outline(Rect::from_min_size(pos2(0.0, top), Vec2::splat(15.0)), true),
                    theme::PRI,
                );
                if *done {
                    let y = (top / CELL) as i32;
                    let tick = [(1, y + 2), (2, y + 3), (3, y + 2), (4, y + 1), (5, y), (6, y - 1)];
                    pen.solid(tick.to_vec(), theme::WHITE);
                }
                let colour = if *done { theme::TEXT_MED } else { theme::TEXT_BRIGHT };
                pen.lines(what, 27.0, room.x, theme::BODY, colour, false);
                hits.push((Rect::from_min_max(pos2(0.0, top), pos2(room.x, pen.y)), Hit::Tick(i)));
                pen.y += 6.0;
            }
        }
        Body::Chart { line: false, points } => pen.bars(points, room.x),
        Body::Chart { line: true, points } => {
            pen.curve(points, vec2(room.x, if grown { room.y.max(120.0) } else { 189.0 }));
        }
        Body::Model { points, names, lines } => {
            return model::sheet(points, names, lines, room, model::START, measure);
        }
        Body::Flow { nodes, edges } => (boxes, ways) = pen.flow(nodes, edges, room, grown, lit),
    }
    Sheet { size: vec2(pen.right, pen.y), prims: pen.ink.out, boxes, hits, ways }
}

/// 1,234 and 0.5 and 12.25: as many decimals as it needs, at most two.
fn figure(v: f64) -> String {
    if v.abs() >= 1e12 {
        return format!("{v:.2e}");
    }
    let places = (0..2).find(|d| (v * 10f64.powi(*d) - (v * 10f64.powi(*d)).round()).abs() < 1e-6);
    commas(v, places.unwrap_or(2) as usize)
}
fn square(k: Cell) -> Vec<Cell> {
    (-1..=1).flat_map(|x| (-1..=1).map(move |y| (k.0 + x, k.1 + y))).collect()
}

/// Writes downwards.
struct Pen<'a> {
    ink: Ink,
    y: f32,
    right: f32,
    measure: Measure<'a>,
}
impl Pen<'_> {
    /// A paragraph from `x` to at most `end`.
    fn lines(&mut self, text: &str, x: f32, end: f32, size: f32, colour: Color32, bold: bool) {
        for line in wrap(text, end - x, &|t| (self.measure)(t, size, bold)) {
            self.right = self.right.max(x + (self.measure)(&line, size, bold));
            self.ink.text(pos2(x, self.y), line, size, colour, bold);
            self.y += size * LINE;
        }
    }
    fn cells(&mut self, at: Vec<Cell>, colour: Color32) {
        self.ink.cells(at, LIT, colour, false);
    }
    fn solid(&mut self, at: Vec<Cell>, colour: Color32) {
        self.ink.cells(at, CELL, colour, false);
    }
    /// `text`, or as much of it as `width` holds.
    fn cut(&self, text: &str, width: f32, size: f32) -> String {
        let fits = |t: &str| (self.measure)(t, size, false) <= width;
        if fits(text) {
            return text.into();
        }
        let mut kept: Vec<char> = text.chars().collect();
        while kept.pop().is_some() {
            let short = kept.iter().collect::<String>() + "…";
            if fits(&short) {
                return short;
            }
        }
        String::new()
    }
    fn bars(&mut self, points: &[(String, f64)], wide: f32) {
        const ROW: f32 = 8.0 * CELL;
        let size = theme::SMALL;
        let figures: Vec<String> = points.iter().map(|p| figure(p.1)).collect();
        let widest = |all: &mut dyn Iterator<Item = &String>| {
            all.map(|t| (self.measure)(t, size, false)).fold(0.0, f32::max)
        };
        let names = widest(&mut points.iter().map(|p| &p.0)).min(wide * 0.4);
        let values = widest(&mut figures.iter());
        let left = ((names + 9.0) / CELL).ceil() * CELL;
        let room = (wide - left - values - 9.0).max(10.0 * CELL);
        let (low, high) = points.iter().fold((0.0f64, 0.0f64), |(a, b), p| (a.min(p.1), b.max(p.1)));
        // Halves, so that the largest numbers there are do not overflow.
        let share = |v: f64| ((v / 2.0 - low / 2.0) / (high / 2.0 - low / 2.0).max(f64::MIN_POSITIVE)) as f32;
        let at = |v: f64| left + (room * share(v) / CELL).round() * CELL;
        let zero = at(0.0);
        for ((name, v), value) in points.iter().zip(&figures) {
            let label = self.cut(name, names, size);
            self.ink.text(pos2(0.0, self.y + 4.0), label, size, theme::TEXT, false);
            let (a, b) = (zero.min(at(*v)), zero.max(at(*v)));
            // Something that is not nothing can be seen.
            let b = if *v != 0.0 && b - a < CELL { a + CELL } else { b };
            if b > a {
                let bar = Rect::from_min_max(pos2(a, self.y + CELL), pos2(b, self.y + ROW - CELL));
                self.ink.surface(bar, theme::PRI);
            }
            let x = wide - (self.measure)(value, size, false);
            self.ink.text(pos2(x, self.y + 4.0), value.clone(), size, theme::TEXT_BRIGHT, false);
            self.y += ROW;
        }
        let axis = draw::cell(pos2(zero, 0.0)).0 - 1;
        self.cells((0..(self.y / CELL) as i32).map(|y| (axis, y)).collect(), theme::PRI_DIM);
        self.right = wide;
    }
    fn curve(&mut self, points: &[(String, f64)], size: Vec2) {
        let small = theme::SMALL;
        let (mut low, mut high) =
            points.iter().fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p.1), b.max(p.1)));
        if points.is_empty() {
            (low, high) = (0.0, 1.0);
        } else if low == high {
            (low, high) = (low - 1.0, high + 1.0);
        }
        let marks = [figure(high), figure(low)];
        let wide = marks.iter().map(|t| (self.measure)(t, small, false)).fold(0.0, f32::max);
        let plot =
            draw::snap(Rect::from_min_max(pos2(wide + 12.0, 9.0), pos2(size.x - 3.0 * CELL, size.y - 24.0)));
        for (text, y) in marks.into_iter().zip([plot.min.y, plot.max.y]) {
            self.ink.text(pos2(0.0, y - small * 0.6), text, small, theme::TEXT_MED, false);
            let (a, b) = (draw::cell(pos2(plot.min.x, y)), draw::cell(pos2(plot.max.x, y)));
            self.cells(draw::line(a, b).into_iter().filter(|k| k.0 % 2 == 0).collect(), theme::BORDER_B);
        }
        let step = plot.width() / (points.len().max(2) - 1) as f32;
        let share = |v: f64| ((v / 2.0 - low / 2.0) / (high / 2.0 - low / 2.0)) as f32;
        let at = |i: usize, v: f64| {
            draw::cell(pos2(plot.min.x + step * i as f32, plot.max.y - plot.height() * share(v)))
        };
        let dots: Vec<Cell> = points.iter().enumerate().map(|(i, p)| at(i, p.1)).collect();
        let way = dots.windows(2).flat_map(|w| draw::line(w[0], w[1])).collect();
        self.cells(way, theme::WHITE);
        self.solid(dots.iter().copied().flat_map(square).collect(), theme::WHITE);
        // The last name always, the others where there is room.
        let mut names: Vec<(f32, f32, String)> = vec![];
        for i in (0..points.len()).rev() {
            let text = self.cut(&points[i].0, 90.0, small);
            let width = (self.measure)(&text, small, false);
            let x = (draw::centre(dots[i]).x - width / 2.0).min(size.x - width).max(0.0);
            if names.last().is_none_or(|n| x + width + 9.0 <= n.0) {
                names.push((x, width, text));
            }
        }
        for (x, _, text) in names {
            self.ink.text(pos2(x, plot.max.y + 9.0), text, small, theme::TEXT, false);
        }
        (self.right, self.y) = (size.x, size.y);
    }

    /// The boxes, and the ways of the arrows.
    fn flow(
        &mut self,
        nodes: &[Node],
        edges: &[Edge],
        room: Vec2,
        grown: bool,
        lit: &[usize],
    ) -> (Vec<Rect>, Vec<Vec<Option<Cell>>>) {
        // The largest letters with which it fits; with the smallest one scrolls.
        let sizes: &[f32] = if grown { &[18.0, 16.0, 14.0, 12.0, 11.0, 10.0] } else { &[12.0, 11.0, 10.0] };
        let fits = |f: &flow::Flow| f.size.x <= room.x && (!grown || f.size.y <= room.y);
        let mut all = sizes.iter().map(|s| (*s, self.arrange(nodes, edges, *s)));
        let small = |p: &(f32, (Vec<Vec<String>>, flow::Flow))| fits(&p.1.1);
        let found = all.find(small).unwrap_or_else(|| {
            let least = sizes[sizes.len() - 1];
            (least, self.arrange(nodes, edges, least))
        });
        let (size, (texts, flow)) = found;
        for (i, (node, r)) in nodes.iter().zip(&flow.boxes).enumerate() {
            let on = lit.contains(&i);
            if node.decision {
                let (a, b) = (draw::cell(r.min), draw::cell(r.max - Vec2::splat(1.0)));
                let (mx, my) = ((a.0 + b.0) / 2, (a.1 + b.1) / 2);
                if on {
                    let inner = |k: &Cell| {
                        let d = (draw::centre(*k) - r.center()).abs() / (r.size() / 2.0);
                        d.x + d.y <= 1.0
                    };
                    self.solid(draw::cells_in(*r).filter(inner).collect(), theme::WHITE);
                }
                let tips = [(mx, a.1), (b.0, my), (mx, b.1), (a.0, my), (mx, a.1)];
                self.cells(tips.windows(2).flat_map(|t| draw::line(t[0], t[1])).collect(), theme::WHITE);
            } else {
                self.ink.surface(*r, if on { theme::WHITE } else { theme::PANEL2 });
                self.cells(draw::outline(*r, false), theme::WHITE);
            }
            let tall = texts[i].len() as f32 * size * LINE;
            for (k, line) in texts[i].iter().enumerate() {
                let wide = (self.measure)(line, size, false);
                let at = r.center() + vec2(-wide / 2.0, k as f32 * size * LINE - tall / 2.0);
                let colour = if on { theme::DARK } else { theme::TEXT_BRIGHT };
                self.ink.text(at, line.clone(), size, colour, false);
            }
        }
        let labels: Vec<Rect> = flow.lines.iter().filter_map(|l| l.label).collect();
        let free = |k: &Cell| !labels.iter().any(|r| r.expand(CELL).contains(draw::centre(*k)));
        let mut ways = vec![];
        for line in &flow.lines {
            let corners: Vec<Cell> = line.points.iter().map(|p| draw::cell(*p)).collect();
            let mut way: Vec<Cell> = corners.windows(2).flat_map(|w| draw::line(w[0], w[1])).collect();
            let tip = corners.last().copied().unwrap_or_default();
            way.retain(|k| *k != tip);
            ways.push(way.iter().map(|k| Some(*k).filter(free)).collect());
            self.cells(way, theme::TEXT_MED);
            let head = (1..=3).flat_map(|i| (1 - i..i).map(move |x| (tip.0 + x, tip.1 - i))).collect();
            self.solid(head, theme::WHITE);
        }
        // After all arrows: one that crosses a label passes behind it.
        for (line, edge) in flow.lines.iter().zip(edges) {
            if let Some(r) = line.label {
                self.ink.surface(r, theme::BG);
                let label = edge.label.clone();
                self.ink.text(r.min + vec2(3.0, 0.0), label, size - 1.0, theme::TEXT, false);
            }
        }
        (self.right, self.y) = (flow.size.x, flow.size.y);
        (flow.boxes, ways)
    }
    fn arrange(&self, nodes: &[Node], edges: &[Edge], size: f32) -> (Vec<Vec<String>>, flow::Flow) {
        let wide = |t: &str| (self.measure)(t, size, false);
        let text = |n: &Node| {
            let mut lines = wrap(&n.text, size * if n.decision { 9.0 } else { 13.0 }, &wide);
            if lines.len() > 4 {
                lines.truncate(4);
                lines[3].push('…');
            }
            lines
        };
        let texts: Vec<Vec<String>> = nodes.iter().map(text).collect();
        let sizes = texts.iter().zip(nodes).map(|(lines, n)| {
            let of =
                vec2(lines.iter().map(|l| wide(l)).fold(0.0, f32::max), lines.len() as f32 * size * LINE);
            // A diamond holds a box of these shares of its own size.
            if n.decision { vec2(of.x / 0.6 + 12.0, of.y / 0.4 + 12.0) } else { of + vec2(24.0, 15.0) }
        });
        let label = |e: &Edge| match e.label.as_str() {
            "" => Vec2::ZERO,
            t => vec2((self.measure)(t, size - 1.0, false) + 6.0, size * LINE),
        };
        let arrows: Vec<_> = edges.iter().map(|e| (e.from, e.to, label(e))).collect();
        let flow = flow::lay_out(&sizes.collect::<Vec<_>>(), &arrows);
        (texts, flow)
    }
}

/// The smallest box around some of the nodes.
pub(crate) fn around(boxes: &[Rect], which: &[usize]) -> Option<Rect> {
    let r = which.iter().filter_map(|i| boxes.get(*i)).fold(Rect::NOTHING, |a, b| a.union(*b));
    r.is_positive().then_some(r)
}

/// As much of the picture as is there after `share` of its letters are typed.
pub(crate) fn typed(prims: Vec<Prim>, share: f32) -> Vec<Prim> {
    let count = |p: &Prim| if let Prim::Text { text, .. } = p { text.chars().count() } else { 0 };
    let all = prims.iter().map(count).sum::<usize>();
    let mut budget = (all as f32 * share).ceil() as usize;
    if share >= 1.0 || all == 0 {
        return prims;
    }
    let mut out = vec![];
    for p in prims {
        if budget == 0 {
            break;
        }
        let used = count(&p).min(budget);
        budget -= used;
        out.push(match p {
            Prim::Text { at, text, size, colour, bold } => {
                Prim::Text { at, text: text.chars().take(used).collect(), size, colour, bold }
            }
            other => other,
        });
    }
    out
}
/// What is left of a picture that dissolves.
pub(crate) fn faded(prims: Vec<Prim>, left: f32) -> Vec<Prim> {
    let one = |p| match p {
        Prim::Cells { mut at, size, colour, glow } => {
            at.retain(|k| draw::keep(*k, left));
            Prim::Cells { at, size, colour, glow }
        }
        Prim::Fill { rect, colour } => Prim::Fill { rect, colour: colour.gamma_multiply(left) },
        Prim::Text { at, text, size, colour, bold } => {
            Prim::Text { at, text, size, colour: colour.gamma_multiply(left), bold }
        }
        Prim::Clip { rect, of } => Prim::Clip { rect, of: faded(of, left) },
    };
    if left >= 1.0 { prims } else { prims.into_iter().map(one).collect() }
}
