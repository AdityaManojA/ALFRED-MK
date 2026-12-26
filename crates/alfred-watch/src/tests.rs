//! The tools, through install().

use alfred_core::testkit::{TestBed, assert_matches_legacy, rt};
use alfred_core::{Value, json};

use crate::fakes::{Fakes, fill};

fn bed() -> (TestBed, Fakes) {
    let mut bed = TestBed::new();
    bed.install(rt(), super::install).unwrap();
    let fakes = fill(&bed);
    (bed, fakes)
}

fn run(bed: &TestBed, tool: &str, rows: &[(Value, &str)]) {
    for (args, said) in rows {
        assert_eq!(bed.call(tool, args.clone()), *said, "{tool} {args}");
    }
}

#[test]
fn install_registers_the_tools_slots_and_lifecycles() {
    let mut bed = TestBed::new();
    let lifecycles = bed.install(rt(), super::install).unwrap();
    assert_eq!(lifecycles.iter().map(|l| l.name()).collect::<Vec<_>>(), ["watch", "focus"]);
    assert_eq!(
        bed.registry.names(),
        ["focus_protocol", "manage_monitor", "screen_monitor", "sentry_focus", "sentry_monitor"]
    );
    assert_matches_legacy(&bed.registry, &bed.registry.names());
    assert!(bed.services.watch.get().is_some() && bed.services.focus.get().is_some());
    fill(&bed);
    lifecycles.iter().for_each(|l| l.start());
    assert_eq!(bed.time.armed(), 0);
}

#[test]
fn manage_monitor_add_list_remove() {
    let (bed, _f) = bed();
    run(&bed, "manage_monitor", &[(json!({"action": "list"}), "No topics are being monitored.")]);
    assert!(
        bed.call("manage_monitor", json!({"action": "add", "topic": "Mars mission"}))
            .starts_with("Now monitoring Mars mission.")
    );
    run(
        &bed,
        "manage_monitor",
        &[
            (json!({"action": "list"}), "Monitoring: Mars mission."),
            (json!({"action": "remove", "topic": "mars"}), "Stopped monitoring Mars mission."),
            (json!({"action": "add"}), "Which topic should I monitor?"),
            (json!({"action": "explode"}), "Unknown action 'explode'. Use one of: add, remove, list."),
        ],
    );
}

#[test]
fn sentry_monitor_actions_and_aliases() {
    let (bed, _f) = bed();
    run(
        &bed,
        "sentry_monitor",
        &[
            (json!({"action": "status"}), "Nothing is being watched."),
            (json!({"action": "start"}), "What should I keep an eye on?"),
            (
                json!({"action": "watch", "target": "the build finishes", "interval_seconds": 5}),
                "Watching the screen for: the build finishes. I look every 30 seconds.",
            ),
            (
                json!({"action": "what are you monitoring"}),
                "Watching the screen for: the build finishes (every 30 seconds).",
            ),
            (json!({"action": "quieter"}), "I now look at the screen every 60 seconds."),
            (json!({"action": "louder"}), "I now look at the screen every 30 seconds."),
            (json!({"action": "remove_target"}), "Which watch should I stop?"),
            (json!({"action": "stop", "target": "render"}), "I am not watching for render."),
            (json!({"action": "remove_target", "target": "build"}), "Stopped watching for build."),
            (json!({"action": "stop"}), "No screen watch is running."),
        ],
    );
    assert!(
        bed.call("sentry_monitor", json!({"action": "start", "target": "run 'make deploy'"}))
            .contains("do not run commands")
    );
}

#[test]
fn screen_monitor_maps_onto_screen_watches() {
    let (bed, _f) = bed();
    run(
        &bed,
        "screen_monitor",
        &[(
            json!({"action": "start"}),
            "Watching the screen for: the task on screen has finished. I look every 60 seconds.",
        )],
    );
    bed.call("screen_monitor", json!({"action": "start", "goal": "the download completes"}));
    let status = bed.call("screen_monitor", json!({"action": "status"}));
    assert!(status.contains("the download completes"));
    assert_eq!(status, bed.services.watch.get().unwrap().summary());
    run(&bed, "screen_monitor", &[(json!({"action": "stop"}), "Stopped 2 screen watches.")]);
}

#[test]
fn sentry_focus_actions_and_aliases() {
    let (bed, _f) = bed();
    *bed.platform.front.lock() = ("Xcode".into(), "main.swift".into());
    run(
        &bed,
        "sentry_focus",
        &[
            (json!({"action": "status"}), "No focus session is running."),
            (
                json!({"action": "focus", "duration_minutes": 30, "intent": "the report"}),
                "Focus session started: 30 minutes on the report. Locked on Xcode.",
            ),
            (json!({"action": "stay on this tab"}), "Locked on Xcode, this tab."),
            (json!({"action": "pause"}), "Focus paused with 30 minutes left."),
            (json!({"action": "unpause"}), "Focus resumed. 30 minutes left."),
            (json!({"action": "extend"}), "Added 10 minutes. 40 minutes left."),
            (json!({"action": "more_time", "minutes": 5}), "Added 5 minutes. 45 minutes left."),
            (json!({"action": "snooze", "seconds": 45}), "No nudges for 45 seconds."),
            (
                json!({"action": "excuse", "reason": "research"}),
                "Noted. No nudges until you are back from research.",
            ),
            (json!({"action": "cadence", "seconds": 500}), "I will nudge at most every 120 seconds."),
            (json!({"action": "be harsh"}), "Nudges will be blunt."),
            (json!({"action": "gentle"}), "Nudges will be gentle."),
            (json!({"action": "remaining"}), "45 minutes left on the report. 0 drifts so far."),
            (json!({"action": "stop"}), "Focus session stopped with 45 minutes left."),
        ],
    );
    assert!(bed.call("sentry_focus", json!({"action": "dance"})).starts_with("Unknown action 'dance'"));
}

#[test]
fn focus_protocol_is_the_same_session() {
    let (bed, _f) = bed();
    let status = "25 minutes left on Writing API docs. 0 drifts so far.";
    run(
        &bed,
        "focus_protocol",
        &[(
            json!({"action": "start", "task": "Writing API docs"}),
            "Focus session started: 25 minutes on Writing API docs. Locked on Finder.",
        )],
    );
    run(&bed, "sentry_focus", &[(json!({"action": "status"}), status)]);
    run(&bed, "focus_protocol", &[(json!({"action": "status"}), status)]);
    assert!(bed.call("focus_protocol", json!({"action": "start"})).starts_with("A focus session is already"));
    run(
        &bed,
        "focus_protocol",
        &[(json!({"action": "stop"}), "Focus session stopped with 25 minutes left.")],
    );
    for word in ["end", "cancel"] {
        bed.call("focus_protocol", json!({"action": "start", "duration_minutes": 5}));
        run(
            &bed,
            "focus_protocol",
            &[(json!({"action": word}), "Focus session stopped with 5 minutes left.")],
        );
    }
    assert!(!bed.services.focus.get().unwrap().status().active);
}

#[test]
fn missing_services_are_sentences() {
    let bare = TestBed::with(super::register);
    run(&bare, "sentry_monitor", &[(json!({"action": "status"}), "Watch is not available right now.")]);
    run(&bare, "focus_protocol", &[(json!({"action": "status"}), "Focus is not available right now.")]);
    let mut bed = TestBed::new();
    bed.install(rt(), super::install).unwrap();
    run(
        &bed,
        "manage_monitor",
        &[(json!({"action": "add", "topic": "x"}), "Memory is not available right now.")],
    );
}
