use alfred_core::marks::{Area, Body, Edge, Mark, MarkOp, Node, Source};
use egui::{Pos2, Rect, Vec2, pos2, vec2};

use super::cards::{Act, Button};
use super::draw::Prim;
use super::scene::Scene;
use super::sheets::{self, Hit, sheet};

const SCREEN: Rect = Rect::from_min_max(Pos2::ZERO, pos2(1710.0, 1112.0));

fn measure(text: &str, size: f32, _bold: bool) -> f32 {
    text.chars().count() as f32 * size * 0.6
}
fn scene() -> Scene {
    let mut s = Scene::default();
    s.screens = vec![SCREEN];
    s
}
fn add(s: &mut Scene, id: &str, body: Body, now: f64) {
    let mark = Mark::Board { title: format!("Title of {id}"), body, beside: None };
    s.apply(MarkOp::Put { id: id.into(), mark, secs: 100.0 }, now, Pos2::ZERO);
    s.arrange(now, Pos2::ZERO, &measure);
}
fn short() -> Body {
    Body::Points(vec!["one".into()])
}
fn long() -> Body {
    Body::Points((0..90).map(|i| format!("line {i}")).collect())
}
fn flow() -> Body {
    let nodes =
        ["Start", "Is it signed in?", "Ask"].map(|t| Node { text: t.into(), decision: t.ends_with('?') });
    let edge = |from, to, label: &str| Edge { from, to, label: label.into() };
    Body::Flow { nodes: nodes.into(), edges: vec![edge(0, 1, ""), edge(1, 2, "no"), edge(2, 1, "")] }
}
fn place(s: &Scene, id: &str, now: f64) -> Rect {
    s.frames(now, &measure).into_iter().find(|f| f.id == id).unwrap().rect
}
fn texts(prims: &[Prim]) -> Vec<(String, u8)> {
    let one = |p: &Prim| match p {
        Prim::Text { text, colour, .. } => vec![(text.clone(), colour.r())],
        Prim::Clip { of, .. } => texts(of),
        _ => vec![],
    };
    prims.iter().flat_map(one).collect()
}
fn shown(s: &Scene, id: &str, now: f64) -> String {
    let frame = s.frames(now, &measure).into_iter().find(|f| f.id == id).unwrap();
    texts(&frame.prims).into_iter().map(|t| t.0).collect::<Vec<_>>().join("|")
}
fn press(s: &mut Scene, id: &str, which: Button, now: f64) -> Option<Act> {
    let at = s.button(id, which, now, &measure).unwrap();
    s.press(id, at, now, &measure)
}

#[test]
fn cards_lie_side_by_side_and_the_oldest_goes_when_there_are_too_many() {
    let mut s = scene();
    for i in 0..8 {
        add(&mut s, &format!("card/{i}"), short(), f64::from(i));
    }
    let all: Vec<Rect> = s.frames(8.0, &measure).into_iter().map(|f| f.rect).collect();
    for (i, r) in all.iter().enumerate() {
        assert!(SCREEN.contains_rect(*r) && all[..i].iter().all(|o| !o.intersects(*r)), "{all:?}");
    }
    press(&mut s, "card/0", Button::Pin, 8.0);
    add(&mut s, "card/8", short(), 9.0);
    s.next(10.0);
    let ids: Vec<String> = s.frames(10.0, &measure).into_iter().map(|f| f.id).collect();
    assert!(ids.len() == 8 && ids.contains(&"card/0".into()) && !ids.contains(&"card/1".into()), "{ids:?}");
    // No room at all: still on the screen.
    let taken = [SCREEN; 3];
    assert!(SCREEN.contains_rect(super::draw::place_free(vec2(400.0, 300.0), None, &taken, SCREEN)));
}

#[test]
fn a_card_types_itself_and_its_x_closes_it() {
    let mut s = scene();
    add(&mut s, "card/a", Body::Points(vec!["word ".repeat(30)]), 0.0);
    assert!(shown(&s, "card/a", 0.65).starts_with("answer|")); // the crosshair opened it before that
    assert!(!shown(&s, "card/a", 0.65).contains("word word word word"));
    assert!(shown(&s, "card/a", 5.0).contains("-|word word word word"));
    assert_eq!(press(&mut s, "card/a", Button::Close, 5.0), None);
    assert!(s.button("card/a", Button::Close, 5.0, &measure).is_none() && s.next(5.3).is_none());
    assert_eq!(s.gone, ["card/a"]);
}

#[test]
fn a_card_is_dragged_resized_and_scrolled() {
    let mut s = scene();
    add(&mut s, "card/a", long(), 0.0);
    let was = place(&s, "card/a", 5.0);
    assert!(was.height() < SCREEN.height() - 100.0);
    s.press("card/a", was.min + vec2(20.0, 9.0), 5.0, &measure);
    s.drag(was.min + vec2(-280.0, 69.0), 5.0);
    assert_eq!(place(&s, "card/a", 5.0), was.translate(vec2(-300.0, 60.0)));
    s.drag(pos2(-9000.0, 9000.0), 5.0);
    let bar = Rect::from_min_size(place(&s, "card/a", 5.0).min, vec2(was.width(), 27.0));
    assert!(SCREEN.intersect(bar).width() >= 80.0, "its bar can be reached: {bar:?}");
    s.drag(was.min + vec2(-280.0, 69.0), 5.0);
    s.release();
    s.drag(Pos2::ZERO, 5.0);
    let moved = place(&s, "card/a", 5.0);
    assert_eq!(moved.min, was.min + vec2(-300.0, 60.0), "let go");

    s.press("card/a", moved.max - vec2(3.0, 3.0), 5.0, &measure);
    s.drag(moved.max + vec2(57.0, -303.0), 5.0);
    assert_eq!(place(&s, "card/a", 5.0).size(), moved.size() + vec2(60.0, -300.0));
    s.drag(Pos2::ZERO, 5.0);
    assert_eq!(place(&s, "card/a", 5.0).size(), vec2(330.0, 150.0), "never too small for its buttons");
    s.release();

    let first = |s: &Scene| {
        let all = s.frames(5.0, &measure).remove(0).prims;
        let Some(Prim::Clip { rect, of }) = all.into_iter().find(|p| matches!(p, Prim::Clip { .. })) else {
            panic!()
        };
        let seen = |p: &&Prim| matches!(p, Prim::Text { at, text, .. } if text != "-" && rect.contains(*at));
        texts(&[of.iter().find(seen).unwrap().clone()]).remove(0).0
    };
    assert_eq!(first(&s), "line 0");
    s.wheel("card/a", vec2(0.0, 1e6), 5.0, &measure);
    assert!(first(&s) != "line 0");
    let end = first(&s);
    s.wheel("card/a", vec2(0.0, 1e6), 5.0, &measure);
    assert_eq!(first(&s), end, "it stops at the end");
    s.wheel("card/a", vec2(0.0, -1e6), 5.0, &measure);
    assert_eq!(first(&s), "line 0");
}

#[test]
fn full_screen_pin_save_and_clear_all() {
    let mut s = scene();
    add(&mut s, "card/a", long(), 0.0);
    assert!(s.button("card/a", Button::ClearAll, 5.0, &measure).is_none(), "one card has its x");
    let was = place(&s, "card/a", 5.0);
    press(&mut s, "card/a", Button::Full, 5.0);
    assert!(place(&s, "card/a", 5.0).width() > 1600.0 && SCREEN.contains_rect(place(&s, "card/a", 5.0)));
    press(&mut s, "card/a", Button::Full, 5.0);
    assert_eq!(place(&s, "card/a", 5.0), was);

    assert_eq!(press(&mut s, "card/a", Button::Save, 5.0), Some(Act::Save("card/a".into())));
    let (title, rect, prims) = s.whole("card/a", 5.0, &measure).unwrap();
    let whole: Vec<String> = texts(&prims).into_iter().map(|t| t.0).collect();
    assert!(title == "Title of card/a" && rect.height() > was.height() && whole.contains(&"line 89".into()));
    assert!(!whole.contains(&"Save".into()), "a picture has no buttons");
    let last = prims.iter().find_map(|p| if let Prim::Clip { rect, .. } = p { Some(*rect) } else { None });
    assert!(rect.contains_rect(last.unwrap()));

    press(&mut s, "card/a", Button::Pin, 5.0);
    assert_eq!(s.next(500.0), None, "nothing to wait for");
    add(&mut s, "card/b", short(), 500.0);
    s.stop(502.0);
    s.next(503.0);
    assert_eq!(s.frames(503.0, &measure).len(), 1, "Stop leaves what is pinned");
    add(&mut s, "card/a", short(), 504.0);
    assert!(s.next(5000.0).is_none() && !s.is_empty(), "the same card, new words: still pinned");
    add(&mut s, "card/b", short(), 5000.0);
    press(&mut s, "card/b", Button::ClearAll, 5001.0);
    s.next(5002.0);
    assert!(s.is_empty());
    add(&mut s, "card/a", short(), 5003.0);
    press(&mut s, "card/a", Button::Pin, 5003.0);
    s.apply(MarkOp::Clear { group: String::new() }, 5004.0, Pos2::ZERO);
    s.next(5005.0);
    assert!(s.is_empty(), "'clear' takes pinned ones too");
}

#[test]
fn the_highlight_moves_from_box_to_box_and_into_view() {
    let mut s = scene();
    add(&mut s, "card/a", flow(), 0.0);
    let dark = |s: &Scene, now| {
        let all = texts(&s.frames(now, &measure).remove(0).prims);
        all.into_iter().filter(|t| t.1 < 20).map(|t| t.0).collect::<Vec<_>>().join(" ")
    };
    assert_eq!(dark(&s, 5.0), "");
    for (now, node, want) in [(5.0, 0, "Start"), (6.0, 2, "Ask"), (7.0, 1, "Is it signed in?")] {
        s.apply(MarkOp::Step { id: "card/a".into(), nodes: vec![node] }, now, Pos2::ZERO);
        s.arrange(now, Pos2::ZERO, &measure);
        assert!(s.next(now + 0.1).unwrap() < 0.02, "it glides");
        assert_eq!((dark(&s, now + 0.1).as_str(), dark(&s, now + 0.5).as_str()), ("", want));
    }
    s.apply(MarkOp::Step { id: "card/none".into(), nodes: vec![7] }, 8.0, Pos2::ZERO);
    s.apply(MarkOp::Step { id: "card/a".into(), nodes: vec![7] }, 8.0, Pos2::ZERO);
    s.arrange(8.0, Pos2::ZERO, &measure);
    assert_eq!(dark(&s, 9.0), "", "a box that is not there is no crash");

    let nodes = (0..16).map(|i| Node { text: format!("Step {i}"), decision: false }).collect();
    let edges = (0..15).map(|i| Edge { from: i, to: i + 1, label: String::new() }).collect();
    add(&mut s, "card/tall", Body::Flow { nodes, edges }, 10.0);
    s.apply(MarkOp::Step { id: "card/tall".into(), nodes: vec![15] }, 11.0, Pos2::ZERO);
    s.arrange(11.0, Pos2::ZERO, &measure);
    let frame = s.frames(12.0, &measure).into_iter().find(|f| f.id == "card/tall").unwrap();
    let Some(Prim::Clip { rect, of }) = frame.prims.iter().find(|p| matches!(p, Prim::Clip { .. })) else {
        panic!()
    };
    let last = of.iter().find_map(|p| match p {
        Prim::Text { at, text, .. } if text == "Step 15" => Some(*at),
        _ => None,
    });
    assert!(rect.contains(last.unwrap()), "{last:?} in {rect:?}");
}

#[test]
fn a_click_ticks_an_item_and_opens_a_source() {
    let mut s = scene();
    add(&mut s, "card/a", Body::Checklist(vec![("Pack".into(), false), ("Go".into(), true)]), 0.0);
    let body = |s: &Scene| match &s.shown[0].mark {
        Mark::Board { body: Body::Checklist(all), .. } => [all[0].1, all[1].1],
        _ => panic!(),
    };
    let r = place(&s, "card/a", 5.0);
    let mut lines = (0..r.height() as i32).map(|y| pos2(r.min.x + 60.0, r.min.y + 30.0 + y as f32));
    assert!(lines.any(|p| {
        s.press("card/a", p, 5.0, &measure);
        body(&s)[0]
    }));
    assert_eq!(body(&s), [true, true]);

    let source = Source { title: "T".into(), site: "a.test".into(), url: "https://a.test/x".into() };
    let sheet = sheet(&Body::Sources(vec![source]), vec2(350.0, 0.0), false, &[], &measure);
    assert_eq!(sheet.hits[0].1, Hit::Open("https://a.test/x".into()));
}

#[test]
fn charts_hold_any_numbers() {
    let chart = |line, values: &[f64]| {
        let points = values.iter().map(|v| (format!("n{v}"), *v)).collect();
        sheet(&Body::Chart { line, points }, vec2(400.0, 200.0), true, &[], &measure)
    };
    for line in [false, true] {
        for values in
            [&[][..], &[0.0], &[5.0], &[5.0, 5.0], &[-3.0, 4.0, 0.5], &[f64::MAX, f64::MIN], &[1e-9, 1e9]]
        {
            let s = chart(line, values);
            let room = Rect::from_min_size(Pos2::ZERO, s.size).expand(8.0);
            for p in &s.prims {
                let inside = match p {
                    Prim::Fill { rect, .. } => room.contains_rect(*rect),
                    Prim::Cells { at, .. } => at.iter().all(|k| room.contains(super::draw::centre(*k))),
                    Prim::Text { at, .. } => room.contains(*at),
                    Prim::Clip { .. } => false,
                };
                assert!(inside, "{line} {values:?}: {p:?} outside {room:?}");
            }
        }
    }
    let bars: Vec<f32> = chart(false, &[10.0, 20.0, -10.0])
        .prims
        .iter()
        .filter_map(|p| if let Prim::Fill { rect, .. } = p { Some(rect.width()) } else { None })
        .collect();
    assert!((bars[1] - 2.0 * bars[0]).abs() <= 6.0 && (bars[2] - bars[0]).abs() <= 6.0, "{bars:?}");
}

#[test]
fn every_kind_has_a_name_and_a_card_beside_a_thing_leaves_it_free() {
    assert_eq!(sheets::name(&flow()), "diagram");
    let mut s = scene();
    let at = Area { x: 1300.0, y: 80.0, w: 200.0, h: 60.0 };
    let mark = Mark::Board { title: "T".into(), body: flow(), beside: Some(at) };
    s.apply(MarkOp::Put { id: "card/a".into(), mark, secs: 50.0 }, 0.0, Pos2::ZERO);
    s.arrange(0.0, Pos2::ZERO, &measure);
    assert!(
        !place(&s, "card/a", 1.0).intersects(Rect::from_min_size(pos2(1300.0, 80.0), Vec2::new(200.0, 60.0)))
    );
    assert!(s.has(true), "its arrow is on the low panel");
    // Kept by the user, it outlives a change of the app in front.
    press(&mut s, "card/a", Button::Pin, 1.0);
    s.moved(2.0);
    s.next(3.0);
    assert!(!s.has(true) && !s.is_empty());
}

#[test]
fn a_checklist_that_is_sent_again_keeps_what_the_user_ticked() {
    let mut s = scene();
    let list = |items: &[(&str, bool)]| Body::Checklist(items.iter().map(|i| (i.0.into(), i.1)).collect());
    let done = |s: &Scene| match &s.shown[0].mark {
        Mark::Board { body: Body::Checklist(all), .. } => all.iter().map(|i| i.1).collect::<Vec<_>>(),
        _ => panic!(),
    };
    let click = |s: &mut Scene, n| {
        let at = s.thing("card/a", n, 5.0, &measure).unwrap();
        s.press("card/a", at, 5.0, &measure);
    };
    add(&mut s, "card/a", list(&[("Train", false), ("Charger", true), ("Keys", false)]), 0.0);
    click(&mut s, 0);
    click(&mut s, 1);
    assert_eq!(done(&s), [true, false, false]);
    let more = [("Passport", false), ("Train", false), ("Charger", true), ("Keys", true)];
    for now in [6.0, 7.0] {
        add(&mut s, "card/a", list(&more), now);
        assert_eq!(done(&s), [false, true, false, true], "new, by hand, by hand, by the sender");
    }
}

#[test]
fn a_card_makes_room_for_what_is_pointed_at() {
    let ring = |r: Rect| {
        let at = Area { x: r.min.x, y: r.min.y, w: r.width(), h: r.height() };
        let mark = Mark::Ring { at, tag: String::new() };
        MarkOp::Put { id: "show/mark".into(), mark, secs: 8.0 }
    };
    let mut s = scene();
    add(&mut s, "card/a", short(), 0.0);
    add(&mut s, "card/b", short(), 0.0);
    let (a, b) = (place(&s, "card/a", 1.0), place(&s, "card/b", 1.0));
    let button = Rect::from_center_size(a.center(), vec2(60.0, 20.0));
    s.apply(ring(button), 1.0, Pos2::ZERO);
    let now = place(&s, "card/a", 1.0);
    assert!(!now.intersects(button) && !now.intersects(b) && SCREEN.contains_rect(now), "{now:?}");
    assert_eq!((now.size(), place(&s, "card/b", 1.0)), (a.size(), b), "the other one stays");
    add(&mut s, "card/c", short(), 2.0);
    assert!(!place(&s, "card/c", 2.7).intersects(button), "nor does a new one hide it");

    press(&mut s, "card/a", Button::Full, 3.0);
    s.apply(ring(button), 3.0, Pos2::ZERO);
    assert_eq!(place(&s, "card/a", 3.0), now, "no longer full screen");

    // No other place: it ends, unless it is pinned.
    press(&mut s, "card/b", Button::Pin, 3.0);
    s.apply(ring(SCREEN), 4.0, Pos2::ZERO);
    s.next(5.0);
    assert_eq!(s.frames(5.0, &measure).into_iter().map(|f| f.id).collect::<Vec<_>>(), ["card/b"]);
}

#[test]
fn a_click_of_alfred_goes_through_the_cards_for_a_moment() {
    let mut s = scene();
    add(&mut s, "card/a", short(), 0.0);
    press(&mut s, "card/a", Button::Pin, 5.0);
    assert!(!s.lets_through(5.0));
    s.apply(MarkOp::Through, 5.0, Pos2::ZERO);
    assert!(s.lets_through(5.5));
    let wait = s.next(5.5).expect("it looks again, to take clicks again");
    assert!(!s.lets_through(5.5 + wait) && wait < 1.0);
    assert_eq!(s.next(5.5 + wait), None);
}

#[test]
fn no_card_lies_under_the_capsule() {
    let mut s = scene();
    let capsule = Rect::from_min_size(pos2(645.0, 38.0), vec2(420.0, 26.0));
    // Beside a thing whose free side would put it at the top centre.
    let by = Area { x: 645.0, y: 180.0, w: 420.0, h: 900.0 };
    let mark =
        |by| Mark::Board { title: "T".into(), body: Body::Points(vec!["one".into()]), beside: Some(by) };
    for with in [None, Some(capsule)] {
        s.capsule = with;
        let id = format!("card/{}", with.is_some());
        s.apply(MarkOp::Put { id: id.clone(), mark: mark(by), secs: 100.0 }, 0.0, Pos2::ZERO);
        s.arrange(0.0, Pos2::ZERO, &measure);
        if with.is_some() {
            assert!(!place(&s, &id, 1.0).intersects(capsule));
        }
    }
    // Many cards: none of them there either.
    for i in 0..6 {
        add(&mut s, &format!("card/{i}"), short(), 2.0);
        assert!(!place(&s, &format!("card/{i}"), 3.0).intersects(capsule), "{i}");
    }
}

#[test]
fn a_model_turns_for_a_while_and_follows_the_mouse() {
    let cube = || {
        let points = vec![[-0.7, 0.0, 0.0], [0.7, 0.0, 0.0], [0.0, 0.7, 0.7]];
        Body::Model { points, names: vec![], lines: vec![(0, 1, 1), (1, 2, 1), (2, 0, 1)] }
    };
    let mut s = scene();
    add(&mut s, "card/a", cube(), 0.0);
    let look = |s: &Scene, now| s.frames(now, &measure).remove(0).prims;
    assert!(look(&s, 5.0) != look(&s, 6.0) && s.next(5.0).unwrap() < 0.05);
    s.hide("card/a", true);
    assert!(s.next(5.0).unwrap() > 5.0, "nobody can see it");
    s.hide("card/a", false);
    assert!(s.next(5.0).unwrap() < 0.05);
    assert!(look(&s, 40.0) == look(&s, 50.0) && s.next(40.0).unwrap() > 5.0, "it rests");

    let was = place(&s, "card/a", 6.0);
    let at = was.center() + vec2(0.0, 20.0);
    s.press("card/a", at, 6.0, &measure);
    let before = look(&s, 6.0);
    s.drag(at + vec2(60.0, 0.0), 6.0);
    s.release();
    assert!(look(&s, 6.0) != before && look(&s, 6.0) == look(&s, 9.0) && s.next(6.0).unwrap() > 5.0);
    assert_eq!(place(&s, "card/a", 6.0), was, "the card itself stays");
    // By its bar and its corner it is moved and resized like the others; the model fills it.
    s.press("card/a", was.min + vec2(20.0, 9.0), 7.0, &measure);
    s.drag(was.min + vec2(-40.0, 39.0), 7.0);
    s.release();
    let moved = place(&s, "card/a", 7.0);
    assert_eq!(moved, was.translate(vec2(-60.0, 30.0)));
    s.press("card/a", moved.max - vec2(3.0, 3.0), 7.0, &measure);
    s.drag(moved.max - vec2(3.0, 93.0), 7.0);
    s.release();
    assert_eq!(place(&s, "card/a", 7.0).height(), moved.height() - 90.0);

    s.still = true;
    add(&mut s, "card/a", cube(), 100.0);
    assert!(look(&s, 100.0) == look(&s, 110.0) && s.next(100.0).unwrap() > 5.0, "Reduce motion");
}
