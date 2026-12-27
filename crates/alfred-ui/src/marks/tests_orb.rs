use alfred_core::bus::{Event, Role, State};
use alfred_core::job::{JobEnd, Part};
use alfred_core::marks::{Body, Mark, MarkOp};
use egui::{Pos2, Rect, Vec2, pos2, vec2};

use super::cards::Button;
use super::draw::Prim;
use super::jobs::Jobs;
use super::orb::{Companion, Look, radius};
use super::scene::{Scene, from_event};

const SCREEN: Rect = Rect::from_min_max(Pos2::ZERO, pos2(1710.0, 1112.0));
const LEVELS: [f32; 24] = [0.5; 24];

fn measure(text: &str, size: f32, _bold: bool) -> f32 {
    text.chars().count() as f32 * size * 0.6
}
fn said(role: Role, text: &str, is_final: bool) -> Event {
    Event::Transcript { role, text: text.into(), is_final }
}
fn state(state: State) -> Event {
    Event::StateChanged { state }
}
fn job(id: u64, name: &str, step: Option<&str>, end: Option<JobEnd>) -> Event {
    Event::Job { id, name: name.into(), title: String::new(), step: step.map(Into::into), end }
}
fn texts(prims: &[Prim]) -> String {
    let text = |p: &Prim| match p {
        Prim::Text { text, .. } => text.clone(),
        Prim::Clip { of, .. } => texts(of),
        _ => String::new(),
    };
    prims.iter().map(text).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("|")
}
/// A companion with a clock, looked at 30 times a second.
struct Rig {
    c: Companion,
    now: f64,
    pointer: Pos2,
}
impl Rig {
    fn new() -> Self {
        Self { c: Companion::default(), now: 100.0, pointer: pos2(600.0, 500.0) }
    }
    fn tell(&mut self, e: Event) {
        self.c.event(&e, self.now, &measure);
        self.run(0.0);
    }
    fn run(&mut self, secs: f64) -> Option<f64> {
        let end = self.now + secs;
        loop {
            let next = self.c.step(self.now, self.pointer, &[SCREEN], true);
            if self.now >= end {
                return next;
            }
            self.now = (self.now + 1.0 / 30.0).min(end);
        }
    }
    fn picture(&self) -> (Vec<Prim>, Rect) {
        let look = Look { levels: &LEVELS, voice: 0.5, hint: "hint", away: false, measure: &measure };
        self.c.paint(self.now, &look)
    }
    fn text(&self) -> String {
        texts(&self.picture().0)
    }
    fn up(&self) -> bool {
        self.c.is_up(self.now)
    }
}

#[test]
fn it_hides_when_idle_and_then_looks_at_nothing() {
    let mut r = Rig::new();
    assert_eq!((r.run(1.0), r.up()), (None, false));
    r.tell(state(State::Listening));
    assert!(r.up() && r.run(0.5).is_some());
    r.tell(state(State::Idle));
    r.run(1.0);
    assert!(r.up(), "it does not vanish at once");
    assert_eq!((r.run(1.0), r.up()), (None, false));
}

#[test]
fn it_never_shows_over_alfreds_own_window_or_when_it_is_off() {
    let mut r = Rig::new();
    r.c.event(&state(State::Thinking), r.now, &measure);
    assert_eq!((r.c.step(r.now, r.pointer, &[SCREEN], false), r.up()), (None, false));
    r.c.radius = radius("off");
    r.run(1.0);
    assert!(!r.up());
    r.tell(job(1, "web_search", None, None));
    r.run(1.0);
    assert!(r.up() && r.text() == "Searching|the web", "a pill needs no orb: {}", r.text());
    let sizes = ["small", "medium", "large", ""].map(|s| radius(s).unwrap());
    assert!(sizes[0] < sizes[1] && sizes[1] < sizes[2] && sizes[3] == sizes[1]);
}

#[test]
fn it_follows_and_turns_over_only_where_the_screen_ends() {
    let mut r = Rig::new();
    r.tell(state(State::Listening));
    r.tell(said(Role::User, "what is this", false));
    assert!(r.c.at.x > r.pointer.x && r.c.at.y > r.pointer.y && !r.c.left && !r.c.up);
    // (pointer, left, up): from the right edge back to the middle it keeps the side it has.
    for (x, y, left, up) in [
        (1600.0, 500.0, true, false),
        (900.0, 500.0, true, false),
        (100.0, 500.0, false, false),
        (900.0, 500.0, false, false),
        (900.0, 1100.0, false, true),
        (900.0, 500.0, false, true),
        (900.0, 20.0, false, false),
        (1705.0, 1108.0, true, true),
    ] {
        r.pointer = pos2(x, y);
        let before = r.c.at;
        r.run(1.0 / 30.0);
        assert!(r.c.at.distance(before) > 1.0, "it moves");
        r.run(1.5);
        assert_eq!((r.c.left, r.c.up), (left, up), "at {x} {y}");
        assert!(r.c.at.distance(r.pointer) < 45.0, "it arrives");
        let (_, rect) = r.picture();
        let all = rect.translate(r.c.at.to_vec2());
        assert!(SCREEN.expand(12.0).contains_rect(all), "{all:?} at {x} {y}");
        assert!(!r.c.bubble_box().unwrap().contains(r.pointer));
    }
}

#[test]
fn moving_changes_no_picture() {
    let mut r = Rig::new();
    r.c.still = true; // no blink, no ripple
    r.tell(state(State::Speaking));
    r.tell(said(Role::Alfred, "Hello.", false));
    let before = r.picture();
    r.pointer += vec2(200.0, 90.0);
    r.run(1.0);
    assert_eq!(before, r.picture());
}

#[test]
fn it_waits_for_a_slow_pointer_on_its_way_to_the_bubble() {
    let mut r = Rig::new();
    r.tell(state(State::Speaking));
    r.tell(said(Role::Alfred, &"a long reply ".repeat(20), false));
    r.run(1.0);
    let at = r.c.at;
    let bubble = r.c.bubble_box().unwrap();
    for _ in 0..60 {
        r.pointer += (bubble.center() - r.pointer).normalized() * 4.0; // 120 points a second
        r.run(1.0 / 30.0);
    }
    assert!(r.c.at.distance(at) < 1.0, "{:?} went to {:?}", at, r.c.at);
    assert!(r.c.bubble_box().unwrap().contains(r.pointer));
    r.tell(state(State::Idle));
    r.run(40.0);
    assert!(r.text().contains("a long reply"), "it stays while the pointer rests on it");
    r.pointer = pos2(200.0, 200.0);
    r.run(3.5);
    assert!(!r.up());
}

#[test]
fn words_then_dots_then_the_reply_in_time_with_the_voice() {
    let mut r = Rig::new();
    r.tell(state(State::Listening));
    r.tell(said(Role::User, "what time", false));
    r.run(0.3);
    r.tell(said(Role::User, "what time is it", false));
    assert!(r.text().starts_with("what time"), "not typed again: {}", r.text());
    r.run(0.3);
    assert_eq!(r.text(), "what time is it|hint");
    r.tell(said(Role::User, "what time is it?", true));
    r.tell(state(State::Thinking));
    r.run(0.2);
    assert!(r.text().is_empty() && r.c.bubble_box().unwrap().width() < 60.0, "three dots");
    r.tell(state(State::Speaking));
    let reply = "It is a quarter past nine in the evening.";
    r.tell(said(Role::Alfred, reply, false));
    r.run(1.0);
    let half = r.text().chars().count();
    assert!((14..=20).contains(&half), "{half} characters after one second");
    r.tell(said(Role::Alfred, reply, true));
    r.tell(state(State::Idle));
    r.run(0.5);
    assert_eq!(r.text().replace('|', " "), reply, "the rest comes at once when the voice has ended");
    r.run(1.0);
    assert!(r.up());
    r.run(4.0);
    assert!(!r.up());
    r.tell(said(Role::Alfred, reply, true));
    assert!(!r.up(), "the complete text opens nothing");
}

#[test]
fn a_long_reply_grows_line_by_line_and_then_scrolls() {
    let mut r = Rig::new();
    r.tell(state(State::Speaking));
    let reply: String = (1..=60).map(|i| format!("word{i:02} ")).collect();
    r.tell(said(Role::Alfred, reply.trim(), false));
    let mut last = 0.0;
    for _ in 0..20 {
        r.run(1.0);
        let tall = r.c.bubble_box().unwrap().height();
        assert!(tall >= last && tall < 145.0, "{tall}");
        last = tall;
    }
    r.tell(state(State::Idle));
    r.run(1.0);
    assert!(r.text().ends_with("word60") && !r.text().contains("word01"), "{}", r.text());
    // A new request takes its place, and Stop ends it.
    r.tell(said(Role::User, "stop", false));
    r.run(0.3);
    assert_eq!(r.text(), "stop|hint");
    r.tell(Event::Interrupt);
    r.run(0.3);
    assert!(r.c.bubble_box().is_none());
}

#[test]
fn stop_ends_the_reply_and_nothing_brings_it_back() {
    let mut r = Rig::new();
    r.tell(state(State::Speaking));
    let reply = "a long reply ".repeat(20);
    r.tell(said(Role::Alfred, reply.trim(), false));
    r.run(1.0);
    r.pointer = r.c.bubble_box().unwrap().center();
    r.run(0.05); // not even the pointer on it
    assert!(r.c.bubble_box().unwrap().expand(9.0).contains(r.pointer));
    r.tell(Event::Interrupt);
    r.run(0.02);
    r.tell(state(State::Idle));
    r.tell(said(Role::Alfred, reply.trim(), true));
    r.run(0.3);
    assert!(r.c.bubble_box().is_none(), "{}", r.text());
}

#[test]
fn words_never_stay_for_good() {
    let mut r = Rig::new();
    for off in [State::Muted, State::Sleeping, State::Offline] {
        r.tell(state(State::Listening));
        r.tell(said(Role::User, "send it to", false));
        r.tell(state(off));
        r.run(0.5);
        r.tell(said(Role::User, "send it to my", false)); // it was on its way
        assert!(r.c.bubble_box().is_none(), "{off:?}");
    }
    r.tell(state(State::Listening));
    for words in ["send", "send it", "send it"] {
        r.tell(said(Role::User, words, false));
        r.run(15.0);
        assert!(r.c.bubble_box().is_some(), "each one renews it");
    }
    r.run(6.0);
    assert!(r.c.bubble_box().is_none());
}

#[test]
fn a_job_that_fails_at_once_shows_a_cross() {
    let mut r = Rig::new();
    r.tell(job(1, "browser_task", None, None));
    r.tell(job(2, "browser_task", Some("Starting"), None));
    r.run(0.05);
    r.tell(job(2, "browser_task", Some("No tab is open."), Some(JobEnd::Failed)));
    r.tell(job(1, "browser_task", None, Some(JobEnd::Done)));
    r.run(0.5);
    assert_eq!(r.text(), "Working in|the browser");
    r.run(4.0);
    assert!(!r.up());
}

#[test]
fn a_pill_spins_and_then_shows_how_it_ended() {
    let mut r = Rig::new();
    r.tell(job(1, "calculate", None, None));
    r.run(0.1);
    r.tell(job(1, "calculate", None, Some(JobEnd::Done)));
    r.run(1.0);
    assert!(!r.up(), "too quick for a pill");

    r.tell(job(2, "web_search", None, None));
    r.run(1.0);
    let spinning = r.picture().0;
    assert_eq!(r.text(), "Searching|the web");
    r.run(0.2);
    assert_ne!(spinning, r.picture().0);
    r.tell(job(3, "market_sentry", None, None));
    r.run(1.0);
    assert!(r.text().contains("Using|market sentry") && r.text().contains("the web"), "{}", r.text());
    let mut looks = vec![];
    for end in [JobEnd::Done, JobEnd::Failed, JobEnd::Stopped, JobEnd::Asks] {
        let mut r = Rig::new();
        r.c.still = true;
        r.tell(job(4, "web_search", None, None));
        r.run(0.5);
        r.tell(job(4, "web_search", None, Some(end)));
        r.run(0.5);
        looks.push(r.picture().0);
        assert_eq!(r.text(), "Searching|the web");
        r.run(3.5);
        assert!(!r.up());
    }
    assert!((0..4).all(|i| (0..i).all(|j| looks[i] != looks[j])), "each end looks different");
}

#[test]
fn a_long_job_leaves_the_pointer_alone_until_it_ends() {
    let mut r = Rig::new();
    r.tell(state(State::Thinking)); // for as long as the session waits for the tool
    r.tell(job(1, "browser_task", None, None)); // the tool; its steps say more
    r.tell(job(2, "browser_task", Some("Starting"), None));
    r.run(1.0);
    assert_eq!(r.text(), "Working in|the browser");
    assert_eq!((r.run(5.0), r.up()), (None, false));
    r.tell(job(2, "browser_task", None, Some(JobEnd::Done)));
    r.tell(job(1, "browser_task", None, Some(JobEnd::Done)));
    r.run(0.3);
    assert_eq!(r.text(), "Working in|the browser");
    assert!(r.c.bubble_box().is_some(), "now he thinks about what to say");
}

#[test]
fn the_panel_shows_step_and_time_and_stop_names_the_job() {
    let mut jobs = Jobs::default();
    jobs.event(&job(1, "web_search", None, None), 0.0);
    assert!(jobs.place(SCREEN, &[]).is_none() && jobs.next(0.0).is_none(), "only jobs with steps");
    jobs.event(&job(7, "browser_task", Some("Starting"), None), 0.0);
    jobs.event(&job(8, "app_task", Some("Starting"), None), 0.0);
    jobs.event(&job(7, "browser_task", Some("Clicking Sign in"), None), 1.0);
    let at = jobs.place(SCREEN, &[]).unwrap();
    assert!(SCREEN.contains_rect(at) && at.min.x > SCREEN.center().x && at.min.y < 60.0);
    let shown = |jobs: &Jobs, now| texts(&jobs.paint(now, at, &measure));
    let all = "2 working|1:05|Browser job|Clicking Sign in|Stop|1:05|App job|Starting|Stop";
    assert_eq!(shown(&jobs, 65.0), all);
    // Beside what is pointed at, not over it.
    assert!(jobs.place(SCREEN, &[at]).unwrap().max.x < SCREEN.center().x);
    assert_eq!(jobs.press(at, at.min + vec2(40.0, 40.0), 65.0), None);
    let button = jobs.button(at, 60.0).unwrap();
    // Once is a slip, and so is a double click; the question goes away by itself.
    assert_eq!((jobs.press(at, button, 60.0), jobs.press(at, button, 60.1)), (None, None));
    assert!(shown(&jobs, 61.0).contains("Clicking Sign in|Sure?") && shown(&jobs, 64.5).contains("in|Stop"));
    assert_eq!(jobs.press(at, button, 65.0), None);
    assert_eq!(jobs.press(at, button, 65.5), Some(Event::StopJob { id: 7 }));
    assert_eq!(jobs.press(at, button, 65.9), None);
    assert!(shown(&jobs, 66.0).starts_with("2 working|1:06|Browser job|Stopping after this step|1:06|App"));
    jobs.event(&job(7, "browser_task", Some("Stopped after 2 steps."), Some(JobEnd::Stopped)), 70.0);
    assert!(shown(&jobs, 72.0).starts_with("1 working|1:10|Browser job|Stopped|1:12"), "the clock stands");
    jobs.event(&job(8, "app_task", None, Some(JobEnd::Done)), 70.0);
    assert!(jobs.next(71.0).is_some_and(|s| s > 1.5), "nothing turns any more");
    assert_eq!((jobs.next(74.0), jobs.place(SCREEN, &[]).is_none()), (None, true));
}

#[test]
fn a_divided_job_shows_its_parts_and_they_make_room_for_themselves() {
    let mut jobs = Jobs::default();
    jobs.event(&job(7, "delegate_task", Some("2 of 4: Compare them"), None), 0.0);
    jobs.event(&job(8, "app_task", Some("Starting"), None), 0.0);
    let was = jobs.place(SCREEN, &[]).unwrap();
    let parts =
        [("Find prices", Part::Ended(JobEnd::Done)), ("Read reviews", Part::Works), ("Pick", Part::Waits)];
    let parts = parts.map(|(t, p)| (t.to_owned(), p)).to_vec();
    jobs.event(&Event::JobParts { id: 7, parts }, 1.0);
    let at = jobs.place(SCREEN, &[]).unwrap();
    assert!(at.height() > was.height() + 45.0 && at.min == was.min);
    let shown = texts(&jobs.paint(2.0, at, &measure));
    let all = "2 working|0:02|Task|2 of 4: Compare them|Stop|Find prices|Read reviews|Pick|0:02|App job|Starting|Stop";
    assert_eq!(shown, all);
    let model = "gemini-3.5-flash-lite";
    jobs.event(&Event::JobModel { id: 7, model: model.into() }, 1.0);
    let taller = jobs.place(SCREEN, &[]).unwrap();
    assert_eq!(taller.height(), at.height() + 18.0);
    let told = format!("Stop|Model: {model}|Find prices");
    assert_eq!(texts(&jobs.paint(2.0, taller, &measure)), all.replace("Stop|Find prices", &told));
    let button = jobs.button(at, 2.0).unwrap();
    assert_eq!(
        (jobs.press(at, button, 2.0), jobs.press(at, button, 3.0)),
        (None, Some(Event::StopJob { id: 7 }))
    );
    // over: nothing turns any more, also in a part that was cut off
    jobs.event(&job(7, "delegate_task", Some("Stopped."), Some(JobEnd::Stopped)), 4.0);
    jobs.event(&job(8, "app_task", None, Some(JobEnd::Done)), 4.0);
    assert!(jobs.next(4.5).is_some_and(|s| s > 1.0));
}

#[test]
fn what_a_job_answered_can_be_opened_for_a_while() {
    let mut jobs = Jobs::default();
    let event = |step: &str, end| Event::Job {
        id: 7,
        name: "browser_task".into(),
        title: "Find the invoice".into(),
        step: Some(step.into()),
        end,
    };
    jobs.event(&event("Starting", None), 0.0);
    let text = "It is under Billing.\nThe total is 12.";
    jobs.event(&event(text, Some(JobEnd::Done)), 10.0);
    jobs.next(20.0);
    let at = jobs.place(SCREEN, &[]).unwrap();
    let shown = texts(&jobs.paint(20.0, at, &measure));
    assert!(shown.starts_with("0:10|Find the invoice|It is under Billing. The") && shown.ends_with("Open"));
    let button = jobs.button(at, 20.0).unwrap();
    let open = Event::ShowContent { title: "Find the invoice".into(), text: text.into() };
    assert_eq!((jobs.press(at, button, 20.0), jobs.next(20.5)), (Some(open), None));
}

/// The place of the one card, and of the panel once a job runs.
fn card_and_panel(large: bool) -> (Scene, Rect, Rect) {
    let mut s = Scene::default();
    s.screens = vec![SCREEN];
    let mark = Mark::Board { title: "T".into(), body: Body::Points(vec!["one".into()]), beside: None };
    s.apply(MarkOp::Put { id: "card/a".into(), mark, secs: 100.0 }, 0.0, Pos2::ZERO);
    s.arrange(0.0, Pos2::ZERO, &measure);
    if large {
        let was = s.frames(1.0, &measure)[0].rect;
        s.press("card/a", was.min + vec2(20.0, 9.0), 1.0, &measure); // its bar
        s.drag(pos2(32.0, 51.0), 1.0);
        s.release();
        let now = s.frames(1.0, &measure)[0].rect;
        s.press("card/a", now.max - vec2(3.0, 3.0), 1.0, &measure); // its grip
        s.drag(pos2(1690.0, 1080.0), 1.0);
        s.release();
    }
    let mut jobs = Jobs::default();
    jobs.event(&job(7, "browser_task", Some("Starting"), None), 2.0);
    let was = s.frames(2.0, &measure)[0].rect;
    let panel = jobs.settle(&mut s, SCREEN, 2.0).unwrap();
    assert_eq!(jobs.settle(&mut s, SCREEN, 3.0), Some(panel), "it stays there");
    (s, was, panel)
}

#[test]
fn a_card_that_is_up_makes_room_for_the_panel() {
    let (s, was, panel) = card_and_panel(false);
    let card = s.frames(3.0, &measure)[0].rect;
    assert!(was.intersects(panel) && !card.intersects(panel), "{was:?} {card:?} {panel:?}");
    // One as large as the screen has nowhere to go: it stays, and its buttons are free.
    let (s, was, panel) = card_and_panel(true);
    assert_eq!(s.frames(3.0, &measure)[0].rect, was);
    let close = s.button("card/a", Button::Close, 3.0, &measure).unwrap();
    assert!(was.intersects(panel) && !panel.contains(close) && panel.max.x < SCREEN.center().x);
}

/// With the orb on, the words show beside it and not at the bottom too.
#[test]
fn nothing_new_opens_the_other_bubble() {
    let words = said(Role::User, "hello", false);
    assert_eq!(from_event(words.clone(), false, false), None);
    assert!(matches!(from_event(words, false, true), Some(MarkOp::Put { .. })));
}

#[test]
fn the_orb_keeps_off_the_box_to_type_in() {
    // Beside the pointer as box_at() puts it: below, and at the very bottom above.
    for (y, top) in [
        (20.0, 32.0),
        (60.0, 72.0),
        (100.0, 112.0),
        (200.0, 212.0),
        (500.0, 512.0),
        (1000.0, 1012.0),
        (1100.0, 1052.0),
    ] {
        for x in [100.0, 800.0, 1690.0] {
            let mut c = Companion::default();
            c.event(&state(State::Listening), 0.0, &measure);
            let (pointer, size) = (pos2(x, y), vec2(360.0, 36.0));
            let typing = Rect::from_min_size(pos2(x.min(SCREEN.max.x - size.x), top), size);
            c.step(0.0, pointer, &[SCREEN], true);
            c.avoid = Some(typing);
            c.event(&said(Role::User, "what is this", false), 0.1, &measure);
            for i in 0..90 {
                c.step(0.1 + f64::from(i) / 60.0, pointer, &[SCREEN], true);
            }
            let orb = Rect::from_center_size(c.at, Vec2::splat(2.0 * c.radius.unwrap()));
            let bubble = c.bubble_box().unwrap();
            assert!(!orb.intersects(typing) && !bubble.intersects(typing), "{x} {y}: {orb:?} {bubble:?}");
            assert!(SCREEN.expand(12.0).contains_rect(orb.union(bubble)), "{x} {y}: {orb:?} {bubble:?}");
            c.avoid = None; // the box is closed
            for i in 0..90 {
                c.step(2.0 + f64::from(i) / 60.0, pointer, &[SCREEN], true);
            }
            assert!(c.at.distance(pointer) < 45.0, "{x} {y}: it comes back");
        }
    }
}
