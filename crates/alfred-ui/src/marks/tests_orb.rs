use alfred_core::bus::{Event, Role, State};
use alfred_core::job::JobEnd;
use alfred_core::marks::MarkOp;
use egui::{Pos2, Rect, pos2, vec2};

use super::draw::Prim;
use super::jobs::Jobs;
use super::orb::{Companion, Look, radius};
use super::scene::from_event;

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
    Event::Job { id, name: name.into(), step: step.map(Into::into), end }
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
    assert_eq!(shown(&jobs, 65.0), "Browser job|1:05|Clicking Sign in|Stop|App job|1:05|Starting|Stop");
    // Beside what is pointed at, not over it.
    assert!(jobs.place(SCREEN, &[at]).unwrap().max.x < SCREEN.center().x);
    assert_eq!(jobs.press(at, at.min + vec2(40.0, 15.0)), None);
    let button = jobs.button(at).unwrap();
    assert_eq!((jobs.press(at, button), jobs.press(at, button)), (Some(7), None));
    assert!(shown(&jobs, 66.0).starts_with("Browser job|1:06|Stopping after this step|App job"));
    jobs.event(&job(7, "browser_task", None, Some(JobEnd::Stopped)), 70.0);
    assert!(shown(&jobs, 72.0).starts_with("Browser job|1:10|Stopped|App job"), "the clock stands");
    jobs.event(&job(8, "app_task", None, Some(JobEnd::Done)), 70.0);
    assert!(jobs.next(71.0).is_some_and(|s| s > 1.5), "nothing turns any more");
    assert_eq!((jobs.next(74.0), jobs.place(SCREEN, &[]).is_none()), (None, true));
}

/// With the orb on, the words show beside it and not at the bottom too.
#[test]
fn nothing_new_opens_the_other_bubble() {
    let words = said(Role::User, "hello", false);
    assert_eq!(from_event(words.clone(), false, false), None);
    assert!(matches!(from_event(words, false, true), Some(MarkOp::Put { .. })));
}
