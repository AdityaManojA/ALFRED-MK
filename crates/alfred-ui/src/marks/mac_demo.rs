//! The part of --overlay-demo for the cards: every kind once, a walkthrough, and every control, with
//! clicks sent to our own panels only. It never moves the user's pointer.
use std::sync::Arc;

use alfred_core::Core;
use alfred_core::bus::{Event, Role};
use alfred_core::marks::{Area, Body, Edge, Mark, MarkOp, Node, Source};
use egui::{Pos2, Rect, Vec2, vec2};
use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType};
use objc2_core_graphics::{CGEvent, CGScrollEventUnit};
use objc2_foundation::NSPoint;

use super::cards::{Act, Button};
use super::mac::{Glass, pump, text_width, with};

/// One card of each kind: (id, heading, body).
pub(super) fn samples() -> Vec<(&'static str, &'static str, Body)> {
    let text = String::from;
    let node = |t: &str, decision| Node { text: t.into(), decision };
    let edge = |from, to, label: &str| Edge { from, to, label: label.into() };
    let source = |title: &str, site: &str| Source {
        title: title.into(),
        site: site.into(),
        url: format!("https://{site}/"),
    };
    let months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun"];
    let sales = [120.0, 180.0, 150.0, 240.0, 310.0, 290.0];
    let nodes = vec![
        node("Read the request", false),
        node("Signed in?", true),
        node("Ask for the password", false),
        node("Load the orders", false),
        node("Any found?", true),
        node("Show the list", false),
        node("Say there are none", false),
    ];
    let edges = vec![
        edge(0, 1, ""),
        edge(1, 2, "no"),
        edge(2, 1, "try again"),
        edge(1, 3, "yes"),
        edge(3, 4, ""),
        edge(4, 5, "yes"),
        edge(4, 6, "no"),
    ];
    let points = (1..=24).map(|i| format!("Point {i} of a long answer that has to be scrolled.")).collect();
    vec![
        ("card/flow", "How an order list loads", Body::Flow { nodes, edges }),
        (
            "card/sources",
            "Where this comes from",
            Body::Sources(vec![
                source("Pivot tables, an introduction", "example.com"),
                source("Grouping rows in a sheet", "example.org"),
            ]),
        ),
        (
            "card/bars",
            "Orders by month",
            Body::Chart { line: false, points: months.map(text).into_iter().zip(sales).collect() },
        ),
        (
            "card/line",
            "Visitors",
            Body::Chart { line: true, points: months.map(text).into_iter().zip(sales).collect() },
        ),
        (
            "card/time",
            "The Moon landing",
            Body::Timeline(vec![
                (text("16 July 1969"), text("Apollo 11 lifts off.")),
                (text("20 July 1969"), text("The lander touches down.")),
                (text("24 July 1969"), text("The crew is back on Earth.")),
            ]),
        ),
        (
            "card/list",
            "Before the trip",
            Body::Checklist(vec![(text("Book the train"), true), (text("Pack the charger"), false)]),
        ),
        ("card/long", "A long answer", Body::Points(points)),
    ]
}

/// Sends a press and a release to the panel of `id`, as the window server would.
pub(super) fn click(app: &NSApplication, id: &str, which: Button) -> bool {
    click_at(app, id, |g| g.scene.button(id, which, g.core.clock.mono(), &text_width))
}
fn click_at(app: &NSApplication, id: &str, at: impl Fn(&Glass) -> Option<Pos2>) -> bool {
    let found = with(|g, _| {
        let at = at(g)?;
        let card = g.cards.iter().find(|c| c.id == id)?;
        Some((at, card.panel.clone(), rect_of(g, id)?))
    });
    let Some((at, panel, rect)) = found.flatten() else { return false };
    let place = NSPoint::new((at.x - rect.min.x).into(), (rect.max.y - at.y).into());
    for kind in [NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind, place, NSEventModifierFlags::empty(), 0.0, panel.windowNumber(), None, 0, 1, 1.0,
        );
        if let Some(event) = event {
            panel.sendEvent(&event);
        }
    }
    pump(app, 0.15);
    true
}
fn rect_of(g: &Glass, id: &str) -> Option<Rect> {
    g.scene.frames(g.core.clock.mono(), &text_width).into_iter().find(|f| f.id == id).map(|f| f.rect)
}
fn rect(id: &str) -> Option<Rect> {
    with(|g, _| rect_of(g, id)).flatten()
}
fn is_up(id: &str) -> bool {
    with(|g, _| g.cards.iter().any(|c| c.id == id && c.panel.isVisible())) == Some(true)
}
/// Drags from `from` by `way`. The panel reads the real pointer while it is dragged, which is the user's,
/// so this goes in one step below it.
fn drag(app: &NSApplication, id: &str, from: Pos2, way: Vec2) {
    with(|g, _| {
        let now = g.core.clock.mono();
        g.scene.press(id, from, now, &text_width);
        g.scene.drag(from + way, now);
        g.scene.release();
    });
    super::mac::tick();
    pump(app, 0.1);
}
fn near(a: Vec2, b: Vec2) -> bool {
    (a - b).abs().max_elem() <= 3.0
}

pub(super) fn demo_cards(
    core: &Arc<Core>,
    app: &NSApplication,
    under: &dyn Fn(Pos2) -> Vec<isize>,
    check: &mut dyn FnMut(&str, bool),
) {
    let folder = std::env::temp_dir().join(format!("alfred-overlay-demo-{}", std::process::id()));
    with(|g, _| g.pictures.clone_from(&folder));
    let send = |op: MarkOp| core.bus.publish(Event::Marks { op });
    let put = |id: &str, title: &str, body: Body| {
        let mark = Mark::Board { title: title.into(), body, beside: None };
        send(MarkOp::Put { id: id.into(), mark, secs: 60.0 });
    };
    let clear = || send(MarkOp::Clear { group: String::new() });

    let all = samples();
    for (id, title, body) in all.clone() {
        put(id, title, body);
        pump(app, 0.2);
    }
    pump(app, 1.6);
    for (id, name) in [
        ("card/flow", "a diagram"),
        ("card/sources", "a list of sources"),
        ("card/bars", "a bar chart"),
        ("card/line", "a line chart"),
        ("card/time", "a timeline"),
        ("card/list", "a checklist"),
        ("card/long", "a long answer"),
    ] {
        check(&format!("{name} is on the screen"), is_up(id));
    }
    let places: Vec<Rect> = all.iter().filter_map(|c| rect(c.0)).collect();
    let apart = |(i, r): (usize, &Rect)| places[..i].iter().all(|o| !o.intersects(*r));
    check(
        "several cards lie side by side",
        places.len() == all.len() && places.iter().enumerate().all(apart),
    );
    let shows = |id: &str| with(|g, _| rect_of(g, id).and(g.scene.body(id).cloned())).flatten();
    let before = shows("card/list");
    click_at(app, "card/list", |g| g.scene.thing("card/list", 1, g.core.clock.mono(), &text_width));
    let ticked = |b: Option<Body>| match b {
        Some(Body::Checklist(all)) => all.into_iter().map(|i| i.1).collect(),
        _ => vec![],
    };
    check(
        "a click ticks an item",
        ticked(before) == [true, false] && ticked(shows("card/list")) == [true, true],
    );
    // One step below the panel, which would open the browser.
    let act = with(|g, _| {
        let now = g.core.clock.mono();
        let at = g.scene.thing("card/sources", 0, now, &text_width)?;
        g.scene.press("card/sources", at, now, &text_width)
    });
    let page = Act::Open("https://example.com/".into());
    check("a click on a source asks for its page (the browser is not opened)", act.flatten() == Some(page));
    click(app, "card/time", Button::Close);
    pump(app, 0.5);
    check("the x closes its card and no other", !is_up("card/time") && is_up("card/list"));
    clear();
    pump(app, 0.5);

    let (flow, long) = (&all[0], &all[6]);
    put(flow.0, flow.1, flow.2.clone());
    pump(app, 1.0);
    let lit = || {
        let picture = |g: &mut Glass| {
            let all = g.scene.frames(g.core.clock.mono(), &text_width);
            all.into_iter().find(|f| f.id == flow.0).map(|f| format!("{:?}", f.prims))
        };
        with(|g, _| picture(g)).flatten()
    };
    pump(app, 4.2); // the dots along its arrows have to be over
    let mut seen = vec![lit()];
    for node in [0, 1, 3] {
        send(MarkOp::Step { id: flow.0.into(), nodes: vec![node] });
        pump(app, 0.8);
        seen.push(lit());
    }
    let moved = seen.iter().all(Option::is_some) && seen.windows(2).all(|w| w[0] != w[1]);
    check("the highlight goes from box to box", moved);

    put(long.0, long.1, long.2.clone());
    pump(app, 1.7);
    let start = rect(long.0).unwrap_or(Rect::ZERO);
    let number =
        with(|g, _| g.cards.iter().find(|c| c.id == long.0).map(|c| c.panel.windowNumber())).flatten();
    let on = |p: Pos2| number.is_some_and(|n| under(p).contains(&n));
    check("a card takes the clicks on itself", on(start.center()));
    check("a click beside it goes through", !on(start.left_center() - vec2(8.0, 0.0)));
    send(MarkOp::Through);
    pump(app, 0.15);
    check("a click of ALFRED's own goes through a card", !on(start.center()));
    pump(app, 1.2);
    check("then the card takes clicks again", on(start.center()));
    let button = Rect::from_center_size(start.center(), vec2(80.0, 24.0));
    let at = Area { x: button.min.x, y: button.min.y, w: button.width(), h: button.height() };
    send(MarkOp::Put { id: "show/mark".into(), mark: Mark::Ring { at, tag: String::new() }, secs: 1.0 });
    pump(app, 0.3);
    check("a card makes room for what is pointed at", rect(long.0).is_some_and(|r| !r.intersects(button)));
    pump(app, 1.2);
    let start = rect(long.0).unwrap_or(Rect::ZERO);
    let bar = start.min + vec2(20.0, 12.0);
    drag(app, long.0, bar, vec2(-90.0, 30.0));
    let now = rect(long.0).unwrap_or(Rect::ZERO);
    check(
        "a card can be dragged",
        near(now.min - start.min, vec2(-90.0, 30.0)) && now.size() == start.size(),
    );
    drag(app, long.0, now.max - vec2(4.0, 4.0), vec2(60.0, -240.0));
    let small = rect(long.0).unwrap_or(Rect::ZERO);
    check("a card can be resized", near(small.size() - now.size(), vec2(60.0, -240.0)));
    let words = || {
        with(|g, _| {
            let all = g.scene.frames(g.core.clock.mono(), &text_width);
            all.into_iter().find(|f| f.id == long.0).map(|f| format!("{:?}", f.prims))
        })
    };
    let before = words();
    let wheel = CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Pixel, 1, -120, 0, 0);
    if let Some(event) = wheel.and_then(|e| NSEvent::eventWithCGEvent(&e)) {
        let view = with(|g, _| g.cards.iter().find(|c| c.id == long.0).and_then(|c| c.panel.contentView()));
        if let Some(view) = view.flatten() {
            view.scrollWheel(&event);
        }
    }
    pump(app, 0.2);
    check("long content scrolls", before != words());

    click(app, long.0, Button::Full);
    let full = rect(long.0).unwrap_or(Rect::ZERO);
    click(app, long.0, Button::Full);
    let back = rect(long.0);
    check("full screen and back", full.width() > 2.0 * small.width() && back == Some(small));

    click(app, long.0, Button::Save);
    pump(app, 1.2);
    let files: Vec<_> =
        std::fs::read_dir(&folder).into_iter().flatten().flatten().map(|f| f.path()).collect();
    let is_png = |p: &std::path::PathBuf| std::fs::read(p).is_ok_and(|b| b.starts_with(b"\x89PNG"));
    check("a card is saved as a picture", files.len() == 1 && files.iter().all(is_png));
    let _ = std::fs::remove_dir_all(&folder); // our own, made above

    click(app, long.0, Button::Pin);
    core.bus.publish(Event::Interrupt);
    pump(app, 0.5);
    check("a pinned card stays when the rest goes", is_up(long.0) && !is_up(flow.0));
    put(flow.0, flow.1, flow.2.clone());
    pump(app, 0.5);
    click(app, long.0, Button::ClearAll);
    pump(app, 0.5);
    check("Clear all takes every card away", with(|g, _| g.cards.is_empty()) == Some(true));
}

/// Every mark once, for a worker: (seconds to wait first, id, mark, seconds to show)
pub(super) fn play(core: &Core, screen: Rect) {
    let c = screen.center();
    let area = |x: f32, y: f32, w: f32, h: f32| Area { x: c.x + x, y: c.y + y, w, h };
    let put = |wait: f64, id: &str, mark: Mark, secs: f32| {
        core.clock.wait(wait, &Default::default());
        core.bus.publish(Event::Marks { op: MarkOp::Put { id: id.into(), mark, secs } });
    };
    let text = String::from;
    let button = area(-420.0, -250.0, 96.0, 30.0);
    put(0.0, "demo/ring", Mark::Ring { at: button, tag: text("Format") }, 4.0);
    put(0.5, "demo/caption", Mark::Caption { text: text("First, open the Format menu.") }, 5.5);
    let sentence = "How do I turn this into a table?";
    let ends: Vec<usize> = sentence.match_indices(' ').map(|(i, _)| i).chain([sentence.len()]).collect();
    for (i, end) in ends.iter().enumerate() {
        let is_final = i + 1 == ends.len();
        let heard = Event::Transcript { role: Role::User, text: sentence[..*end].into(), is_final };
        core.bus.publish(heard);
        for _ in 0..8 {
            let t = core.clock.mono() as f32;
            core.meter.set_mic(0.5 + 0.3 * (t * 9.0).sin() + 0.2 * (t * 23.0).sin());
            core.clock.wait(0.033, &Default::default());
        }
    }
    core.meter.set_mic(0.0);
    // 2.6 s so far.
    put(0.0, "demo/hover", Mark::Hover { at: area(-180.0, -250.0, 120.0, 30.0), tag: text("Table") }, 3.4);
    put(0.6, "demo/frame", Mark::Frame { at: area(60.0, -260.0, 240.0, 120.0), tag: text("Preview") }, 2.8);
    put(0.1, "demo/under", Mark::Underline { at: area(-420.0, -130.0, 230.0, 20.0) }, 2.7);
    put(0.1, "demo/high", Mark::Highlight { at: area(-420.0, -70.0, 330.0, 24.0) }, 2.6);
    for n in 1..=3u8 {
        let at = area(-420.0 + 130.0 * f32::from(n - 1), 10.0, 90.0, 30.0);
        put(0.1, &format!("demo/number{n}"), Mark::Number { at, n }, 2.2);
    }
    let arrow = Mark::Arrow { at: area(60.0, -90.0, 90.0, 30.0) };
    put(0.1, "demo/arrow", arrow, 2.1);
    let word = area(-420.0, -100.0, 300.0, 60.0);
    put(3.0, "demo/spot", Mark::Spotlight { at: word }, 4.6);
    let lines = [
        "A pivot table groups rows that share a value.",
        "Drag a column to Rows, another to Values.",
        "Nothing in your sheet changes.",
    ];
    let card = Mark::Card {
        title: text("What a pivot table does"),
        lines: lines.map(text).to_vec(),
        beside: Some(word),
    };
    put(0.6, "demo/card", card, 30.0);
    core.clock.wait(3.9, &Default::default());
    core.bus.publish(Event::Marks { op: MarkOp::Clear { group: "demo/".into() } });
}

#[cfg(test)]
mod tests {
    use super::super::mac_cards::png;
    use super::super::scene::Scene;
    use super::*;

    /// Every kind of card with the real letters, into pictures: no window. With ALFRED_MARKS_OUT set to a
    /// folder they are kept there as PNG, to be looked at.
    #[test]
    fn every_card_draws_into_a_picture() {
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1710.0, 1112.0));
        for (id, title, body) in samples() {
            let mut s = Scene::default();
            s.screens = vec![screen];
            let mark = Mark::Board { title: title.into(), body, beside: None };
            s.apply(MarkOp::Put { id: id.into(), mark, secs: 60.0 }, 0.0, Pos2::ZERO);
            s.apply(MarkOp::Step { id: id.into(), nodes: vec![1] }, 1.0, Pos2::ZERO);
            s.arrange(1.0, Pos2::ZERO, &text_width);
            let frame = s.frames(5.0, &text_width).remove(0);
            let bytes = png(&frame.prims, frame.rect).unwrap();
            let (_, rect, prims) = s.whole(id, 5.0, &text_width).unwrap();
            let whole = png(&prims, rect).unwrap();
            assert!(bytes.starts_with(b"\x89PNG") && whole.starts_with(b"\x89PNG"));
            if let Some(folder) = std::env::var_os("ALFRED_MARKS_OUT") {
                let folder = std::path::Path::new(&folder);
                std::fs::write(folder.join(format!("{}.png", id.replace('/', "-"))), bytes).unwrap();
                std::fs::write(folder.join(format!("{}-whole.png", id.replace('/', "-"))), whole).unwrap();
            }
        }
    }
}
