use super::*;
use crate::permissions::EVERY_S;
use crate::stage::{NEW_KEY, Stage};
use alfred_core::bus::State;
use alfred_core::platform::Perm;
use egui::Event as Input;

const SETUP: usize = 7;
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

/// From the first step past the folders and the key.
fn to_the_permissions(s: &mut Stage) {
    press(s, "Continue");
    press(s, "Skip this step");
    press(s, "Skip this step");
}

#[test]
fn a_first_start_asks_for_everything() {
    let mut s = Stage::all();
    *s.bed.platform.grants.lock() = vec![(Perm::Screen, Grant::Granted), (Perm::Camera, Grant::NotAsked)];
    publish(&mut s, Event::NeedsSetup { reason: "missing_key".into() });
    assert!(s.overlays[GUIDE].visible() && s.sees("Step 1 of 6"));
    assert!(!s.overlays[SETUP].visible(), "the guide asks for the key itself");

    s.press_focus("Your name");
    s.frame(vec![Input::Text(" Bruce ".into())]);
    press(&mut s, "Continue");
    assert_eq!((s.bed.core.config.user_name(), saved(&s)), ("Bruce".into(), Some(1.0)));

    assert!(s.sees("Your folders") && s.disabled("Continue"));
    press(&mut s, "Skip this step");
    assert!(s.sees("Your key") && s.disabled("Continue"));
    s.press_focus("Gemini API key");
    s.frame(vec![Input::Paste(NEW_KEY.into())]);
    *s.bed.llm.key.lock() = Some(alfred_core::services::KeyCheck::Works);
    press(&mut s, "Check");
    assert!(s.sees("This key works. It is saved.") && s.sees("Set"));
    assert!(!s.overlays[MEMORY].visible(), "one offer is enough");
    press(&mut s, "Continue");

    press(&mut s, "Ask: Camera");
    assert_eq!(s.bed.platform.called(), ["ask_permission Camera"]);
    press(&mut s, "Continue");
    let skipped = s.bed.core.config.get("setup_skipped");
    assert_eq!(skipped, serde_json::json!(["folders", "Camera"]), "what was passed by is known");
    press(&mut s, SAMPLES[0]);
    let asked = Event::UserText { text: SAMPLES[0].into(), source: "ui".into() };
    assert_eq!(s.bed.seen(EventKind::UserText), [asked]);
    press(&mut s, "Continue");
    press(&mut s, "Get to know me");
    assert_eq!(s.bed.session.said.lock()[0].tag, "FIRST_CONVERSATION");
    assert!(s.sees(BEGIN) && saved(&s) == Some(-1.0) && s.grey && !s.ever_saw(NEW_KEY));
    s.bed.time.advance(CHEER_S);
    s.settle();
    assert!(!s.overlays[GUIDE].visible());
}

#[test]
fn what_is_set_already_can_be_passed_and_a_pasted_key_is_not_lost() {
    let mut s = Stage::all();
    let core = s.bed.core.clone();
    core.config.set("gemini_api_key", crate::stage::OLD_KEY.into()).unwrap();
    core.config.update(core.guard.create_notes(core.paths.user_home()).unwrap()).unwrap();
    core.config.set(STEP, FOLDERS.into()).unwrap();
    s.settle();
    assert!(s.sees("Found") && !s.sees("Skip this step"));
    press(&mut s, "Continue");
    assert!(s.sees("Set") && !s.sees("Skip this step") && !s.disabled("Continue"));
    s.press_focus("Gemini API key");
    s.frame(vec![Input::Paste(NEW_KEY.into())]);
    press(&mut s, "Continue");
    assert!(core.config.api_key() == NEW_KEY && s.sees("Key saved."));
    press(&mut s, "Continue");
    assert!(s.sees("What Alfred may do") && core.config.get("setup_skipped").is_null());
    assert!(!s.ever_saw(NEW_KEY) && !s.ever_saw(crate::stage::OLD_KEY));
}

#[test]
fn a_refused_key_never_replaces_the_one_that_works() {
    let mut s = Stage::all();
    let core = s.bed.core.clone();
    core.config.set("gemini_api_key", crate::stage::OLD_KEY.into()).unwrap();
    core.config.set(STEP, KEY.into()).unwrap();
    s.settle();
    *s.bed.llm.key.lock() = Some(alfred_core::services::KeyCheck::Wrong);
    s.press_focus("Gemini API key");
    s.frame(vec![Input::Paste(NEW_KEY.into())]);
    press(&mut s, "Check");
    press(&mut s, "Continue");
    assert!(s.sees("What Alfred may do") && core.config.api_key() == crate::stage::OLD_KEY);
    assert!(s.bed.seen(EventKind::ApiKeySaved).is_empty());

    // Another text is another key.
    press(&mut s, "Back");
    s.press_focus("Gemini API key");
    s.frame(vec![Input::Paste("a-mistyped-key".into())]);
    press(&mut s, "Check");
    s.press_focus("Gemini API key");
    s.erase();
    s.frame(vec![Input::Paste(NEW_KEY.into())]);
    press(&mut s, "Continue");
    assert!(core.config.api_key() == NEW_KEY && s.sees("Key saved."));
}

#[test]
fn a_folder_set_in_settings_counts_when_the_guide_comes_back() {
    let mut s = Stage::all();
    let core = s.bed.core.clone();
    core.config.set(STEP, FOLDERS.into()).unwrap();
    s.settle();
    assert!(s.disabled("Continue"));
    publish(&mut s, Event::OpenSettingsPage { page: "Data".into() });
    assert!(!s.overlays[GUIDE].visible());
    core.config.update(core.guard.create_notes(core.paths.user_home()).unwrap()).unwrap();
    s.escape();
    s.settle();
    assert!(s.overlays[GUIDE].visible() && !s.disabled("Continue") && !s.sees("Not chosen yet."));

    // A chosen folder that is gone is named, although another one stands in for it.
    let work = core.guard.areas()[0].path.with_file_name("Work");
    std::fs::create_dir(&work).unwrap();
    core.config.set("notes_projects", work.to_string_lossy().into()).unwrap();
    std::fs::remove_dir(&work).unwrap();
    publish(&mut s, Event::OpenSettingsPage { page: "Data".into() });
    assert!(s.sees(crate::folders::REPLACED));
    s.escape();
    s.settle();
    assert!(s.disabled("Continue") && s.sees(crate::folders::REPLACED));
}

#[test]
fn the_permissions_step_has_a_row_for_every_permission() {
    let mut s = Stage::all();
    *s.bed.platform.grants.lock() = Perm::ALL.map(|p| (p, Grant::Denied)).into();
    s.bed.core.config.set(STEP, ALLOW.into()).unwrap();
    s.settle();
    for which in Perm::ALL {
        for button in ["Repair", "Open Settings"] {
            s.rect(&format!("{button}: {}", which.label()));
        }
    }
    const NOTICE: usize = 4;
    assert!(!s.overlays[NOTICE].visible(), "asked once, not twice");
    s.escape();
    s.settle();
    assert!(s.overlays[NOTICE].visible());
}

#[test]
fn it_goes_on_where_a_restart_ended_it_and_never_comes_back_by_itself() {
    let mut s = Stage::all();
    s.bed.core.config.set(STEP, ALLOW.into()).unwrap();
    *s.bed.platform.grants.lock() = vec![(Perm::Screen, Grant::Denied)];
    s.settle();
    assert!(s.sees("Step 4 of 6"));
    assert!(s.sees("Not allowed yet: Screen Recording. Each one is explained in the list."));
    *s.bed.platform.grants.lock() = vec![(Perm::Screen, Grant::Granted)];
    s.bed.time.advance(EVERY_S);
    s.settle();
    *s.bed.platform.grants.lock() = vec![(Perm::Screen, Grant::Granted), (Perm::Browser, Grant::Unknown)];
    s.bed.time.advance(EVERY_S);
    s.settle();
    let closed = format!("Cannot be checked while that app is closed: {}.", Perm::Browser.label());
    assert!(s.sees(&closed) && !s.sees("All that Alfred needs is allowed."));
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
    assert!(s.overlays[GUIDE].visible() && s.sees("Step 1 of 6"));
}

#[test]
fn an_offline_try_leads_to_the_key() {
    let mut s = Stage::all();
    *s.bed.session.now.lock() = State::Offline;
    s.bed.core.config.set(STEP, TRY_IT.into()).unwrap();
    s.settle();
    // The session shows the words of an offline user too, but nobody hears them.
    press(&mut s, SAMPLES[0]);
    publish(&mut s, Event::Transcript { role: Role::User, text: SAMPLES[0].into(), is_final: true });
    assert!(s.disabled("Continue") && !s.ever_saw(HEARD));
    press(&mut s, "Enter a key");
    assert!(s.sees("Your key") && !s.overlays[SETUP].visible());
}

#[test]
fn a_question_from_the_phone_is_no_practice() {
    let line = |text: &str| Event::Transcript { role: Role::User, text: text.into(), is_final: true };
    let mut s = Stage::all();
    s.bed.core.config.set(STEP, TRY_IT.into()).unwrap();
    s.settle();
    publish(&mut s, Event::UserText { text: "lights off".into(), source: "phone".into() });
    publish(&mut s, line("lights off"));
    assert!(s.disabled("Continue") && !s.ever_saw(HEARD));
    publish(&mut s, line("lights off"));
    assert!(!s.disabled("Continue") && s.sees(HEARD), "said here");
}

#[test]
fn a_step_left_in_a_hurry_still_gets_its_word() {
    let mut s = Stage::all();
    s.bed.core.config.set("user_name", "Bruce".into()).unwrap();
    publish(&mut s, Event::OpenGuide);
    to_the_permissions(&mut s);
    s.bed.time.advance(1.0);
    s.settle();
    assert!(s.sees("Good to meet you, Bruce.") && !s.sees(ALLOWED));
    press(&mut s, "Continue");
    assert!(s.sees("Step 5 of 6") && s.sees(ALLOWED) && !s.sees("Good to meet you, Bruce."));
    press(&mut s, SAMPLES[0]);
    press(&mut s, "Continue");
    assert!(s.sees("Step 6 of 6") && s.sees(HEARD));
    s.bed.time.advance(CHEER_S);
    s.settle();
    press(&mut s, "Back");
    press(&mut s, "Continue");
    assert!(!s.sees(HEARD), "said once");
}

#[test]
fn a_long_sleep_is_not_offline() {
    let mut s = Stage::all();
    *s.bed.session.now.lock() = State::Offline;
    *s.bed.session.parked.lock() = true;
    s.bed.core.config.set(STEP, TRY_IT.into()).unwrap();
    s.settle();
    assert!(s.sees(TRY) && !s.sees("Enter a key"));
    s.bed.time.advance(PATIENCE_S);
    s.settle();
    press(&mut s, "Continue anyway");
    press(&mut s, "Get to know me");
    assert_eq!(*s.bed.session.actions.lock(), ["wake first conversation"]);
    assert_eq!(s.bed.session.said.lock()[0].tag, "FIRST_CONVERSATION");
}

#[test]
fn a_system_without_permissions_does_not_say_that_all_is_allowed() {
    let mut s = Stage::all();
    s.bed.core.config.set(STEP, ALLOW.into()).unwrap();
    s.settle();
    assert_eq!(s.drawn.iter().filter(|t| *t == crate::permissions::NO_ROWS).count(), 1, "{:?}", s.drawn);
    assert!(!s.sees("All that Alfred needs is allowed.") && !s.disabled("Continue"));
    assert_eq!(s.sees(RESTART), cfg!(target_os = "macos"));
}

#[test]
fn in_the_background_the_permissions_are_not_tested_again() {
    for on_guide in [true, false] {
        let mut s = Stage::all();
        *s.bed.platform.grants.lock() = vec![(Perm::Screen, Grant::Denied)];
        if on_guide {
            s.bed.core.config.set(STEP, ALLOW.into()).unwrap();
        } else {
            publish(&mut s, Event::OpenPermissions { row: None });
        }
        s.settle();
        s.leave();
        *s.bed.platform.grants.lock() = vec![(Perm::Screen, Grant::Granted)];
        s.bed.time.advance(10.0 * EVERY_S);
        s.settle();
        let good = if on_guide { "All that Alfred needs is allowed." } else { "Working." };
        assert!(!s.sees(good) && s.repaint.as_secs() > 3600, "guide: {on_guide}");
        s.leave_and_return();
        s.settle();
        assert!(s.sees(good), "guide: {on_guide}");
    }
}

#[test]
fn continue_waits_for_the_permissions_and_then_offers_a_way_past() {
    let mut s = Stage::all();
    let set = |s: &Stage, grants: &[(Perm, Grant)]| *s.bed.platform.grants.lock() = grants.to_vec();
    set(&s, &[(Perm::Screen, Grant::NotAsked), (Perm::Camera, Grant::Denied)]);
    s.bed.core.config.set(STEP, ALLOW.into()).unwrap();
    s.settle();
    assert!(s.disabled("Continue") && !s.sees("Continue anyway"));
    s.click("Continue");
    assert!(s.sees("Step 4 of 6"), "grey means it does nothing");
    s.bed.time.advance(PATIENCE_S - 1.0);
    s.settle();
    assert!(!s.sees("Continue anyway") && s.repaint.as_secs_f64() <= 1.0, "it comes by itself");
    s.bed.time.advance(1.0);
    s.settle();
    assert!(s.disabled("Continue") && s.sees("Continue anyway"));

    // The camera can wait, and what cannot be checked holds nobody up.
    set(
        &s,
        &[(Perm::Screen, Grant::Granted), (Perm::Camera, Grant::Denied), (Perm::Browser, Grant::Unknown)],
    );
    s.bed.time.advance(EVERY_S);
    s.settle();
    assert!(!s.disabled("Continue") && !s.sees("Continue anyway") && s.sees(ALLOWED) && s.grey);
    s.bed.time.advance(CHEER_S);
    s.settle();
    assert!(!s.sees(ALLOWED), "said once");
    s.bed.time.advance(EVERY_S);
    s.settle();
    assert!(!s.sees(ALLOWED));

    set(&s, &[(Perm::Screen, Grant::Denied)]);
    s.bed.time.advance(EVERY_S);
    s.settle();
    press(&mut s, "Continue anyway");
    assert!(s.sees("Step 5 of 6") && !s.ever_saw(HEARD), "nothing was finished, so nothing is said");
}

#[test]
fn the_try_step_waits_until_the_user_was_heard() {
    let say = |role, is_final| Event::Transcript { role, text: "hello".into(), is_final };
    let mut s = Stage::all();
    s.bed.core.config.set(STEP, TRY_IT.into()).unwrap();
    s.settle();
    for not_yet in [say(Role::User, false), say(Role::Alfred, true)] {
        publish(&mut s, not_yet);
        assert!(s.disabled("Continue"));
    }
    publish(&mut s, say(Role::User, true));
    assert!(!s.disabled("Continue") && s.sees(HEARD));
    press(&mut s, "Continue");
    assert!(s.sees("Step 6 of 6") && !s.disabled("Finish"));
    // A new run of the guide starts from nothing.
    publish(&mut s, Event::OpenGuide);
    to_the_permissions(&mut s);
    press(&mut s, "Continue");
    assert!(s.sees("Step 5 of 6") && s.disabled("Continue"));
}

#[test]
fn he_answers_a_finished_step_and_says_goodbye_at_the_end() {
    let mut s = Stage::all();
    s.bed.core.config.set("user_name", "Bruce".into()).unwrap();
    publish(&mut s, Event::OpenGuide);
    to_the_permissions(&mut s);
    assert!(s.sees("Good to meet you, Bruce."));
    assert!(s.sees("Step 4 of 6") && !s.sees(ALLOWED), "one word at a time");
    assert!(s.repaint.as_secs_f64() < 0.05, "the tick draws itself");
    s.bed.time.advance(1.0);
    s.settle();
    assert!(s.repaint.as_secs_f64() > 0.5, "then it is still");
    s.bed.time.advance(CHEER_S);
    s.settle();
    assert!(!s.sees("Good to meet you, Bruce.") && s.sees(ALLOWED));

    publish(&mut s, Event::OpenGuide);
    to_the_permissions(&mut s);
    press(&mut s, "Continue");
    s.bed.time.advance(PATIENCE_S);
    s.settle();
    press(&mut s, "Continue anyway");
    press(&mut s, "Finish");
    assert_eq!(saved(&s), Some(-1.0), "over, whatever happens now");
    assert!(s.overlays[GUIDE].visible() && s.sees(FAREWELL) && !s.sees("Step 6 of 6") && s.grey);
    s.bed.time.advance(CHEER_S);
    s.settle();
    assert!(!s.overlays[GUIDE].visible());
    s.bed.time.advance(30.0); // the toast
    s.settle();
    assert!(s.repaint.as_secs() > 3600, "nothing is drawn any more");
}

#[test]
fn the_drawings_stand_still_for_who_wants_no_motion_and_behind_other_apps() {
    let mut s = Stage::all();
    s.bed.core.config.set(STEP, TRY_IT.into()).unwrap();
    s.settle();
    let about = "Drawing: the pointer draws a ring around a word, and a box for your question opens.";
    assert_eq!(s.nodes.iter().any(|n| n.label == about), cfg!(target_os = "macos"));
    if cfg!(target_os = "macos") {
        assert!(s.repaint.as_secs_f64() < 0.05 && s.grey);
        s.leave();
        s.frame(vec![]);
        assert!(s.repaint.as_secs_f64() > 1.0 && s.sees("What is this?"));
        s.leave_and_return();
        s.frame(vec![]);
        assert!(s.repaint.as_secs_f64() < 0.05);
        s.bed.time.advance(crate::guide_art::LESSON_S);
        s.settle();
        assert!(s.repaint.as_secs() > 3600 && s.sees("What is this?"), "it does not go on for ever");
        press(&mut s, "Back");
        press(&mut s, "Continue");
        assert!(s.repaint.as_secs_f64() < 0.05, "coming back shows it again");
        s.bed.time.advance(CHEER_S);
        publish(&mut s, Event::UserText { text: "x".into(), source: "ui".into() });
        s.bed.time.advance(1.0); // the tick
        s.settle();
        assert!(s.sees(HEARD) && s.repaint.as_secs_f64() > 1.0, "who has tried it needs no lesson");
        publish(&mut s, Event::OpenGuide);
        to_the_permissions(&mut s);
        press(&mut s, "Continue");
        s.bed.time.advance(CHEER_S);
        s.settle();
    }
    *s.bed.platform.still.lock() = true;
    s.bed.core.bus.publish(Event::UserText { text: "x".into(), source: "ui".into() });
    s.settle();
    assert!(s.sees(HEARD) && s.repaint.as_secs_f64() > 1.0, "the tick is there at once");
}

#[test]
fn the_guide_fits_the_smallest_window() {
    for step in 0..TITLES.len() {
        let mut s = Stage::all();
        s.size = vec2(920.0, 600.0);
        *s.bed.session.now.lock() = State::Offline;
        *s.bed.platform.grants.lock() = Perm::ALL.map(|p| (p, Grant::Denied)).into();
        s.bed.core.config.set("global_hotkey", "alt+space".into()).unwrap();
        s.bed.core.config.set(STEP, step.into()).unwrap();
        s.settle();
        let (name, rect) = s.panels().pop().unwrap();
        assert!(name == "Guide" && s.area().contains_rect(rect), "{step}: {rect:?} in {:?}", s.area());
        assert!(rect.width() <= 521.0, "{step}: {rect:?}");
    }
}

#[test]
fn the_try_step_names_the_shortcuts_that_are_set() {
    let talk = "Or hold Alt + Space, say hello, and let go.";
    let screen = "Right Cmd + Down: draw around something on the screen, then ask what it is.";
    for (combo, shown) in [("", false), ("alt+space", true)] {
        let mut s = Stage::all();
        s.bed.core.config.set("global_hotkey", combo.into()).unwrap();
        s.bed.core.config.set(STEP, TRY_IT.into()).unwrap();
        s.settle();
        assert_eq!((s.sees(talk), s.ever_saw("say hello")), (shown, shown));
        assert_eq!(s.sees(screen), cfg!(target_os = "macos"));
    }
}
