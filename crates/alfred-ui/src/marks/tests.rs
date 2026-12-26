use alfred_core::bus::{Event, EventKind, Role, State};
use alfred_core::marks::{Area, Mark, MarkOp};
use alfred_core::testkit::TestBed;
use egui::{Pos2, Rect, Vec2, pos2, vec2};

use super::draw::{self, CELL, Prim};
use super::scene::{COLUMNS, Scene, View, from_event};

const SCREEN: Rect = Rect::from_min_max(Pos2::ZERO, pos2(1710.0, 1112.0));
/// To the left of the main display and a bit higher.
const LEFT: Rect = Rect::from_min_max(pos2(-1921.0, -100.0), pos2(-1.0, 980.0));
const AREA: Area = Area { x: 400.0, y: 300.0, w: 96.0, h: 30.0 };

fn measure(text: &str, size: f32, _bold: bool) -> f32 {
    text.chars().count() as f32 * size * 0.6
}
fn view(screen: Rect) -> View<'static> {
    View { screen, active: true, levels: &[0.5; COLUMNS], text_width: &measure }
}
fn put(id: &str, mark: Mark, secs: f32) -> MarkOp {
    MarkOp::Put { id: id.into(), mark, secs }
}
fn ring(at: Area) -> Mark {
    Mark::Ring { at, tag: "Format".into() }
}
fn caption() -> Mark {
    Mark::Caption { text: "First, open the Format menu.".into() }
}
fn clear(group: &str) -> MarkOp {
    MarkOp::Clear { group: group.into() }
}
fn texts(prims: &[Prim]) -> Vec<String> {
    let text = |p: &Prim| if let Prim::Text { text, .. } = p { Some(text.clone()) } else { None };
    prims.iter().filter_map(text).collect()
}
/// Both panels of a display, the low one first.
fn paint(s: &Scene, now: f64, v: &View) -> Vec<Prim> {
    [true, false].map(|low| s.paint(now, v, low)).concat()
}
fn every_mark() -> Vec<Mark> {
    let tag = String::from("Name");
    vec![
        Mark::Target { to: AREA },
        ring(AREA),
        Mark::Hover { at: AREA, tag: tag.clone() },
        Mark::Frame { at: AREA, tag },
        Mark::Underline { at: AREA },
        Mark::Spotlight { at: AREA },
        Mark::Highlight { at: AREA },
        Mark::Number { at: AREA, n: 3 },
        Mark::Arrow { at: AREA },
        caption(),
        Mark::Heard { text: "hello there".into(), done: false },
        Mark::Card { title: "Title".into(), lines: vec!["one".into()], beside: Some(AREA) },
    ]
}

#[test]
fn marks_are_replaced_cleared_by_group_and_expire() {
    let (mut s, v) = (Scene::default(), view(SCREEN));
    s.apply(put("task/caption", caption(), 2.0), 0.0, Pos2::ZERO);
    s.apply(put("task/caption", Mark::Caption { text: "Second".into() }, 2.0), 0.0, Pos2::ZERO);
    s.apply(put("show/1", Mark::Caption { text: "Other".into() }, 9.0), 0.0, Pos2::ZERO);
    s.next(1.0);
    assert_eq!(texts(&paint(&s, 1.0, &v)), ["Second", "Other"]);
    s.apply(clear("show/"), 1.0, Pos2::ZERO);
    s.next(1.3);
    assert_eq!(texts(&paint(&s, 1.3, &v)), ["Second"]);
    assert!(s.next(2.1).is_some() && !s.is_empty(), "it dissolves first");
    assert_eq!((s.next(2.3), s.is_empty()), (None, true));
    // Even a caller that asks for ever gets an end.
    s.apply(put("a", caption(), f32::INFINITY), 3.0, Pos2::ZERO);
    assert_eq!(s.next(64.0), None);
}

#[test]
fn the_picture_is_only_redrawn_while_something_moves() {
    let mut s = Scene::default();
    assert_eq!(s.next(0.0), None);
    s.apply(put("a", caption(), 5.0), 0.0, Pos2::ZERO);
    assert_eq!(s.next(0.1), Some(1.0 / 60.0));
    assert_eq!(s.next(1.0), Some(4.0));
    s.apply(put("b", Mark::Heard { text: "hi".into(), done: false }, 5.0), 1.0, Pos2::ZERO);
    assert_eq!(s.next(2.0), Some(1.0 / 30.0));
}

#[test]
fn the_ring_waits_for_the_crosshair_and_then_draws_in() {
    let (mut s, v) = (Scene::default(), view(SCREEN));
    s.apply(put("a", ring(AREA), 3.0), 0.0, pos2(900.0, 900.0));
    let lit = |s: &Scene, now| {
        let cells = paint(s, now, &v).into_iter().filter_map(|p| match p {
            Prim::Cells { at, glow: true, .. } => Some(at.len()),
            _ => None,
        });
        cells.sum::<usize>()
    };
    let cross = draw::crosshair(pos2(0.0, 0.0)).len();
    assert_eq!((lit(&s, 0.0), lit(&s, 0.3)), (cross, cross));
    let whole = draw::ring(Rect::from_min_size(pos2(AREA.x, AREA.y), vec2(AREA.w, AREA.h))).len();
    assert!(lit(&s, 0.40) > cross && lit(&s, 0.40) < cross + whole);
    s.next(1.5);
    assert_eq!(lit(&s, 1.5), whole, "the crosshair has gone, the ring is closed");
    assert_eq!(texts(&paint(&s, 1.5, &v)), ["Format"]);
}

#[test]
fn a_ring_hugs_its_control_on_the_grid() {
    for at in [
        Rect::from_min_size(pos2(401.3, 300.7), vec2(96.0, 30.0)),
        Rect::from_min_size(pos2(-900.5, -40.0), vec2(700.0, 500.0)),
        Rect::from_min_size(pos2(10.0, 10.0), vec2(4.0, 4.0)),
    ] {
        let cells = draw::ring(at);
        let near = at.expand(12.01);
        for (x, y) in &cells {
            let square = Rect::from_min_size(pos2(*x as f32, *y as f32) * CELL, Vec2::splat(CELL));
            assert!(near.contains_rect(square), "{square:?} is far from {at:?}");
            assert!(!square.shrink(0.1).intersects(at), "{square:?} covers {at:?}");
        }
        let start = cells[0];
        assert!(start.0 as f32 * CELL <= at.center().x && start.1 as f32 * CELL <= at.min.y);
    }
}

#[test]
fn everything_snaps_to_one_grid() {
    assert_eq!(draw::cell(pos2(2.9, 3.0)), (0, 1));
    assert_eq!(draw::cell(pos2(-0.1, -3.1)), (-1, -2));
    let r = draw::snap(Rect::from_min_max(pos2(-4.0, 1.0), pos2(4.0, 6.0)));
    assert_eq!(r, Rect::from_min_max(pos2(-6.0, 0.0), pos2(6.0, 6.0)));
    let on_grid = |v: f32| (v / CELL).fract().abs() < 1e-3;
    for screen in [SCREEN, LEFT] {
        let b = draw::inside(vec2(100.0, 40.0), screen.max, screen);
        assert!([b.min.x, b.min.y, b.max.x, b.max.y].into_iter().all(on_grid) && screen.contains_rect(b));
    }
    let share = |s: f32| (0..16).filter(|i| draw::keep((i % 4, i / 4), s)).count();
    assert_eq!((share(0.0), share(0.5), share(1.0)), (0, 8, 16));
}

#[test]
fn tags_and_cards_stay_on_the_screen_and_off_the_thing() {
    for screen in [SCREEN, LEFT] {
        let (w, h) = (90.0, 30.0);
        for corner in [
            screen.min,
            pos2(screen.max.x - w, screen.min.y),
            pos2(screen.min.x, screen.max.y - h),
            screen.max - vec2(w, h),
            screen.center(),
        ] {
            let at = Rect::from_min_size(corner, vec2(w, h));
            let tag = draw::place_tag(vec2(120.0, 24.0), at, screen);
            assert!(screen.contains_rect(tag) && !tag.intersects(at), "{tag:?} for {at:?}");
            let card = draw::place_card(vec2(360.0, 220.0), Some(at), screen);
            assert!(screen.contains_rect(card) && !card.intersects(at), "{card:?} for {at:?}");
            assert!(card.max.y <= screen.max.y - 110.0, "the caption has its own place");
        }
        let full = draw::place_card(vec2(360.0, 220.0), Some(screen), screen);
        assert!(screen.contains_rect(full) && full.min.x > screen.center().x);
    }
}

#[test]
fn a_mark_shows_on_the_display_it_is_on() {
    let mut s = Scene::default();
    s.still = true;
    s.apply(put("a", ring(Area { x: -500.0, ..AREA }), 3.0), 0.0, Pos2::ZERO);
    s.apply(put("b", caption(), 3.0), 0.0, Pos2::ZERO);
    assert_eq!(texts(&paint(&s, 0.0, &View { active: false, ..view(LEFT) })), ["Format"]);
    assert_eq!(texts(&paint(&s, 0.0, &view(SCREEN))), ["First, open the Format menu."]);
    let captions = paint(&s, 0.0, &view(LEFT));
    let Some(Prim::Text { at, .. }) = captions.iter().rfind(|p| matches!(p, Prim::Text { .. })) else {
        panic!("no caption")
    };
    assert!(LEFT.contains(*at) && at.y > LEFT.max.y - 110.0);
}

#[test]
fn a_place_that_cannot_be_is_ignored() {
    let mut s = Scene::default();
    for bad in [
        Area { w: 0.0, ..AREA },
        Area { h: -3.0, ..AREA },
        Area { x: f32::NAN, ..AREA },
        Area { w: 1e9, ..AREA },
    ] {
        s.apply(put("a", ring(bad), 3.0), 0.0, Pos2::ZERO);
        assert!(s.is_empty(), "{bad:?}");
    }
}

#[test]
fn all_marks_are_grey_and_complete_at_once_with_reduce_motion() {
    for mark in every_mark() {
        let mut s = Scene::default();
        s.still = true;
        s.apply(put("a", mark.clone(), 3.0), 0.0, Pos2::ZERO);
        let v = view(SCREEN);
        let picture = paint(&s, 0.0, &v);
        assert!(!picture.is_empty(), "{mark:?}");
        if !matches!(mark, Mark::Target { .. } | Mark::Ring { .. }) {
            assert_eq!(picture, paint(&s, 1.2, &v), "{mark:?} still moves");
        }
        // The same picture with motion, at every stage: no hue.
        s.still = false;
        for now in [0.0, 0.1, 0.4, 1.0, 2.9, 3.1] {
            for p in paint(&s, now, &v) {
                let (Prim::Cells { colour: c, .. }
                | Prim::Fill { colour: c, .. }
                | Prim::Text { colour: c, .. }) = p;
                assert!(c.r() == c.g() && c.g() == c.b(), "{mark:?}");
            }
        }
    }
}

#[test]
fn the_card_has_an_x_that_closes_it() {
    let (mut s, v) = (Scene::default(), view(SCREEN));
    let mark = Mark::Card { title: "Pivot".into(), lines: vec!["word ".repeat(30)], beside: None };
    s.apply(put("a", mark, 30.0), 0.0, Pos2::ZERO);
    assert_eq!(texts(&paint(&s, 0.3, &v)).first().map(String::as_str), Some("answer"));
    let x = s.close_box(1.0, &v).unwrap();
    assert!(SCREEN.contains_rect(x) && s.close_box(1.0, &View { active: false, ..view(SCREEN) }).is_none());
    let whole = texts(&paint(&s, 5.0, &v)).join(" ");
    assert!(whole.contains("Pivot") && whole.contains("- word") && whole.contains('…'), "{whole}");
    s.close_card(5.0);
    assert!(s.close_box(5.0, &v).is_none() && s.next(5.3).is_none());
}

#[test]
fn speech_becomes_one_bubble() {
    let said = |text: &str, is_final| Event::Transcript { role: Role::User, text: text.into(), is_final };
    assert_eq!(from_event(said("typed", true), false, true), None);
    assert_eq!(from_event(said("he", false), false, false), None, "off, or Alfred's window is in front");
    let (mut s, v) = (Scene::default(), view(SCREEN));
    for (now, text) in [(0.0, "how do"), (0.5, "how do I")] {
        let op = from_event(said(text, false), s.heard(now), true).unwrap();
        s.apply(op, now, Pos2::ZERO);
    }
    assert_eq!(texts(&paint(&s, 0.5, &v)), ["how do"], "not typed again");
    assert_eq!(texts(&paint(&s, 0.53, &v)), ["how do I"], "new words are typed");
    s.apply(from_event(said("how do I?", true), true, true).unwrap(), 1.0, Pos2::ZERO);
    assert!(s.heard(1.7) && !s.heard(1.9));
    let speaking = Event::StateChanged { state: State::Speaking };
    assert_eq!(from_event(speaking, true, true), Some(clear("heard")));
    let sleeping = Event::StateChanged { state: State::Sleeping };
    assert_eq!(from_event(sleeping.clone(), true, true), Some(clear("heard")));
    assert_eq!(from_event(sleeping, false, true), None, "a card is still being read");
    let word = String::new;
    let question = Event::ConfirmRequested { key: word(), title: word(), detail: word(), timeout_s: 9.0 };
    for stop in [Event::Interrupt, Event::ShuttingDown, question] {
        assert_eq!(from_event(stop, false, false), Some(clear("")));
    }
}

#[test]
fn another_app_in_front_ends_what_points_at_a_place() {
    let card = |beside| Mark::Card { title: "T".into(), lines: vec![], beside };
    let (mut s, v) = (Scene::default(), view(SCREEN));
    s.still = true;
    for (id, mark) in [
        ("task/caption", caption()),
        ("task/ring", ring(AREA)),
        ("show/mark", ring(AREA)),
        ("show/card", card(Some(AREA))),
    ] {
        s.apply(put(id, mark, 30.0), 0.0, Pos2::ZERO);
    }
    s.moved(1.0);
    s.next(1.0);
    assert_eq!(texts(&paint(&s, 1.0, &v)), ["First, open the Format menu."]);
    s.apply(put("show/card", card(None), 30.0), 1.0, Pos2::ZERO);
    s.moved(2.0);
    s.next(2.0);
    assert!(s.has(true), "a card beside nothing stays");
}

#[test]
fn outlines_and_arrows_stay_on_the_display() {
    for screen in [SCREEN, LEFT] {
        let bar = Rect::from_min_size(screen.min, vec2(230.0, screen.height()));
        let edge = Rect::from_min_size(pos2(screen.min.x + 60.0, screen.max.y - 4.0), vec2(90.0, 4.0));
        let top = Rect::from_min_size(screen.min + vec2(500.0, 0.0), vec2(50.0, 24.0));
        for at in [screen, bar, edge, top] {
            let framed = draw::framed(at, screen);
            for k in draw::ring(framed).into_iter().chain(draw::frame(framed)) {
                assert!(screen.contains(draw::centre(k)), "{k:?} of {at:?}");
            }
            let (from, to) = draw::arrow_to(at, screen);
            assert!(screen.contains(from) && screen.contains(to) && from.distance(to) > 100.0, "{at:?}");
            assert!(screen.contains_rect(draw::place_tag(vec2(120.0, 24.0), framed, screen)));
        }
        let inner = Rect::from_center_size(screen.center(), vec2(90.0, 30.0));
        assert_eq!(draw::framed(inner, screen), inner);
    }
}

#[test]
fn the_crosshair_leaves_the_words_free() {
    let mut s = Scene::default();
    (s.still, s.screens) = (true, vec![LEFT, SCREEN]);
    for (x, y) in [(400.0, 300.0), (0.0, 0.0), (1614.0, 1082.0), (-900.0, 940.0), (-100.0, 950.0)] {
        let at = Rect::from_min_size(pos2(x, y), vec2(96.0, 30.0));
        for hover in [false, true] {
            let (area, tag) = (Area { x, y, w: 96.0, h: 30.0 }, String::new());
            let mark = if hover { Mark::Hover { at: area, tag } } else { Mark::Ring { at: area, tag } };
            s.apply(put("a", mark, 3.0), 0.0, Pos2::ZERO);
            let screen = if x < 0.0 { LEFT } else { SCREEN };
            let cross = s.cursor_at(0.0).unwrap();
            for k in draw::bed(&draw::crosshair(cross)) {
                assert!(!at.shrink(1.0).contains(draw::centre(k)), "{at:?} is covered");
            }
            assert!(screen.contains(cross));
        }
    }
}

/// `LEAD_S` in alfred-core relies on it.
#[test]
fn any_name_can_be_read_before_the_step_happens() {
    let (mut s, v, name) = (Scene::default(), view(SCREEN), "x".repeat(32));
    s.apply(put("a", Mark::Ring { at: AREA, tag: name.clone() }, 3.0), 0.0, pos2(900.0, 900.0));
    assert_eq!(texts(&paint(&s, 0.93, &v)), [name]);
}

#[test]
fn the_bubble_stands_still_while_its_words_come() {
    let (mut s, v) = (Scene::default(), view(SCREEN));
    let place = |s: &Scene, now| {
        paint(s, now, &v)
            .into_iter()
            .find_map(|p| if let Prim::Text { at, .. } = p { Some(at) } else { None })
    };
    s.apply(put("heard", Mark::Heard { text: "how do".into(), done: false }, 20.0), 0.0, Pos2::ZERO);
    let start = place(&s, 0.1);
    s.apply(
        put("heard", Mark::Heard { text: "how do I turn this".into(), done: false }, 20.0),
        2.0,
        Pos2::ZERO,
    );
    assert_eq!(texts(&paint(&s, 2.1, &v)), ["how do I t"]);
    assert_eq!((start.is_some(), start), (true, place(&s, 2.9)));
    assert_eq!(texts(&paint(&s, 2.9, &v)), ["how do I turn this"]);
}

/// The seam the tools will use: they publish, and a test reads back what was sent.
#[test]
fn a_test_bed_records_what_was_sent() {
    let bed = TestBed::new();
    let event = Event::Marks { op: put("task/ring", ring(AREA), 3.0) };
    bed.core.bus.publish(event.clone());
    assert_eq!(bed.seen(EventKind::Marks), [event]);
}
