//! The capsule at the notch: geometry, what it shows and what a click does.
use alfred_core::bus::{Event, Level, Link, Role, State};
use alfred_core::job::{JobEnd, Part};
use alfred_core::marks::MarkOp;
use egui::{Pos2, Rect, pos2, vec2};

use super::draw::Prim;
use super::notch::{Capsule, Display, Key, gap, home, place};

/// On the capsule.
const ON: Pos2 = pos2(640.0, 36.0);

fn measure(text: &str, size: f32, _bold: bool) -> f32 {
    text.chars().count() as f32 * size * 0.6
}
fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(pos2(x, y), vec2(w, h))
}
/// A MacBook Air at 1280 x 832.
fn notched() -> Display {
    let frame = rect(0.0, 0.0, 1280.0, 832.0);
    let notch = gap(frame, 32.0, rect(0.0, 0.0, 547.0, 32.0), rect(733.0, 0.0, 547.0, 32.0));
    Display { frame, menu: 34.0, notch, built_in: true }
}
fn plain() -> Display {
    Display { frame: rect(1280.0, -200.0, 1920.0, 1080.0), menu: 24.0, notch: None, built_in: false }
}
fn state(state: State) -> Event {
    Event::StateChanged { state }
}
fn job(step: Option<&str>, end: Option<JobEnd>) -> Event {
    let (name, title) = ("browser_task".into(), "Find the invoice".into());
    Event::Job { id: 7, name, title, step: step.map(Into::into), end }
}
fn capsule(events: &[Event]) -> Capsule {
    let mut c = Capsule::new();
    c.still = true;
    events.iter().for_each(|e| c.event(e, 0.0));
    c
}
fn reply(text: &str, is_final: bool) -> Event {
    Event::Transcript { role: Role::Alfred, text: text.into(), is_final }
}
fn press(c: &mut Capsule, key: Key, now: f64) -> Option<Event> {
    let (body, _) = c.step(now, &notched(), &measure);
    let at = c.keys(body).iter().find(|k| k.0 == key).unwrap().1.center();
    assert!(body.contains(at));
    c.press(at, body, now)
}
fn words(c: &mut Capsule, now: f64) -> String {
    let (body, _) = c.step(now, &notched(), &measure);
    let text = |p: Prim| if let Prim::Text { text, .. } = p { Some(text) } else { None };
    let look = c.paint(now, (body, true), Pos2::ZERO, &[0.0; 12], &measure);
    look.prims.into_iter().filter_map(text).collect::<Vec<_>>().join("|")
}

#[test]
fn the_notch_is_the_gap_in_the_menu_bar() {
    let d = notched();
    assert_eq!(d.notch, Some(rect(547.0, 0.0, 186.0, 32.0)));
    assert_eq!(gap(d.frame, 0.0, Rect::ZERO, Rect::ZERO), None);
    assert_eq!(gap(d.frame, 32.0, Rect::ZERO, Rect::ZERO), None, "an inset without the two areas");
    // on a display beside the main one
    let far = rect(-1512.0, 50.0, 1512.0, 982.0);
    let notch = gap(far, 38.0, rect(-1512.0, 50.0, 660.0, 38.0), rect(-660.0, 50.0, 660.0, 38.0));
    assert_eq!(notch, Some(rect(-852.0, 50.0, 192.0, 38.0)));
}

#[test]
fn it_goes_to_the_built_in_display() {
    let (notch, plain) = (notched(), plain());
    let old = Display { built_in: true, ..plain };
    assert_eq!(home(&[plain, notch]), Some(notch));
    assert_eq!(home(&[plain, old]), Some(old), "a built-in one without a notch");
    assert_eq!(home(&[plain]), Some(plain), "the lid is closed");
    assert_eq!(home(&[]), None);
}

#[test]
fn it_hangs_from_the_notch_or_lies_under_the_menu_bar() {
    let small = place(&notched(), vec2(42.0, 9.0));
    assert_eq!(small, rect(547.0, 32.0, 186.0, 9.0), "as wide as the notch");
    let wide = place(&notched(), vec2(400.0, 26.0));
    assert_eq!(wide, rect(440.0, 32.0, 400.0, 26.0), "below it, so no menu is covered");
    let pill = place(&plain(), vec2(42.0, 12.0));
    assert_eq!(pill, rect(2219.0, -173.0, 42.0, 12.0));
    let hidden_bar = Display { menu: 0.0, ..plain() };
    assert_eq!(place(&hidden_bar, vec2(42.0, 12.0)).min.y, -197.0);
}

#[test]
fn at_rest_nothing_wakes_it() {
    for s in [State::Idle, State::Sleeping, State::Offline, State::Muted] {
        let mut c = capsule(&[state(s)]);
        assert_eq!(c.step(9.0, &notched(), &measure).1, None, "{s:?}");
    }
    let mut c = capsule(&[state(State::Listening)]);
    let (body, next) = c.step(9.0, &notched(), &measure);
    assert!(body.height() > 9.0 && next.is_some_and(|s| s < 0.05), "the meter moves");
}

#[test]
fn it_widens_for_one_line_and_shrinks_again() {
    let reply =
        Event::Transcript { role: Role::Alfred, text: "It is\nunder Billing.".into(), is_final: true };
    let mut c = capsule(&[state(State::Idle), reply.clone()]);
    assert_eq!(words(&mut c, 1.0), "It is under Billing.");
    assert_eq!(words(&mut c, 6.0), "");
    c.event(&reply, 7.0);
    assert_eq!(words(&mut c, 7.1), "", "the same text once more");
    c.event(&Event::Toast { text: "x".repeat(300), level: Level::Info }, 8.0);
    let (body, _) = c.step(8.1, &notched(), &measure);
    assert_eq!(body.width(), 420.0);
    assert!(words(&mut c, 8.1).ends_with('…'));
    c.event(&Event::Interrupt, 8.2);
    assert_eq!(words(&mut c, 8.3), "");
    c.event(&Event::MicMuted { muted: true }, 9.0);
    assert_eq!(words(&mut c, 9.1), "Muted");
}

#[test]
fn it_grows_step_by_step() {
    let mut c = capsule(&[state(State::Idle)]);
    c.still = false;
    let (small, _) = c.step(1.0, &notched(), &measure);
    c.event(&Event::Toast { text: "Saved to the folder with the pictures".into(), level: Level::Info }, 1.0);
    let (half, next) = c.step(1.02, &notched(), &measure);
    assert!(half.width() > small.width() && next.is_some_and(|s| s < 0.02));
    (0..60).for_each(|i| {
        c.step(1.02 + f64::from(i) / 60.0, &notched(), &measure);
    });
    let (full, _) = c.step(2.1, &notched(), &measure);
    assert_eq!((full.width(), full.height()), ((37.0f32 * 7.2 + 45.0).round(), 26.0));
}

#[test]
fn the_pointer_opens_it_after_a_moment_and_closes_it_after_leaving() {
    let mut c = capsule(&[state(State::Idle)]);
    c.hover(true, ON, 1.0);
    let (_, next) = c.step(1.05, &notched(), &measure);
    assert!(!c.open && next.is_some_and(|s| (s - 0.1).abs() < 1e-6));
    c.step(1.2, &notched(), &measure);
    assert!(c.open);
    c.hover(false, Pos2::ZERO, 2.0);
    c.step(2.1, &notched(), &measure);
    assert!(c.open, "it may have slipped off");
    c.step(2.4, &notched(), &measure);
    assert!(!c.open);
    c.press(pos2(640.0, 36.0), place(&notched(), vec2(42.0, 9.0)), 3.0);
    assert!(c.open, "a click opens it at once");
    c.event(&Event::Marks { op: MarkOp::Through }, 4.0);
    assert!(!c.open && c.lets_through(4.5) && !c.lets_through(5.1));
}

#[test]
fn the_keys_stop_mute_and_open() {
    let mut c = capsule(&[state(State::Thinking), job(Some("Opening example.com"), None)]);
    c.hover(true, ON, 5.0);
    c.step(6.0, &notched(), &measure);
    let shown = words(&mut c, 6.0);
    assert!(shown.starts_with("Working|Find the invoice|Opening example.com|Stop|"), "{shown}");
    assert_eq!(press(&mut c, Key::Stop, 7.0), None);
    assert!(words(&mut c, 7.1).contains("Sure?"));
    assert_eq!(press(&mut c, Key::Stop, 7.1), None, "a double click is one press");
    assert_eq!(press(&mut c, Key::Stop, 12.0), None, "too late: it asks again");
    assert_eq!(press(&mut c, Key::Stop, 13.0), Some(Event::StopJob { id: 7 }));
    let shown = words(&mut c, 13.1);
    assert!(shown.contains("|Stopping after this step|Stop|"), "{shown}");
    assert_eq!(press(&mut c, Key::Stop, 14.0), None, "once is enough");

    c.event(&job(None, Some(JobEnd::Stopped)), 15.0);
    assert_eq!(press(&mut c, Key::Stop, 15.0), Some(Event::Interrupt), "he still thinks");
    c.event(&state(State::Idle), 15.0);
    assert_eq!(press(&mut c, Key::Stop, 15.1), Some(Event::Interrupt), "as in the window");
    assert_eq!(press(&mut c, Key::Mute, 15.2), Some(Event::SetMuted { muted: true }));
    c.event(&Event::SetMuted { muted: true }, 15.2);
    assert_eq!(press(&mut c, Key::Mute, 15.3), Some(Event::SetMuted { muted: false }));
    assert_eq!(press(&mut c, Key::Open, 15.4), Some(Event::ShowWindow));
    c.step(30.0, &notched(), &measure);
    assert!(!c.open, "it stays closed until the pointer was away");
}

#[test]
fn stop_works_while_the_mic_is_muted() {
    // Nobody says then whether he speaks.
    let mut c = capsule(&[state(State::Muted)]);
    c.open = true;
    c.hover(true, ON, 1.0);
    assert_eq!(press(&mut c, Key::Stop, 1.0), Some(Event::Interrupt));
    c.event(&job(Some("Opening example.com"), None), 2.0);
    press(&mut c, Key::Stop, 2.0);
    assert_eq!(press(&mut c, Key::Stop, 3.0), Some(Event::StopJob { id: 7 }));
    assert_eq!(press(&mut c, Key::Stop, 4.0), Some(Event::Interrupt), "the job stops already");
}

#[test]
fn the_question_goes_with_its_job() {
    let mut c = capsule(&[job(Some("Opening example.com"), None)]);
    c.open = true;
    c.hover(true, ON, 1.0);
    press(&mut c, Key::Stop, 1.0);
    c.event(&state(State::Speaking), 1.1);
    assert!(!words(&mut c, 1.1).contains("Sure?"), "Stop is for the reply now");
    c.event(&state(State::Idle), 1.2);
    assert!(words(&mut c, 1.2).contains("Sure?"));
    c.event(&job(None, Some(JobEnd::Done)), 1.3);
    c.event(&job(Some("Opening example.com"), None), 1.4);
    assert!(!words(&mut c, 1.4).contains("Sure?"));
}

#[test]
fn a_reply_that_was_cut_off_does_not_come_back() {
    let user = |is_final| Event::Transcript { role: Role::User, text: "Wait".into(), is_final };
    let starts = [state(State::Thinking), reply("It is", false), state(State::Speaking)];
    for (how, events, shown) in [
        ("complete", vec![reply("It is under", true), state(State::Idle)], "It is under"),
        ("stopped", vec![Event::Interrupt, state(State::Idle), reply("It is under", true)], ""),
        ("talked over", vec![state(State::Listening), user(false), reply("It is under", true)], ""),
        ("typed over", vec![reply("It is under", true), user(true)], ""),
        (
            "its text is late",
            vec![reply("It is", true), state(State::Idle), reply("It is under", true)],
            "It is under",
        ),
    ] {
        let mut c = capsule(&starts);
        events.iter().for_each(|e| c.event(e, 1.0));
        assert_eq!(words(&mut c, 1.1), shown, "{how}");
        starts.iter().for_each(|e| c.event(e, 7.0));
        c.event(&reply("Another one", true), 7.0);
        c.event(&state(State::Idle), 7.0);
        assert_eq!(words(&mut c, 7.1), "Another one", "after {how}");
    }
    // Muting is no interruption.
    let mut c = capsule(&starts);
    c.event(&state(State::Muted), 1.0);
    c.event(&reply("It is under", true), 4.0);
    assert_eq!(words(&mut c, 4.1), "It is under");
}

#[test]
fn the_same_words_in_a_new_turn_are_shown() {
    let user = Event::Transcript { role: Role::User, text: "Open Notes".into(), is_final: true };
    for new in [user, Event::ChatCleared, state(State::Thinking)] {
        let mut c = capsule(&[state(State::Idle), reply("Done.", true)]);
        c.event(&new, 7.0);
        c.event(&reply("Done.", true), 7.0);
        assert_eq!(words(&mut c, 7.1), "Done.", "{new:?}");
    }
}

#[test]
fn it_says_once_that_he_is_offline() {
    let link = |link, detail: &str| Event::LinkStatus { link, detail: detail.into(), retry_in_s: 0.0 };
    let mut c = capsule(&[state(State::Offline), link(Link::Offline, "Reconnecting.")]);
    assert_eq!(words(&mut c, 0.1), "Reconnecting.");
    c.event(&link(Link::Connecting, ""), 7.0);
    c.event(&link(Link::Offline, "Reconnecting."), 7.0);
    assert_eq!(words(&mut c, 7.1), "");
    c.event(&link(Link::Offline, "The API key was rejected."), 8.0);
    assert_eq!(words(&mut c, 8.1), "The API key was rejected.", "that is news");
    c.event(&link(Link::Online, ""), 20.0);
    c.event(&link(Link::Offline, "The API key was rejected."), 21.0);
    assert_eq!(words(&mut c, 21.1), "The API key was rejected.");
}

#[test]
fn it_does_not_open_where_his_own_click_left_the_pointer() {
    let mut c = capsule(&[state(State::Idle)]);
    let look = |c: &mut Capsule, on: bool, at: Pos2, now: f64| {
        c.hover(on, at, now);
        c.step(now, &notched(), &measure);
        c.open
    };
    look(&mut c, false, Pos2::ZERO, 0.5);
    c.event(&Event::Marks { op: MarkOp::Through }, 1.0);
    look(&mut c, false, Pos2::ZERO, 1.0);
    // The pointer is seen there only when that second is over.
    look(&mut c, true, ON, 2.1);
    assert!(!look(&mut c, true, ON, 5.0));
    look(&mut c, false, ON, 6.0); // it shrinks and widens under the pointer
    look(&mut c, true, ON, 7.0);
    assert!(!look(&mut c, true, ON, 8.0));
    look(&mut c, false, Pos2::ZERO, 9.0);
    look(&mut c, true, ON + vec2(1.0, 0.0), 10.0);
    assert!(look(&mut c, true, ON + vec2(1.0, 0.0), 10.2), "the user's own hand opens it");
}

#[test]
fn wide_letters_end_where_the_room_ends() {
    let wide = |text: &str, size: f32, _: bool| {
        text.chars().map(|c| if c > '\u{2e80}' { size } else { size * 0.6 }).sum::<f32>()
    };
    let long = "請求書は請求の下にあります".repeat(6);
    let mut c = capsule(&[Event::Toast { text: long.clone(), level: Level::Info }]);
    let check = |c: &mut Capsule, count: usize| {
        let (body, _) = c.step(1.0, &notched(), &wide);
        let mut seen = 0;
        for p in c.paint(1.0, (body, true), Pos2::ZERO, &[0.0; 12], &wide).prims {
            if let Prim::Text { at, text, .. } = p
                && text.starts_with('請')
            {
                assert!(text.ends_with('…') && text.chars().count() > 20, "{text}");
                assert!(at.x + wide(&text, 12.0, false) <= body.max.x - 10.0, "{text}");
                seen += 1;
            }
        }
        assert_eq!(seen, count);
    };
    check(&mut c, 1);
    let (name, step) = ("browser_task".into(), Some(long.clone()));
    c.event(&Event::Job { id: 7, name, title: long, step, end: None }, 1.0);
    c.open = true;
    c.hover(true, ON, 1.0);
    check(&mut c, 2);
}

#[test]
fn the_parts_of_a_divided_job_are_in_the_drop_down_above_the_keys() {
    let mut c = capsule(&[state(State::Idle), job(Some("2 of 4: Compare them"), None)]);
    c.open = true;
    c.hover(true, ON, 5.0);
    let (was, _) = c.step(6.0, &notched(), &measure);
    let parts = [("Find prices", Part::Ended(JobEnd::Done)), ("Read reviews", Part::Works)];
    c.event(&Event::JobParts { id: 7, parts: parts.map(|(t, p)| (t.to_owned(), p)).to_vec() }, 6.0);
    let (body, _) = c.step(7.0, &notched(), &measure);
    assert_eq!(body.height(), was.height() + 36.0);
    assert!(c.keys(body).iter().all(|k| body.contains_rect(k.1) && k.1.min.y > was.max.y - 36.0));
    let shown = words(&mut c, 7.0);
    assert!(shown.contains("Find the invoice|2 of 4: Compare them|Find prices|Read reviews|Stop"), "{shown}");
}

#[test]
fn in_a_game_it_stays_shut_in_the_corner() {
    let mut c = capsule(&[state(State::Idle)]);
    c.game = true;
    c.event(&Event::Toast { text: "a long line ".repeat(9), level: Level::Info }, 1.0);
    c.hover(true, ON, 1.0);
    for on in [notched(), plain()] {
        let (body, _) = c.step(3.0, &on, &measure);
        assert!(!c.open && on.frame.contains_rect(body), "{body:?}");
        assert!(body.max.x < on.frame.min.x + 0.3 * on.frame.width() && body.height() == 26.0);
    }
    c.game = false;
    assert_eq!(c.step(3.1, &notched(), &measure).0.center().x, 640.0);
}
