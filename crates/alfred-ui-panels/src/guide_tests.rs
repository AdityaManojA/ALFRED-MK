use super::*;
use crate::stage::{NEW_KEY, Stage};
use alfred_core::platform::Perm;
use egui::{Event as Input, Key};

const SETUP: usize = 7;
const PERMISSIONS: usize = 8;
const MEMORY: usize = 9;
const GUIDE: usize = 10;

fn publish(s: &mut Stage, event: Event) {
    s.bed.core.bus.publish(event);
    s.settle();
}
fn press(s: &mut Stage, label: &str) {
    s.press(label);
    s.settle();
}
fn saved(s: &Stage) -> Option<f64> {
    s.bed.core.config.num(STEP)
}

#[test]
fn a_first_start_goes_from_the_key_to_the_questions() {
    let mut s = Stage::all();
    publish(&mut s, Event::NeedsSetup { reason: "missing_key".into() });
    assert!(s.overlays[SETUP].visible() && !s.overlays[GUIDE].visible(), "the key comes first");
    s.frame(vec![Input::Paste(NEW_KEY.into())]);
    s.key(Key::Enter);
    s.settle();
    assert!(s.overlays[GUIDE].visible() && s.sees("Step 1 of 4"));
    assert!(!s.overlays[MEMORY].visible(), "one offer is enough");

    s.press_focus("Your name");
    s.frame(vec![Input::Text(" Bruce ".into())]);
    press(&mut s, "Next");
    assert_eq!((s.bed.core.config.user_name(), saved(&s)), ("Bruce".into(), Some(1.0)));

    press(&mut s, "Show permissions");
    assert!(s.overlays[PERMISSIONS].visible() && !s.overlays[GUIDE].visible());
    s.escape();
    s.settle();
    assert!(s.overlays[GUIDE].visible() && !s.overlays[PERMISSIONS].visible());

    press(&mut s, "Next");
    press(&mut s, SAMPLES[0]);
    let asked = Event::UserText { text: SAMPLES[0].into(), source: "ui".into() };
    assert_eq!(s.bed.seen(EventKind::UserText), [asked]);
    press(&mut s, "Next");
    press(&mut s, "Get to know me");
    assert_eq!(s.bed.session.said.lock()[0].tag, "FIRST_CONVERSATION");
    assert!(!s.overlays[GUIDE].visible() && saved(&s) == Some(-1.0) && s.grey);
}

#[test]
fn it_goes_on_where_a_restart_ended_it_and_never_comes_back_by_itself() {
    let mut s = Stage::all();
    s.bed.core.config.set(STEP, 1.into()).unwrap();
    *s.bed.platform.grants.lock() = vec![(Perm::Screen, Grant::Denied)];
    s.settle();
    assert!(s.sees("Step 2 of 4"));
    assert!(s.sees("Not allowed yet: Screen Recording. Each one is explained in the list."));
    *s.bed.platform.grants.lock() = vec![(Perm::Screen, Grant::Granted)];
    s.bed.time.advance(EVERY_S);
    s.settle();
    assert!(s.sees("All that Alfred needs is allowed."));
    s.escape();
    s.settle();
    publish(&mut s, Event::NeedsSetup { reason: "missing_key".into() });
    s.escape();
    s.settle();
    assert!(!s.overlays[GUIDE].visible() && saved(&s) == Some(-1.0));
    publish(&mut s, Event::OpenGuide);
    assert!(s.overlays[GUIDE].visible() && s.sees("Step 1 of 4"));
}

#[test]
fn an_offline_try_leads_to_the_key() {
    let mut s = Stage::all();
    *s.bed.session.now.lock() = State::Offline;
    s.bed.core.config.set(STEP, 2.into()).unwrap();
    s.settle();
    press(&mut s, "Enter a key");
    assert!(s.overlays[SETUP].visible());
}
