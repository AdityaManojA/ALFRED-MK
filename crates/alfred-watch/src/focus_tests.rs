use std::sync::Arc;

use alfred_core::testkit::TestBed;
use alfred_core::{EventKind, json};

use super::*;

fn make(bed: &TestBed) -> Arc<FocusSessions> {
    let f = FocusSessions::new(bed.core.clone(), bed.services.clone(), bed.platform.clone());
    f.start();
    f
}

fn rig() -> (TestBed, Arc<FocusSessions>) {
    let bed = TestBed::new();
    *bed.platform.front.lock() = ("Xcode".into(), "main.swift".into());
    let f = make(&bed);
    (bed, f)
}

fn state(bed: &TestBed) -> Value {
    bed.core.store.load(STATE, json!({})).unwrap()
}

fn ledger(bed: &TestBed) -> Value {
    bed.core.store.load_file(&bed.core.paths.data_file("focus_ledger.json"), json!({})).unwrap()
}

fn last(bed: &TestBed) -> String {
    bed.session.texts().pop().unwrap_or_default()
}

#[test]
fn lifecycle_pause_extend_and_expiry_on_a_single_timer() {
    let (bed, f) = rig();
    assert_eq!(bed.time.armed(), 0);
    assert!(f.inner.lock().front.is_none());
    assert_eq!(f.status(), FocusStatus::default());
    assert_eq!(
        f.begin(0, "the report", false),
        "Focus session started: 25 minutes on the report. Locked on Xcode."
    );
    assert!(f.begin(10, "", false).starts_with("A focus session is already running."));
    let started = bed.core.clock.unix();
    assert_eq!(
        state(&bed),
        json!({"active": true, "task": "the report", "started_at": started,
               "ends_at": started + 1500.0, "duration_minutes": 25})
    );
    assert_eq!(
        bed.seen(EventKind::FocusChanged).pop().unwrap(),
        Event::FocusChanged {
            active: true,
            label: "the report".into(),
            ends_at: started + 1500.0,
            paused: false
        }
    );
    assert_eq!(bed.time.armed(), 1);

    bed.time.advance(600.0);
    assert_eq!(f.pause(), "Focus paused with 15 minutes left.");
    assert_eq!(bed.time.armed(), 0);
    bed.time.advance(3600.0);
    assert_eq!((f.status().minutes_left, f.status().paused), (15, true));
    assert_eq!(f.resume(), "Focus resumed. 15 minutes left.");
    assert_eq!(f.extend(0), "Added 10 minutes. 25 minutes left.");
    assert_eq!(state(&bed)["duration_minutes"], 35);
    assert_eq!(bed.time.armed(), 1);

    bed.time.advance(25.0 * 60.0 - 1.0);
    assert!(f.status().active && bed.session.said.lock().is_empty());
    bed.time.advance(2.0);
    assert!(!f.status().active);
    assert_eq!((bed.time.armed(), bed.proc.ran.lock().len()), (0, 0));
    assert!(f.inner.lock().front.is_none());
    assert_eq!(
        last(&bed),
        "The focus session on the report is over: 35 minutes, 35 on target, 0 drifts. Clean streak: 1."
    );
    assert_eq!(state(&bed), json!({"active": false}));
    assert_eq!(
        ledger(&bed),
        json!({"clean_streak": 1, "best_clean_streak": 1, "total_sessions": 1,
               "total_planned_seconds": 2100, "total_on_target_seconds": 2100, "total_drift_count": 0,
               "daily_buckets": {"2026-03-10": {"sessions": 1, "on_target_s": 2100, "drift_count": 0}}})
    );
}

#[test]
fn drift_nudges_come_from_the_callback_with_a_cooldown() {
    let (bed, f) = rig();
    f.begin(25, "", false);
    bed.platform.switch_to("Safari", "Cat videos - YouTube");
    let first = bed.session.said.lock()[0].clone();
    assert_eq!(first.text, "You have drifted to youtube. 25 minutes of focus remain.");
    assert_eq!(first.key, "focus_nudge");
    bed.platform.switch_to("Slack", "");
    assert_eq!(bed.session.said.lock().len(), 1);
    bed.time.advance(31.0);
    assert_eq!(bed.session.said.lock().len(), 2);
    assert!(last(&bed).contains("Slack"));
    assert_eq!(f.snooze(0.0), "No nudges for 5 minutes.");
    bed.time.advance(299.0);
    assert_eq!(bed.session.said.lock().len(), 2);
    bed.time.advance(2.0);
    assert_eq!(bed.session.said.lock().len(), 3);
    assert_eq!(f.excuse("research"), "Noted. No nudges until you are back from research.");
    bed.time.advance(200.0);
    assert_eq!(bed.session.said.lock().len(), 3);
    bed.platform.switch_to("Alfred", "");
    assert!(!f.session().unwrap().drifting);
    assert_eq!(f.set_tone(true), "Nudges will be blunt.");
    assert_eq!(f.set_nag(5.0), "I will nudge at most every 10 seconds.");
    bed.platform.switch_to("Slack", "");
    assert_eq!(last(&bed), "Slack is not the job. Back to work, 17 minutes left.");
    assert_eq!(f.session().unwrap().drifts, 2);
    bed.platform.switch_to("xcode", "");
    bed.time.advance(17.0 * 60.0);
    assert!(last(&bed).contains("2 drifts.") && !last(&bed).contains("streak"));
    let l = ledger(&bed);
    assert_eq!((l.n("clean_streak"), l.n("total_drift_count")), (0.0, 2.0));
    assert!(l.n("total_on_target_seconds") > 0.0 && l.n("total_on_target_seconds") < 1500.0);
}

#[test]
fn a_distracting_site_is_drift_also_in_the_browser_one_works_in() {
    let (bed, f) = rig();
    let front = |title: &str| *bed.platform.front.lock() = ("Safari".into(), title.into());
    front("Report draft - Google Docs");
    f.begin(25, "", false);
    bed.time.advance(LOOK_S + 1.0);
    assert!(!f.session().unwrap().drifting);
    front("(3) Cat videos - YouTube"); // another tab: macOS says nothing
    bed.time.advance(LOOK_S + 1.0);
    assert!(last(&bed).starts_with("You have drifted to youtube."), "{}", last(&bed));
    front("Report draft - Google Docs");
    bed.time.advance(LOOK_S + 1.0);
    assert!(!f.session().unwrap().drifting);
    bed.core.config.set("distracting_sites", "".into()).unwrap();
    front("Cat videos - YouTube");
    bed.time.advance(60.0);
    assert_eq!(f.session().unwrap().drifts, 1);
}

/// Windows: no callback, and process names for apps.
#[test]
fn without_callbacks_the_app_in_front_is_looked_at() {
    #[derive(Default)]
    struct Untold(Mutex<(String, String)>);
    impl Platform for Untold {
        fn name(&self) -> &'static str {
            "windows"
        }
        fn frontmost(&self) -> (String, String) {
            self.0.lock().clone()
        }
    }
    let bed = TestBed::new();
    let os = Arc::new(Untold::default());
    let front = |app: &str, title: &str| {
        *os.0.lock() = (app.into(), title.into());
        bed.time.advance(LOOK_S + 1.0);
    };
    front("alfred", "Alfred");
    let f = FocusSessions::new(bed.core.clone(), bed.services.clone(), os.clone());
    f.start();
    assert_eq!(bed.time.armed(), 0);
    assert!(f.begin(25, "", false).ends_with("I will lock on the next app you switch to."));
    front("SearchHost", "Search");
    assert!(f.session().unwrap().app.is_empty());
    front("WINWORD", "Notes - Reddit - Word");
    assert_eq!(last(&bed), "Focus is locked on WINWORD.");
    front("", "");
    front("Idle", "");
    front("LockApp", "Windows Default Lock Screen");
    front("WINWORD", "Notes - Reddit - Word");
    assert!(!f.session().unwrap().drifting, "only a browser shows sites");
    front("chrome", "Cat videos - YouTube - Google Chrome");
    assert!(last(&bed).starts_with("You have drifted to youtube."), "{}", last(&bed));
    front("WINWORD", "Notes - Word");
    front("game", "Level 1");
    front("game", "Level 1"); // past the gap between nudges
    assert_eq!((last(&bed).contains("game"), f.session().unwrap().drifts), (true, 2));
    f.stop();

    let again = FocusSessions::new(bed.core.clone(), bed.services.clone(), os.clone());
    again.start();
    front("msedge", "News");
    assert_eq!(last(&bed), "Focus is locked on msedge.");
    front("chrome", "Docs - Google Chrome");
    assert_eq!(again.lock_here(), "Locked on chrome, this tab.");
    front("chrome", "Docs - Google Chrome");
    assert!(!again.session().unwrap().drifting);
    front("chrome", "Cat videos - YouTube - Google Chrome");
    assert!(again.session().unwrap().drifting);
    again.end();
    assert_eq!(bed.time.armed(), 0);
}

#[test]
fn a_desktop_that_shows_no_app_gets_only_the_time() {
    struct Blind;
    impl Platform for Blind {
        fn name(&self) -> &'static str {
            "linux"
        }
    }
    let bed = TestBed::new();
    let f = FocusSessions::new(bed.core.clone(), bed.services.clone(), Arc::new(Blind));
    f.start();
    assert!(f.begin(25, "", false).ends_with("so I only keep the time."));
    assert_eq!((f.lock_here().as_str(), f.describe().as_str()), (BLIND, "25 minutes left."));
    bed.time.advance(25.0 * 60.0 + 1.0);
    assert_eq!(last(&bed), "The focus session is over: 25 minutes.");
    let l = ledger(&bed);
    assert_eq!((l.n("clean_streak"), l.n("total_sessions")), (0.0, 1.0));
}

#[test]
fn linux_apps_are_known_by_their_menu_names() {
    assert!(["Plasma", "KRunner", "plasmashell", "krunner"].into_iter().all(no_app) && !no_app("Kate"));
    let bed = TestBed::new();
    bed.core.config.set("distracting_sites", "youtube.com".into()).unwrap();
    let f = make(&bed);
    f.begin(25, "", false);
    let s = f.session().unwrap();
    for app in ["Falkon", "Firefox Web Browser", "Chromium Web Browser", "Brave Web Browser"] {
        assert!(f.reads_titles(&s, app), "{app}");
    }
}

#[test]
fn a_windows_browser_name_is_not_the_tab() {
    for (title, tab) in [
        ("Cat videos - YouTube and 3 more pages - Personal - Microsoft\u{200b} Edge", "youtube"),
        ("Cat videos - YouTube - Personal - Microsoft\u{200b} Edge", "youtube"),
        ("Cat videos - YouTube — Mozilla Firefox", "youtube"),
        ("Docs - Google Chrome", "docs"),
        ("Notes - Word", "word"),
    ] {
        assert_eq!(tab_of(title, true), tab, "{title}");
    }
    assert_eq!(tab_of("Docs - Google Chrome", false), "google chrome");
}

#[test]
fn only_the_site_itself_is_distracting() {
    let sites = "youtube.com, https://www.Netflix.com/browse, x, reddit, ";
    for (title, site) in [
        ("Cat videos - YouTube", Some("youtube.com")),
        ("Netflix", Some("https://www.Netflix.com/browse")),
        ("YouTube and 3 more pages - Personal - Microsoft\u{200b} Edge", Some("youtube.com")),
        ("(12) Home / X", Some("x")),
        ("Odd question : r/askhistorians", Some("reddit")),
        ("How to embed YouTube videos - MDN", None),
        ("Mac OS X - Wikipedia", None),
        ("Films - X Factor", None),
        ("", None),
    ] {
        assert_eq!(distraction(title, sites).as_deref(), site, "{title}");
    }
}

#[test]
fn tab_lock_and_deferred_lock() {
    let (bed, f) = rig();
    *bed.platform.front.lock() = ("Python".into(), "Alfred".into());
    assert!(f.begin(25, "", true).ends_with("I will lock on the next app you switch to."));
    assert_eq!(f.lock_here(), "Switch to the window you want to stay in and ask again.");
    bed.platform.switch_to("Chrome", "Pull requests · GitHub");
    assert_eq!(last(&bed), "Focus is locked on Chrome.");
    bed.platform.switch_to("Chrome", "Issues · GitHub");
    assert_eq!(f.session().unwrap().drifts, 0);
    bed.platform.switch_to("Chrome", "Cat videos - YouTube");
    assert!(f.session().unwrap().drifting && last(&bed).contains("Chrome"));
    assert_eq!(f.lock_here(), "Locked on Chrome, this tab.");
    assert!(!f.session().unwrap().drifting);
}

#[test]
fn stop_is_not_recorded_and_unsubscribes() {
    let (bed, f) = rig();
    for said in [
        f.pause(),
        f.resume(),
        f.extend(0),
        f.end(),
        f.snooze(0.0),
        f.excuse(""),
        f.lock_here(),
        f.describe(),
    ] {
        assert_eq!(said, IDLE);
    }
    f.begin(500, "", false);
    assert_eq!(f.describe(), "180 minutes left. 0 drifts so far.");
    bed.time.advance(60.0);
    assert_eq!(f.end(), "Focus session stopped with 179 minutes left.");
    assert!(f.inner.lock().front.is_none());
    assert_eq!(bed.time.armed(), 0);
    assert!(!bed.core.paths.data_file("focus_ledger.json").exists());
    bed.platform.switch_to("Safari", "");
    assert!(!f.status().active);
    assert!(f.begin(0, "", false).starts_with("Focus session started: 25 minutes."));
}

#[test]
fn a_running_session_survives_a_restart() {
    let bed = TestBed::new();
    let now = bed.core.clock.unix();
    let saved = json!({"active": true, "task": "thesis", "started_at": now - 600.0,
                       "ends_at": now + 900.0, "duration_minutes": 25});
    bed.core.store.change(STATE, json!({}), "", |d| *d = saved).unwrap();
    let f = make(&bed);
    assert_eq!((f.status().minutes_left, f.status().label.as_str()), (15, "thesis"));
    f.stop();
    assert_eq!((bed.time.armed(), state(&bed).b("active")), (0, true));
    f.start();
    bed.time.advance(901.0);
    assert!(last(&bed).contains("thesis is over: 25 minutes"));

    let stale = json!({"active": true, "ends_at": bed.core.clock.unix() - 5.0});
    bed.core.store.change(STATE, json!({}), "", |d| *d = stale).unwrap();
    let again = make(&bed);
    assert!(!again.status().active);
    assert_eq!(state(&bed), json!({"active": false}));
}

#[test]
fn a_paused_session_comes_back_paused_and_resume_looks_at_the_front_app() {
    let (bed, f) = rig();
    assert!(f.begin(1, "", false).starts_with("Focus session started: 1 minute."));
    f.end();
    f.begin(25, "thesis", false);
    bed.time.advance(300.0);
    f.pause();
    f.stop();
    drop(f);
    bed.time.advance(3.0 * 3600.0);
    let again = make(&bed);
    let st = again.status();
    assert_eq!((st.label.as_str(), st.minutes_left, st.paused), ("thesis", 20, true));
    assert_eq!(bed.time.armed(), 0);
    bed.platform.switch_to("Safari", "News");
    assert_eq!(again.resume(), "Focus resumed. 20 minutes left.");
    assert!(state(&bed).get("paused_left").is_none());
    assert_eq!(last(&bed), "Focus is locked on Safari.");
    bed.platform.switch_to("Slack", "");
    again.pause();
    again.resume();
    assert!(again.session().unwrap().drifting && last(&bed).contains("Slack"));
    bed.time.advance(20.0 * 60.0 + 1.0);
    assert!(!again.status().active);
}

#[test]
fn an_unknown_front_app_still_runs_the_timer() {
    let (bed, f) = rig();
    *bed.platform.front.lock() = Default::default();
    assert!(f.begin(5, "", false).starts_with("Focus session started: 5 minutes."));
    bed.platform.switch_to("", "");
    bed.time.advance(301.0);
    assert!(last(&bed).contains("is over: 5 minutes"));
}

#[test]
fn absurd_numbers_on_disk_do_not_panic() {
    let bed = TestBed::new();
    let now = bed.core.clock.unix();
    let saved = json!({"active": true, "ends_at": now + 60.0, "duration_minutes": -1e300});
    bed.core.store.change(STATE, json!({}), "", |d| *d = saved).unwrap();
    let huge = json!({"clean_streak": 1e300, "total_sessions": 1e300, "total_on_target_seconds": 1e300,
                      "daily_buckets": {"2026-03-10": {"sessions": 1e300}}});
    let path = bed.core.paths.data_file("focus_ledger.json");
    bed.core.store.change_file(&path, json!({}), 2, "", |d| *d = huge).unwrap();
    let f = make(&bed);
    bed.time.advance(61.0);
    assert!(!f.status().active);
    assert!(last(&bed).contains("is over: 1 minute"), "{}", last(&bed));
    assert_eq!(ledger(&bed)["total_sessions"], i64::MAX);
}
