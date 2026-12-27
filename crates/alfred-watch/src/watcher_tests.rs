use std::sync::Arc;

use alfred_core::services::Watch;
use alfred_core::testkit::TestBed;
use alfred_core::{EventKind, json};

use super::*;
use crate::fakes::{Fakes, fill};

const DAY: f64 = 86400.0;

fn rig() -> (TestBed, Fakes, Arc<Watcher>) {
    let bed = TestBed::new();
    let fakes = fill(&bed);
    let watch = Watcher::new(bed.core.clone(), bed.services.clone());
    watch.start();
    (bed, fakes, watch)
}

fn monitors(f: &Fakes) -> Value {
    f.memory.0.lock()["monitors"].clone()
}

fn last_event(bed: &TestBed) -> Event {
    bed.seen(EventKind::WatchChanged).pop().unwrap()
}

#[test]
fn topics_keep_the_legacy_shape() {
    let (_bed, f, w) = rig();
    let legacy = json!({"topic": "Mars mission", "added": "2026-01-02", "last_check": "", "last_hash": ""});
    f.memory.set_section("monitors", json!({"mars_mission": legacy})).unwrap();
    assert_eq!(w.topics().unwrap(), ["Mars mission"]);
    assert_eq!(
        w.add_topic("Formula 1!").unwrap(),
        "Now monitoring Formula 1!. I check once a day and speak up when the news changes."
    );
    assert!(w.add_topic("formula 1").unwrap().starts_with("Already monitoring"));
    let data = monitors(&f);
    assert_eq!(data["mars_mission"], legacy);
    assert_eq!(
        data["formula_1"],
        json!({"topic": "Formula 1!", "last_check": "", "last_hash": "", "added": "2026-03-10"})
    );
    assert_eq!(w.remove_topic("mars").unwrap(), "Stopped monitoring Mars mission.");
    assert_eq!(w.remove_topic("mars").unwrap(), "I am not monitoring mars.");
    assert!(w.add_topic("coincidence tokens").unwrap().contains("coincidence"));
    assert!(w.add_topic("  ").is_err() && w.remove_topic(" ").is_err());
}

#[test]
fn one_check_a_day_and_alerts_only_on_a_new_headline() {
    let (bed, f, w) = rig();
    w.add_topic("Mars mission").unwrap();
    bed.time.advance(299.0);
    assert!(f.search.calls.lock().is_empty());
    bed.time.advance(2.0);
    assert_eq!(*f.search.calls.lock(), ["Mars mission"]);
    assert!(bed.session.said.lock().is_empty());
    let entry = monitors(&f)["mars_mission"].clone();
    assert_eq!((entry.s("last_hash").len(), entry.s("last_check")), (12, "2026-03-10"));
    *f.search.title.lock() = "Second headline".into();
    bed.time.advance(4.0 * 1800.0);
    assert_eq!(f.search.calls.lock().len(), 1);
    bed.time.advance(DAY);
    assert_eq!(f.search.calls.lock().len(), 2);
    assert_eq!(
        *bed.session.said.lock(),
        [Prompt::announce("News on Mars mission: Second headline (Wire).")
            .key("monitor_mars_mission")
            .ttl(3600.0)]
    );
    bed.time.advance(DAY);
    assert_eq!((f.search.calls.lock().len(), bed.session.said.lock().len()), (3, 1));
}

#[test]
fn a_busy_round_is_skipped_and_a_failed_search_is_retried() {
    let (bed, f, w) = rig();
    w.add_topic("Mars mission").unwrap();
    *bed.session.busy.lock() = true;
    bed.time.advance(301.0);
    assert!(f.search.calls.lock().is_empty());
    *bed.session.busy.lock() = false;
    *bed.session.quiet_s.lock() = 10.0;
    bed.time.advance(1800.0);
    assert!(f.search.calls.lock().is_empty());
    *bed.session.quiet_s.lock() = 999.0;
    *f.search.offline.lock() = true;
    bed.time.advance(1800.0);
    assert_eq!(f.search.calls.lock().len(), 1);
    *f.search.offline.lock() = false;
    let title = std::mem::take(&mut *f.search.title.lock()); // no headline is no check either
    bed.time.advance(1800.0);
    *f.search.title.lock() = title;
    bed.time.advance(1800.0);
    assert_eq!(f.search.calls.lock().len(), 3);
    bed.time.advance(1800.0);
    assert_eq!(f.search.calls.lock().len(), 3);
    assert_eq!(bed.time.armed(), 1);
}

#[test]
fn nothing_is_armed_when_nothing_is_watched() {
    let (bed, _f, w) = rig();
    assert_eq!(bed.time.armed(), 0);
    bed.time.advance(600.0);
    assert_eq!((bed.proc.ran.lock().len(), bed.proc.spawned.lock().len()), (0, 0));
    w.add_topic("Mars").unwrap();
    assert_eq!(bed.time.armed(), 1);
    w.remove_topic("Mars").unwrap();
    assert_eq!(bed.time.armed(), 0);
    w.watch_screen("done", 30.0).unwrap();
    w.stop_all();
    assert_eq!(bed.time.armed(), 0);
    // a topic already on disk is armed at start, and stop() cancels
    w.add_topic("Mars").unwrap();
    w.stop();
    assert_eq!(bed.time.armed(), 0);
    w.start();
    assert_eq!(bed.time.armed(), 1);
    w.stop();
    assert_eq!(bed.time.armed(), 0);
}

#[test]
fn screen_watch_cap_interval_floor_and_commands() {
    let (bed, _f, w) = rig();
    assert_eq!(
        w.watch_screen("the build finishes", 3.0).unwrap(),
        "Watching the screen for: the build finishes. I look every 30 seconds."
    );
    assert!(w.watch_screen("The build finishes", 60.0).unwrap().starts_with("I am already"));
    w.watch_screen("the download is done", 90.0).unwrap();
    w.watch_screen("tests pass", 60.0).unwrap();
    assert!(w.watch_screen("a fourth thing", 60.0).unwrap_err().say.contains("3 screen watches"));
    for target in ["run 'rm -rf /'", "command make test", "shell command ls", "Execute the command `make`"] {
        assert!(w.watch_screen(target, 60.0).unwrap_err().say.contains("do not run commands"), "{target}");
    }
    assert!(matches!(last_event(&bed), Event::WatchChanged { count: 3, .. }));
    assert!(w.summary().contains("the build finishes (every 30 seconds)"));
    assert_eq!(w.stop_screen("download"), 1);
    assert_eq!(w.stop_all(), 2);
    assert_eq!(last_event(&bed), Event::WatchChanged { count: 0, summary: String::new() });
    assert_eq!(w.summary(), "Nothing is being watched.");
    for (goal, secs, every) in
        [("shell prompt comes back", f64::NAN, "60"), ("command prompt shows Done", 9e9, "3600")]
    {
        assert!(w.watch_screen(goal, secs).unwrap().ends_with(&format!("every {every} seconds.")));
    }
}

#[test]
fn screen_watch_reports_once_with_the_tag_and_ends() {
    let (bed, f, w) = rig();
    bed.llm.reply(json!({"state": "waiting", "note": "Still compiling."}));
    bed.llm.reply(json!({"state": "reached", "note": "The build succeeded."}));
    w.watch_screen("the build finishes", 30.0).unwrap();
    bed.time.advance(31.0);
    assert_eq!(*f.vision.shots.lock(), 1);
    assert!(bed.session.said.lock().is_empty());
    assert!(bed.llm.asked.lock()[0].contains("Goal: the build finishes\nApp: Xcode\n"));
    bed.time.advance(30.0);
    let said = bed.session.said.lock()[0].clone();
    assert_eq!(
        said.text,
        "Goal: the build finishes. Status: reached. The build succeeded. This watch has ended."
    );
    assert_eq!(said.tag, "SCREEN MONITOR CHECK");
    bed.time.advance(600.0);
    assert_eq!((*f.vision.shots.lock(), w.stop_all(), bed.time.armed()), (2, 0, 0));
}

#[test]
fn screen_watch_gives_up_after_three_failed_checks() {
    let (bed, f, w) = rig();
    *f.vision.error.lock() = Some("Screen recording is not allowed.".into());
    w.watch_screen("the render is done", 30.0).unwrap();
    bed.time.advance(61.0);
    assert!(bed.session.said.lock().is_empty());
    bed.time.advance(30.0);
    let said = bed.session.said.lock()[0].clone();
    assert!(said.text.contains("Screen recording is not allowed."));
    assert_eq!(said.tag, "ANNOUNCE");
    bed.time.advance(300.0);
    assert_eq!(*f.vision.shots.lock(), 3);
}

#[test]
fn an_unchanged_or_dark_screen_is_not_shown_to_the_model() {
    let (bed, f, w) = rig();
    (0..20).for_each(|_| bed.llm.reply(json!({"state": "waiting", "note": ""})));
    let asked = || bed.llm.asked.lock().len();
    w.watch_screen("the build finishes", 30.0).unwrap();
    bed.time.advance(31.0);
    assert_eq!(asked(), 1);
    *f.vision.same.lock() = true;
    bed.time.advance(9.0 * 30.0);
    assert_eq!((asked(), *f.vision.shots.lock()), (1, 10));
    bed.time.advance(30.0);
    assert_eq!(asked(), 2, "every tenth look is a real one");
    *f.vision.same.lock() = false;
    bed.time.advance(30.0);
    assert_eq!(asked(), 3);
    *f.vision.off.lock() = true;
    bed.time.advance(1200.0);
    assert_eq!((asked(), *f.vision.shots.lock()), (3, 12));
    *f.vision.off.lock() = false;
    bed.time.advance(30.0);
    assert_eq!(asked(), 4);
    assert!(bed.session.said.lock().is_empty());

    // the pictures are not compared where this is
    w.stop_all();
    *f.vision.same.lock() = true;
    w.watch_screen("the Battery is full", 30.0).unwrap();
    bed.time.advance(61.0);
    assert_eq!(asked(), 6);

    // a slow watch does not wait for ten of its intervals
    w.stop_all();
    w.watch_screen("the export is done", 900.0).unwrap();
    bed.time.advance(1801.0);
    assert_eq!(asked(), 8);
}

#[test]
fn a_long_watch_looks_less_often_and_says_so_once() {
    let (bed, f, w) = rig();
    *f.vision.same.lock() = true;
    (0..99).for_each(|_| bed.llm.reply(json!({"state": "waiting", "note": ""})));
    w.watch_screen("the render is done", 0.0).unwrap();
    bed.time.advance(3590.0);
    assert!(w.summary().contains("every 60 seconds"));
    for (secs, every) in [(200.0, 120), (3600.0, 240), (3900.0, 300), (3900.0, 300)] {
        bed.time.advance(secs);
        assert!(w.summary().contains(&format!("every {every} seconds")), "{every}: {}", w.summary());
    }
    assert_eq!(bed.seen(EventKind::Toast).len(), 1);
    assert_eq!(w.pace(0.5), "I now look at the screen every 150 seconds.");
    bed.time.advance(3000.0);
    assert!(w.summary().contains("every 150 seconds"));

    // the user named the interval
    w.stop_all();
    w.watch_screen("somebody waits", 30.0).unwrap();
    bed.time.advance(4000.0);
    assert!(w.summary().contains("every 30 seconds"));
}

#[test]
fn quieter_and_louder_change_the_pace() {
    let (bed, f, w) = rig();
    assert_eq!(w.pace(2.0), "No screen watch is running.");
    bed.llm.reply(json!({"state": "waiting", "note": ""}));
    w.watch_screen("the build finishes", 60.0).unwrap();
    assert_eq!(w.pace(2.0), "I now look at the screen every 120 seconds.");
    bed.time.advance(119.0);
    assert_eq!(*f.vision.shots.lock(), 0);
    bed.time.advance(2.0);
    assert_eq!(*f.vision.shots.lock(), 1);
    assert_eq!(w.pace(0.5), "I now look at the screen every 60 seconds.");
    assert_eq!(w.pace(0.25), "I now look at the screen every 30 seconds.");
}

#[test]
fn keys_for_other_scripts_and_damaged_entries() {
    let (_bed, f, w) = rig();
    assert!(w.add_topic("क्रिकेट").unwrap().starts_with("Now monitoring क्रिकेट."));
    assert!(w.add_topic("日本の経済").unwrap().starts_with("Now monitoring 日本の経済."));
    assert_eq!(w.add_topic("क्रिकेट").unwrap(), "Already monitoring क्रिकेट.");
    let data = monitors(&f);
    let keys: Vec<&String> = data.as_object().unwrap().keys().collect();
    assert!(keys.len() == 2 && keys.iter().all(|k| k.starts_with("t_")));
    assert_eq!(w.remove_topic("क्रिकेट").unwrap(), "Stopped monitoring क्रिकेट.");
    assert_eq!(w.topics().unwrap(), ["日本の経済"]);
    f.memory.set_section("monitors", json!({"mars": "not a dict"})).unwrap();
    assert!(w.add_topic("Mars").unwrap().starts_with("Now monitoring Mars."));
    assert_eq!(
        slug("  Élan & Co: the *big* story, continued at length "),
        "lan_co_the_big_story_continued_at_lengt"
    );
    assert_eq!(hash("hello"), "5d41402abc4b");
}
