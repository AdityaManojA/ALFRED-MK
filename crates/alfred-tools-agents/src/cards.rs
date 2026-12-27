//! What show_on_screen puts on a card: loose arguments in, a checked body out; and the walkthrough of a
//! diagram.
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use alfred_core::bus::{Event, EventKind, Subscription};
use alfred_core::marks::{self, Area, Body, Edge, Mark, MarkOp, Node, Source, plain_line, rank};
use alfred_core::tool::plain;
use alfred_core::{Args, Res, ToolCtx, Value, bail, user};
use parking_lot::Mutex;

const CARD_S: f32 = 120.0;
const MAX_NODES: usize = 16;
const MAX_EDGES: usize = 32;
const MAX_LINES: usize = 40;
const LINE: usize = 240;
/// The highlight sets off this long before the voice is through with the box before.
const EARLY_S: f64 = 0.4;
/// The longest wait for the voice; the tool has 30 s.
const PATIENCE_S: f64 = 20.0;

/// The diagram that was drawn last, for the steps through it.
#[derive(Default)]
pub(crate) struct Drawn(Mutex<Option<Diagram>>);
struct Diagram {
    card: String,
    /// (id, text), in the order of the nodes.
    nodes: Vec<(String, String)>,
    gone: Arc<AtomicBool>,
    _sub: Subscription,
}

/// "a | b" in two; the second is empty without a bar.
fn halves(line: &str) -> (&str, &str) {
    line.split_once('|').map_or((line.trim(), ""), |(a, b)| (a.trim(), b.trim()))
}
/// "1,200", "$4.50" and "18%" are numbers too.
fn amount(text: &str) -> Option<f64> {
    let bare = |c: char| c.is_whitespace() || ",$€£₹%".contains(c);
    text.replace(bare, "").parse().ok().filter(|v: &f64| v.is_finite())
}

/// What the card shows, and the ids of a diagram's nodes.
pub(crate) fn body(action: &str, args: &Args) -> Res<(Body, Vec<String>)> {
    if action == "diagram" {
        let (nodes, edges, ids) = diagram(args)?;
        return Ok((Body::Flow { nodes, edges }, ids));
    }
    let mut lines = args.list("lines");
    lines.truncate(MAX_LINES);
    if lines.is_empty() && action != "card" {
        bail!("Tell me in lines what to put on the {}.", action.replace('_', " "));
    }
    let two = |l: &String| {
        let (a, b) = halves(l);
        (plain_line(a, 60), plain_line(b, LINE))
    };
    let body = match action {
        "sources" => {
            let source = |l: &String| {
                let (title, address) = halves(l);
                let address = if address.is_empty() { title } else { address };
                // A click opens it: nothing but a web page.
                let url = url::Url::parse(address).ok().filter(|u| matches!(u.scheme(), "http" | "https"));
                let Some((url, site)) = url.and_then(|u| Some((u.to_string(), u.host_str()?.to_owned())))
                else {
                    bail!("'{}' has no web address. Write 'Title | https://address'.", plain_line(l, 60));
                };
                let site = plain_line(site.trim_start_matches("www."), 60);
                let title = if title == address { site.clone() } else { plain_line(title, 120) };
                Ok(Source { title, site, url })
            };
            Body::Sources(lines.iter().map(source).collect::<Res<_>>()?)
        }
        "bar_chart" | "line_chart" => {
            let point = |l: &String| match amount(halves(l).1) {
                Some(v) => Ok((plain_line(halves(l).0, 40), v)),
                None => Err(user!("'{}' has no number. Write 'Label | 42'.", plain_line(l, 60))),
            };
            let points = lines.iter().map(point).collect::<Res<Vec<_>>>()?;
            if action == "line_chart" && points.len() < 2 {
                bail!("A line chart needs at least two points.");
            }
            Body::Chart { line: action == "line_chart", points }
        }
        "timeline" => Body::Timeline(lines.iter().map(two).collect()),
        "checklist" => {
            let item = |l: &String| {
                let low = l.to_lowercase();
                let done = low.starts_with("[x]");
                let text = if done || low.starts_with("[ ]") { &l[3..] } else { l.as_str() };
                (plain_line(text.trim(), LINE), done)
            };
            Body::Checklist(lines.iter().map(item).collect())
        }
        _ => Body::Points(lines.iter().map(|l| plain_line(l, LINE)).collect()),
    };
    Ok((body, vec![]))
}

/// The nodes, the arrows between them, and the ids. A name that does not exist is an error, not a gap.
fn diagram(args: &Args) -> Res<(Vec<Node>, Vec<Edge>, Vec<String>)> {
    let all = |key| args.raw(key).and_then(Value::as_array).cloned().unwrap_or_default();
    let (mut nodes, mut ids) = (vec![], vec![]);
    for n in all("nodes") {
        let get = |k: &str| n.get(k).map(plain).unwrap_or_default();
        let text = if n.is_object() { get("text") } else { plain(&n) };
        let id = if get("id").is_empty() { text.clone() } else { get("id") };
        let text = plain_line(if text.is_empty() { &id } else { &text }, 80);
        if text.is_empty() {
            continue;
        }
        if ids.iter().any(|i: &String| i.eq_ignore_ascii_case(&id)) {
            bail!("Two nodes have the id {}.", plain_line(&id, 40));
        }
        ids.push(id);
        nodes.push(Node { text, decision: n.get("decision").is_some_and(|d| *d == true || *d == "true") });
    }
    if nodes.is_empty() {
        bail!("Tell me which boxes the diagram has, in nodes.");
    }
    if nodes.len() > MAX_NODES {
        bail!(
            "{} boxes are too many to read; use at most {MAX_NODES} and put small ones together.",
            nodes.len()
        );
    }
    let (mut edges, mut seen) = (vec![], HashSet::new());
    for e in all("edges").iter().take(MAX_EDGES) {
        let end = |k: &str| {
            let id = e.get(k).map(plain).unwrap_or_default();
            let at = ids.iter().position(|i| i.eq_ignore_ascii_case(&id));
            at.ok_or_else(|| {
                user!("An arrow names the node '{}', which is not in nodes.", plain_line(&id, 40))
            })
        };
        let (from, to) = (end("from")?, end("to")?);
        // shortcut: an arrow from a box to itself is left out; draw it once a diagram needs it
        if from != to && seen.insert((from, to)) {
            let label = plain_line(&e.get("label").map(plain).unwrap_or_default(), 24);
            edges.push(Edge { from, to, label });
        }
    }
    Ok((nodes, edges, ids))
}

/// Shows a card and tells the model what is there. The same title is the same card.
pub(crate) fn put(
    ctx: &ToolCtx,
    drawn: &Drawn,
    title: &str,
    (body, ids): (Body, Vec<String>),
    beside: Option<Area>,
) -> String {
    let title = plain_line(title, 80);
    let card = format!("card/{}", title.to_lowercase());
    let mut said = "The card is on the screen.".to_owned();
    if let Body::Flow { nodes, .. } = &body {
        said = "The diagram is on the screen. To walk through it, call step for each box before you speak \
                about it."
            .into();
        let gone = Arc::new(AtomicBool::new(false));
        let (flag, name) = (gone.clone(), card.clone());
        let ended = move |e: &Event| {
            if matches!(e, Event::Marks { op: MarkOp::Gone { id } } if *id == name) {
                flag.store(true, Relaxed);
            }
        };
        let _sub = ctx.core.bus.subscribe(&[EventKind::Marks], Arc::new(ended));
        let nodes = ids.into_iter().zip(nodes.iter().map(|n| n.text.clone())).collect();
        *drawn.0.lock() = Some(Diagram { card: card.clone(), nodes, gone, _sub });
    }
    let mark = match body {
        Body::Points(lines) => Mark::Card { title, lines, beside },
        body => Mark::Board { title, body, beside },
    };
    marks::put(ctx, &card, mark, CARD_S);
    said
}

/// Highlights a box once the voice has said what came before it: the model writes faster than it speaks.
pub(crate) fn step(args: &Args, ctx: &ToolCtx, drawn: &Drawn) -> Res<String> {
    let (card, which, words, gone) = {
        let last = drawn.0.lock();
        let Some(d) = last.as_ref().filter(|d| !d.gone.load(Relaxed)) else {
            bail!("There is no diagram on the screen. Draw one first.");
        };
        let find = |name: &str| {
            let is = |n: &(String, String)| n.0.eq_ignore_ascii_case(name);
            let by_text = || d.nodes.iter().position(|n| rank(&n.1, name).is_some());
            d.nodes.iter().position(is).or_else(by_text)
        };
        let whole = args.str("node");
        // An id may hold a comma itself.
        let names: Vec<&str> = if find(&whole).is_some() { vec![&whole] } else { whole.split(',').collect() };
        let mut which = vec![];
        for name in names.into_iter().map(str::trim).filter(|n| !n.is_empty()) {
            which.push(find(name).ok_or_else(|| {
                let ids: Vec<String> = d.nodes.iter().map(|n| plain_line(&n.0, 40)).collect();
                user!("The diagram has no box {}. Its boxes: {}.", plain_line(name, 40), ids.join(", "))
            })?);
        }
        if which.is_empty() {
            bail!("Tell me which box, in node.");
        }
        let words: Vec<String> = which.iter().map(|i| d.nodes[*i].1.clone()).collect();
        (d.card.clone(), which, words.join(" and "), d.gone.clone())
    };
    let left = ctx.services.audio_out.get().map_or(0.0, |s| s.pending_s());
    if left > EARLY_S && ctx.wait((left - EARLY_S).min(PATIENCE_S)) {
        bail!("stopped before this step");
    }
    if gone.load(Relaxed) {
        bail!("The diagram is no longer on the screen.");
    }
    ctx.core.bus.publish(Event::Marks { op: MarkOp::Step { id: card, nodes: which } });
    Ok(format!("Highlighted: {words}. Say now what happens there."))
}
