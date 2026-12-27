//! What moves on and around the cards, and game mode.
use alfred_core::bus::State;
use alfred_core::marks::{Area, Body, Edge, Mark, MarkOp, Node};
use alfred_core::testkit::TestBed;
use egui::{Pos2, Rect, pos2, vec2};

use super::cards::{Button, RUN_S};
use super::draw::{CELL, Prim};
use super::game::{Front, decide, park, parked, sides};
use super::orb::Companion;
use super::scene::{Scene, View};

const SCREEN: Rect = Rect::from_min_max(Pos2::ZERO, pos2(1280.0, 832.0));

fn measure(text: &str, size: f32, _bold: bool) -> f32 {
    text.chars().count() as f32 * size * 0.6
}
fn scene() -> Scene {
    let mut s = Scene::default();
    s.screens = vec![SCREEN];
    s
}
fn flow() -> Body {
    let nodes = ["Start", "Signed in?", "Ask"].map(|t| Node { text: t.into(), decision: false });
    let edge = |from, to, label: &str| Edge { from, to, label: label.into() };
    Body::Flow { nodes: nodes.into(), edges: vec![edge(0, 1, ""), edge(1, 2, "no")] }
}
fn put(s: &mut Scene, id: &str, body: Body, now: f64) {
    let mark = Mark::Board { title: "Title".into(), body, beside: None };
    s.apply(MarkOp::Put { id: id.into(), mark, secs: 100.0 }, now, pos2(640.0, 700.0));
    s.arrange(now, Pos2::ZERO, &measure);
}
fn ring(s: &mut Scene, id: &str, x: f32, now: f64) {
    let at = Area { x, y: 400.0, w: 90.0, h: 30.0 };
    let mark = Mark::Ring { at, tag: String::new() };
    s.apply(MarkOp::Put { id: id.into(), mark, secs: 3.0 }, now, Pos2::ZERO);
    s.arrange(now, Pos2::ZERO, &measure);
}
fn place(s: &Scene, id: &str, now: f64) -> Option<Rect> {
    s.frames(now, &measure).into_iter().find(|f| f.id == id).map(|f| f.rect)
}
/// The closed white cells on a diagram that are not the head of an arrow.
fn dots(s: &Scene, now: f64) -> Vec<(i32, i32)> {
    let cells = |now| {
        let all = s.frames(now, &measure).remove(0).prims;
        let of = all.into_iter().find_map(|p| if let Prim::Clip { of, .. } = p { Some(of) } else { None });
        let solid = |p| if let Prim::Cells { at, size: CELL, .. } = p { at } else { vec![] };
        of.unwrap().into_iter().flat_map(solid).collect::<Vec<_>>()
    };
    let rest = cells(90.0);
    cells(now).into_iter().filter(|k| !rest.contains(k)).collect()
}

#[test]
fn the_crosshair_opens_a_new_card_from_its_corner() {
    let mut s = scene();
    put(&mut s, "card/a", flow(), 0.0);
    assert_eq!((s.cursor_at(0.0), place(&s, "card/a", 0.2)), (Some(pos2(640.0, 700.0)), None), "on its way");
    let full = place(&s, "card/a", 2.0).unwrap();
    assert_eq!(s.cursor_at(0.35), Some(full.min));
    let half = place(&s, "card/a", 0.4).unwrap();
    assert!(half.min == full.min && half.width() < full.width() && half.height() < full.height());
    assert!(s.cursor_at(0.4).unwrap().distance(half.max) < 2.0 * CELL, "it holds the other corner");
    assert_eq!(s.cursor_at(0.61), Some(full.max));
    s.next(1.5);
    assert_eq!(s.cursor_at(1.5), None);
    put(&mut s, "card/a", flow(), 2.0);
    assert_eq!((s.cursor_at(2.0), place(&s, "card/a", 2.3)), (None, Some(full)), "the same card is not new");

    // First it goes where it is going, and it opens one card at a time.
    let mut s = scene();
    ring(&mut s, "show/mark", 900.0, 0.0);
    put(&mut s, "card/a", flow(), 0.1);
    let at = s.cursor_at(0.34).unwrap();
    for now in [0.2, 0.36] {
        s.next(now);
        s.arrange(now, Pos2::ZERO, &measure);
    }
    assert!(at.x > 850.0 && s.cursor_at(0.36).unwrap().distance(at) < 9.0, "{at:?}");
    put(&mut s, "card/b", Body::Points(vec!["one".into()]), 0.5);
    assert!(place(&s, "card/b", 0.5).is_some(), "it grows by itself");
    assert_eq!(s.cursor_at(0.36 + 0.35), Some(place(&s, "card/a", 5.0).unwrap().min));

    // One that is cleared on the way: whoever sent it is told.
    let mut s = scene();
    put(&mut s, "card/a", flow(), 0.0);
    s.apply(MarkOp::Clear { group: "card/".into() }, 0.1, Pos2::ZERO);
    s.next(1.0);
    assert!(s.is_empty() && s.gone == ["card/a"]);
}

#[test]
fn a_card_that_ends_before_it_opens_is_never_seen() {
    let near = Area { x: 200.0, y: 300.0, w: 90.0, h: 30.0 };
    let send = |s: &mut Scene, id: &str, now| {
        let mark = Mark::Board { title: "Title".into(), body: flow(), beside: Some(near) };
        s.apply(MarkOp::Put { id: id.into(), mark, secs: 100.0 }, now, pos2(640.0, 700.0));
        s.arrange(now, Pos2::ZERO, &measure);
    };
    let never = |s: &mut Scene, name: &str| {
        for now in [0.2, 0.3, 0.36, 0.4, 0.44, 0.46] {
            s.arrange(now, Pos2::ZERO, &measure);
            s.next(now);
            assert_eq!(place(s, "card/a", now), None, "{name} at {now}");
        }
        assert_eq!(s.cursor_at(0.46), None, "{name}: and the crosshair goes too");
        assert!(s.gone.contains(&"card/a".to_owned()), "{name}: whoever sent it is told");
    };
    let mut s = scene();
    send(&mut s, "card/a", 0.0);
    s.moved(0.2);
    never(&mut s, "another app");

    // Something is pointed at that fills the display: there is no other place for the card.
    let mut s = scene();
    send(&mut s, "card/a", 0.0);
    assert!(!s.make_room(SCREEN, 0.2, false), "only what is pointed at ends it");
    s.make_room(SCREEN, 0.2, true);
    never(&mut s, "no room");

    // Too many at once: the oldest goes.
    let mut s = scene();
    for id in ["card/a", "1", "2", "3", "4", "5", "6", "7", "8"] {
        send(&mut s, id, 0.2);
    }
    never(&mut s, "too many");

    let mut s = scene();
    put(&mut s, "card/a", flow(), 0.0);
    s.moved(0.2);
    s.next(0.2);
    assert!(place(&s, "card/a", 0.7).is_some(), "one that points at nothing opens");
}

#[test]
fn dots_run_along_the_arrows_and_then_the_card_rests() {
    let mut s = scene();
    put(&mut s, "card/a", flow(), 0.0);
    let start = 0.35 + 0.25 + 1.2; // it came, opened and typed itself
    assert_eq!(dots(&s, start - 0.01), []);
    let (early, late) = (dots(&s, start + 0.3), dots(&s, start + 0.8));
    assert!(early.len() >= 2 && late.len() >= 2 && early != late, "{early:?} {late:?}");
    assert!(early.iter().map(|k| k.1).min() < late.iter().map(|k| k.1).min(), "downwards");
    assert!(s.next(start + 2.0).unwrap() < 0.02);
    let end = start + 3.0 * RUN_S + 0.01;
    assert_eq!(dots(&s, end), []);
    assert!(s.next(end).unwrap() > 90.0, "nothing to redraw");
}

#[test]
fn with_reduce_motion_all_is_there_at_once() {
    let mut s = scene();
    (s.still, s.busy) = (true, true);
    put(&mut s, "card/a", flow(), 0.0);
    assert_eq!((s.cursor_at(0.0), place(&s, "card/a", 0.0)), (None, place(&s, "card/a", 50.0)));
    for now in [0.0, 1.0, 2.0, 4.0] {
        assert_eq!(dots(&s, now), []);
    }
    assert!(s.next(0.0).unwrap() > 90.0);
    ring(&mut s, "task/ring", 100.0, 1.0);
    s.next(5.0);
    s.arrange(5.0, Pos2::ZERO, &measure);
    assert_eq!(s.waits(), None);
}

#[test]
fn the_crosshair_waits_between_two_steps_while_work_goes_on() {
    let mut s = scene();
    let look = |s: &mut Scene, now| {
        s.arrange(now, Pos2::ZERO, &measure);
        (s.waits(), s.next(now)).0
    };
    s.busy = true;
    ring(&mut s, "task/ring", 100.0, 0.0);
    assert_eq!(look(&mut s, 0.5), None, "it has just arrived");
    let at = s.cursor_at(0.5);
    assert!(at.is_some() && look(&mut s, 1.0) == at && look(&mut s, 9.0) == at, "longer than the ring");
    let wait = s.next(9.0).unwrap();
    assert!(wait > 0.05 && wait < 0.34, "three looks a second are enough: {wait}");
    let view = View { screen: SCREEN, active: true, levels: &[], text_width: &measure };
    let pictures = [9.0, 9.4].map(|now| s.paint(now, &view, false));
    assert!(pictures[0] != pictures[1] && s.has(false) && !s.is_empty());
    ring(&mut s, "task/ring", 600.0, 10.0);
    assert_eq!((s.cursor_at(10.0), s.waits()), (at, None), "from there to the next one");
    assert!(look(&mut s, 11.0) != at);
    s.busy = false;
    assert_eq!(look(&mut s, 11.1), None);
    s.busy = true;
    s.apply(MarkOp::Clear { group: "task/".into() }, 12.0, Pos2::ZERO);
    assert_eq!(look(&mut s, 13.0), None);
    assert!(s.is_empty());

    // Steps that point at nothing: a key, a scroll. Pointing::show clears only the ring then.
    let bare = |s: &mut Scene, now| {
        s.apply(MarkOp::Clear { group: "task/ring".into() }, now, Pos2::ZERO);
        look(s, now + 0.5)
    };
    s.busy = true;
    ring(&mut s, "task/ring", 100.0, 13.0);
    assert!(s.travels() && look(&mut s, 13.5).is_none());
    assert_eq!((bare(&mut s, 14.0), bare(&mut s, 15.0)), (at, at));
    assert!(!s.travels(), "the orb is back at the pointer meanwhile");
    s.moved(16.0);
    assert_eq!(look(&mut s, 16.1), None, "another app is in front");
    ring(&mut s, "task/ring", 100.0, 17.0);
    assert_eq!(bare(&mut s, 18.0), at);
    s.stop(19.0);
    assert_eq!(look(&mut s, 19.1), None);

    // Of an answer only while its mark is up: the next question has nothing to do with it.
    ring(&mut s, "show/mark", 100.0, 20.0);
    assert!(look(&mut s, 22.0).is_some() && look(&mut s, 24.0).is_none());

    // A walkthrough: beside its box.
    put(&mut s, "card/a", flow(), 30.0);
    look(&mut s, 32.0);
    s.apply(MarkOp::Step { id: "card/a".into(), nodes: vec![1] }, 40.0, Pos2::ZERO);
    let card = place(&s, "card/a", 40.0).unwrap();
    assert_eq!(look(&mut s, 40.2), None, "the highlight is on its way");
    let at = look(&mut s, 41.0).unwrap();
    assert!(card.expand(36.0).contains(at) && !card.expand(20.0).contains(at), "beside it: {at:?}");
    assert_eq!(look(&mut s, 71.0), None, "it is long over");
}

#[test]
fn only_a_game_that_fills_a_display_is_one() {
    let front = |name: &str, category: &str, window: Rect| Front {
        name: name.into(),
        category: category.into(),
        windows: vec![Rect::from_min_size(pos2(5.0, 5.0), vec2(80.0, 20.0)), window],
        pid: 0,
    };
    for (name, category, list, want) in [
        ("Chess", "public.app-category.board-games", "", true),
        ("Chess", "public.app-category.games", "", true),
        ("Keynote", "public.app-category.productivity", "Minecraft", false),
        ("Minecraft Launcher", "", "steam, minecraft", true),
        ("java", "", "Java", true),
        ("Steamroller", "", "steam", false),
        ("Anything", "", " , ", false),
        ("", "", "", false),
    ] {
        assert_eq!(front(name, category, SCREEN).is_game(list), want, "{name} {category} {list}");
    }
    let second = Rect::from_min_size(pos2(1280.0, -200.0), vec2(1920.0, 1080.0));
    let screens = [(SCREEN, 32.0), (second, 0.0)];
    for (window, want) in [
        (SCREEN, Some(SCREEN)),
        (SCREEN.with_min_y(32.0), Some(SCREEN)), // below the notch, as macOS puts it
        (SCREEN.with_min_y(60.0), None),
        (SCREEN.with_max_y(760.0), None), // the Dock is there
        (second, Some(second)),
        (second.with_min_y(-176.0), None), // zoomed, under the menu bar
        (SCREEN.union(second), Some(SCREEN)),
    ] {
        assert_eq!(front("Chess", "", window).fills(&screens), want, "{window:?}");
    }
}

#[test]
fn game_mode_is_off_until_the_user_wants_it() {
    let bed = TestBed::new();
    let config = &bed.core.config;
    let looks = |name: &str, category: &str, window: Rect| {
        let front = Front { name: name.into(), category: category.into(), pid: 7, windows: vec![] };
        let windows = |pid| if pid == 7 { vec![window] } else { vec![] };
        decide(config, || Some(front), windows, &[(SCREEN, 32.0)])
    };
    let (chess, small) = ("public.app-category.board-games", SCREEN.shrink(50.0));
    let never = |_| -> Vec<Rect> { panic!("no game: its windows are not looked at") };
    assert_eq!(decide(config, || panic!("it is off"), never, &[]), (false, None));
    config.set("game_mode", true.into()).unwrap();
    assert_eq!(looks("Chess", chess, SCREEN), (true, Some(SCREEN)));
    assert_eq!(looks("Chess", chess, small), (true, None), "it looks again soon");
    assert_eq!(looks("Roblox", "", SCREEN), (true, Some(SCREEN)), "on the list from the start");
    assert_eq!(decide(config, || Some(Front::default()), never, &[]), (false, None));
    assert_eq!(decide(config, || None, never, &[]), (false, None));
    config.set("game_apps", "Tetris".into()).unwrap();
    assert_eq!(looks("Roblox", "", SCREEN), (false, None));
    assert_eq!(looks("Tetris", "", SCREEN), (true, Some(SCREEN)));
}

#[test]
fn the_orb_parks_at_the_edge_of_the_display_of_the_game() {
    let second = Rect::from_min_size(pos2(-1920.0, -200.0), vec2(1920.0, 1080.0));
    for screen in [SCREEN, second] {
        let mut c = Companion::default();
        let at = park(screen);
        assert!(screen.contains(at));
        c.event(&alfred_core::bus::Event::StateChanged { state: State::Thinking }, 0.0, &measure);
        // Wherever it was: it had turned to the other side.
        for (i, p) in [pos2(1275.0, 820.0), at, at].into_iter().enumerate() {
            for k in 0..60 {
                c.step(i as f64 * 2.0 + f64::from(k) / 30.0, p, &[SCREEN, second], true);
            }
        }
        assert!(c.at.x < screen.min.x + 45.0 && (c.at.y - screen.center().y).abs() < 45.0, "{:?}", c.at);
        let bubble = c.bubble_box().unwrap();
        assert!(screen.contains_rect(bubble) && parked(screen).contains_rect(bubble), "{bubble:?}");
    }
}

#[test]
fn in_a_game_cards_lie_at_the_sides_and_take_no_clicks() {
    let mut s = scene();
    let long = || Body::Points((0..90).map(|i| format!("line {i}")).collect());
    put(&mut s, "card/a", flow(), 0.0);
    put(&mut s, "card/b", long(), 0.0);
    let at = s.button("card/a", Button::Full, 5.0, &measure).unwrap();
    s.press("card/a", at, 5.0, &measure);
    let was = [place(&s, "card/a", 5.0), place(&s, "card/b", 5.0)];
    s.play(Some(SCREEN));
    s.arrange(6.0, Pos2::ZERO, &measure);
    for i in 0..5 {
        put(&mut s, &format!("card/{i}"), if i % 2 == 0 { flow() } else { long() }, 6.0);
    }
    s.next(14.0);
    let all = s.frames(14.0, &measure);
    assert_eq!(all.len(), 7);
    for f in &all {
        assert!(sides(SCREEN).iter().any(|side| side.contains_rect(f.rect)), "{:?}", f.rect);
        assert!(f.rect.width() >= 330.0, "its buttons have room");
    }
    let (a, b) = (all[0].rect, all[1].rect);
    assert!(!a.intersects(b) && !a.intersects(parked(SCREEN)), "{a:?} {b:?}");
    assert!(!s.takes_clicks(14.0));
    assert_eq!(s.next(14.0).map(|w| w > 1.0), Some(true), "and it does not look all the time");
    s.play(None);
    s.arrange(15.0, Pos2::ZERO, &measure);
    assert!(s.takes_clicks(15.0));
    assert_eq!([place(&s, "card/a", 15.0), place(&s, "card/b", 15.0)], was, "as they were");
    assert!(place(&s, "card/1", 15.0).is_some_and(|r| SCREEN.contains_rect(r)));
}

#[test]
fn a_game_moves_only_the_cards_on_its_own_display() {
    let second = Rect::from_min_size(pos2(1280.0, 0.0), vec2(1920.0, 1080.0));
    let mut s = scene();
    s.screens.push(second);
    let send = |s: &mut Scene, id: &str, pointer| {
        let mark = Mark::Board { title: "Title".into(), body: flow(), beside: None };
        s.apply(MarkOp::Put { id: id.into(), mark, secs: 100.0 }, 0.0, pointer);
        s.arrange(0.0, pointer, &measure);
    };
    let (here, there) = (SCREEN.center(), second.center());
    send(&mut s, "a", here);
    send(&mut s, "b", there);
    send(&mut s, "full", there);
    let at = s.button("full", Button::Full, 5.0, &measure).unwrap();
    s.press("full", at, 5.0, &measure);
    let all = |s: &Scene| ["a", "b", "full"].map(|id| place(s, id, 5.0).unwrap());
    let game = |s: &mut Scene, on| {
        s.play(on);
        s.arrange(5.0, here, &measure); // the pointer is in the game
        all(s)
    };
    let aside = |r: Rect, on: Rect| sides(on).iter().any(|side| side.contains_rect(r));
    let was = all(&s);
    assert!(SCREEN.contains_rect(was[0]) && second.contains_rect(was[1]) && was[2].width() > 1800.0);
    let first = game(&mut s, Some(SCREEN));
    assert!(aside(first[0], SCREEN) && first[1..] == was[1..], "{first:?}");
    assert!(!s.takes_clicks(5.0));
    send(&mut s, "new", there);
    let new = place(&s, "new", 5.0).unwrap();
    assert!(second.contains_rect(new));
    // The game goes to the other display, and ends.
    let other = game(&mut s, Some(second));
    assert!(other[0] == was[0] && aside(other[1], second) && aside(other[2], second), "{other:?}");
    assert_eq!((game(&mut s, None), place(&s, "new", 5.0)), (was, Some(new)));
}
