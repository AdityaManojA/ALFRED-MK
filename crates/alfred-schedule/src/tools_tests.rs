use alfred_core::services::Prompt;
use alfred_core::store::JsonExt;
use alfred_core::testkit::{TestBed, rt};
use alfred_core::{EventKind, Value};

use super::*;

/// The whole crate: the tools on a real scheduler. The clock reads 2026-03-10 09:00.
fn bed() -> TestBed {
    let mut bed = TestBed::new();
    bed.install(rt(), crate::install).unwrap();
    bed
}
fn tasks(bed: &TestBed) -> Vec<Value> {
    bed.services.scheduler.get().unwrap().tasks(true)
}

#[test]
fn schedule_task_sets_a_reminder() {
    let bed = bed();
    let out = bed.call("schedule_task", json!({"text": "remind me in 10 minutes to call Sam"}));
    assert_eq!(out, "Reminder set. Today at 9:10 AM: call Sam.");
    let task = &tasks(&bed)[0];
    assert_eq!((task.s("action_type"), task.s("trigger_time")), ("reminder", "2026-03-10T09:10:00"));
    assert_eq!(task["payload"], json!({"message": "call Sam"}));
    let out = bed.call("schedule_task", json!({"text": "take vitamins", "schedule": "every day at 8 am"}));
    assert_eq!(out, "Reminder set. Every day at 8:00 AM: take vitamins.");
    assert_eq!(tasks(&bed)[1].s("recurrence"), "daily");
    let out = bed
        .call("schedule_task", json!({"text": "remind me to call Sam in 10 minutes", "schedule": "at 7 pm"}));
    assert_eq!(out, "Reminder set. Today at 7:00 PM: call Sam.");
}

#[test]
fn schedule_task_failures() {
    let bed = bed();
    let said = |args: Value| bed.call("schedule_task", args);
    assert!(said(json!({"text": "call Sam sometime"})).contains("I need a time"));
    assert_eq!(said(json!({"text": "in 5 minutes"})), "What should the reminder say?");
    let out = said(json!({"schedule": "in 5 minutes", "action_type": "macro"}));
    assert!(out.contains("target app"), "{out}");
    let bare = TestBed::with(crate::register);
    assert_eq!(
        bare.call("schedule_task", json!({"text": "in 5 minutes tea"})),
        "Scheduler is not available right now."
    );
}

#[test]
fn a_macro_is_stored_not_run() {
    let bed = bed();
    let out = bed.call(
        "schedule_task",
        json!({"schedule": "in 5 minutes", "action_type": "macro", "target_app": "Terminal",
               "paste_text": "make test", "hit_run": false}),
    );
    assert!(out.starts_with("Macro scheduled.") && out.contains("confirmation"), "{out}");
    let task = &tasks(&bed)[0];
    assert_eq!(task.s("action_type"), "macro");
    assert_eq!(
        task["payload"],
        json!({"target_app": "Terminal", "target_tab": "", "paste_text": "make test",
               "hit_run": false})
    );
    assert!(bed.platform.called().is_empty());
}

#[test]
fn a_macro_is_refused_where_no_app_can_be_seen() {
    struct Blind;
    impl alfred_core::platform::Platform for Blind {
        fn name(&self) -> &'static str {
            "linux"
        }
    }
    let bed = bed();
    let mut ctx = bed.ctx();
    ctx.platform = Arc::new(Blind);
    let args = json!({"schedule": "in 5 minutes", "target_app": "Kate", "paste_text": "x"});
    let said = bed.registry.call("schedule_task", args, &ctx, 4_000).text;
    assert!(said.starts_with("I cannot type into other apps"), "{said}");
    assert!(tasks(&bed).is_empty());
}

#[test]
fn reminder_sets_an_exact_time() {
    let bed = bed();
    let said = |date: &str, time: &str, message: &str| {
        bed.call("reminder", json!({"date": date, "time": time, "message": message}))
    };
    assert_eq!(said("2026-03-11", "14:05", "dentist"), "Reminder set for tomorrow at 2:05 PM.");
    assert_eq!(tasks(&bed)[0].s("trigger_time"), "2026-03-11T14:05:00");
    assert_eq!(said("2026-04-02", "7:00 am", "x"), "Reminder set for April 2 at 7:00 AM.");
    assert!(said("2026-03-10", "08:00", "x").contains("already passed"));
    assert!(said("next week", "8", "x").contains("could not read"));
    assert_eq!(said("2026-03-11", "", "x"), "Missing: time.");
    assert_eq!(said("2026-03-11", "14:05", "  "), "What should the reminder say?");
    assert_eq!(tasks(&bed).len(), 2);
    assert!(bed.proc.argvs().is_empty());
}

#[test]
fn old_launch_agents_are_reported_and_left_alone() {
    let bed = bed();
    let agents = bed.core.paths.user_home().join("Library/LaunchAgents");
    std::fs::create_dir_all(&agents).unwrap();
    let old = agents.join("com.alfred.reminder.ALFREDReminder_20250101_090000.plist");
    std::fs::write(&old, "<plist/>").unwrap();
    std::fs::write(agents.join("com.other.plist"), "").unwrap();
    let out = bed.call("reminder", json!({"date": "2026-03-11", "time": "14:05", "message": "dentist"}));
    assert!(out.contains("1 reminder file from the previous version") && old.exists(), "{out}");
}

fn start(bed: &TestBed, seconds: f64, label: &str) -> String {
    bed.call("timer", json!({"action": "start", "seconds": seconds, "label": label}))
}
fn cancel(bed: &TestBed, label: &str) -> String {
    bed.call("timer", json!({"action": "cancel", "label": label}))
}
fn status(bed: &TestBed) -> String {
    bed.call("timer", json!({"action": "status"}))
}

#[test]
fn timer_bounds() {
    let bed = bed();
    let refusal = "A timer needs a length between one second and 24 hours.";
    assert_eq!(start(&bed, 0.5, ""), refusal);
    assert_eq!(start(&bed, 86401.0, ""), refusal);
    assert_eq!(bed.call("timer", json!({"action": "start"})), refusal);
    assert_eq!(bed.time.armed(), 0);
    assert_eq!(start(&bed, 1.0, ""), "Started 'timer' for 1 second.");
    assert_eq!(start(&bed, 86400.0, ""), "Started 'timer 2' for 24 hours.");
    assert!(bed.call("timer", json!({"action": "snooze"})).contains("Unknown action"));
}

#[test]
fn a_finished_timer_announces_once() {
    let bed = bed();
    start(&bed, 600.0, "Pasta");
    bed.time.advance(1200.0);
    let said = bed.session.said.lock().clone();
    assert_eq!(said, [Prompt::announce("The pasta timer is finished.").key("timer:pasta")]);
    assert_eq!(bed.seen(EventKind::Toast).len(), 1);
    assert_eq!(status(&bed), "No timers are running.");
    start(&bed, 5.0, "timer");
    bed.time.advance(5.0);
    assert_eq!(bed.session.texts()[1], "The timer is finished.");
}

#[test]
fn a_cancelled_timer_never_announces() {
    let bed = bed();
    start(&bed, 60.0, "Pasta timer");
    assert_eq!(cancel(&bed, "pasta timer"), "Cancelled.");
    assert_eq!(bed.time.armed(), 0);
    bed.time.advance(100.0);
    assert!(bed.session.texts().is_empty());
}

#[test]
fn status_and_fuzzy_cancel() {
    let bed = bed();
    start(&bed, 600.0, "pasta");
    start(&bed, 3723.0, "laundry");
    start(&bed, 60.0, "pasta sauce");
    bed.time.advance(30.0);
    assert_eq!(
        status(&bed),
        "pasta: 9 minutes 30 seconds left; laundry: 1 hour 1 minute 33 seconds left; \
         pasta sauce: 30 seconds left"
    );
    assert_eq!(cancel(&bed, "tea"), "No such timer is running.");
    assert_eq!(cancel(&bed, ""), "Several are running: pasta, laundry, pasta sauce. Which one?");
    assert_eq!(cancel(&bed, "sauce"), "Cancelled.");
    assert_eq!(cancel(&bed, "the laundry timer"), "Cancelled.");
    assert_eq!(cancel(&bed, "pastta"), "Cancelled.");
    assert_eq!(status(&bed), "No timers are running.");
}

#[test]
fn cancel_all() {
    let bed = bed();
    for label in ["a", "b", "c"] {
        start(&bed, 60.0, label);
    }
    let out = bed.call("timer", json!({"action": "cancel", "all": true}));
    assert_eq!(out, "Cancelled 3 timers.");
    start(&bed, 60.0, "a");
    start(&bed, 60.0, "b");
    assert_eq!(cancel(&bed, "all"), "Cancelled 2 timers.");
    assert_eq!(bed.time.armed(), 0);
}

#[test]
fn stopwatch() {
    let bed = bed();
    let watch = |action: &str| bed.call("timer", json!({"action": action}));
    assert_eq!(watch("stopwatch_stop"), "The stopwatch is not running.");
    assert_eq!(watch("stopwatch_start"), "Stopwatch started.");
    bed.time.advance(75.0);
    assert_eq!(watch("status"), "stopwatch: 1 minute 15 seconds");
    assert_eq!(watch("stopwatch_stop"), "Stopped at 1 minute 15 seconds.");
}

#[test]
fn timers_and_the_stopwatch_count_through_sleep() {
    let bed = bed();
    let sleep_until = |s: &str| bed.time.set_now(alfred_core::text::parse_iso(s).unwrap());
    start(&bed, 3600.0, "laundry");
    bed.call("timer", json!({"action": "stopwatch_start"}));
    bed.time.advance(600.0);
    sleep_until("2026-03-10T09:50:00");
    assert_eq!(status(&bed), "laundry: 10 minutes left; stopwatch: 50 minutes");
    bed.time.advance(599.0);
    assert!(bed.session.texts().is_empty());
    bed.time.advance(1.0);
    assert_eq!(bed.session.texts(), ["The laundry timer is finished."]);
    assert_eq!(bed.time.armed(), 0);
    // over before the lid opened: rings at the next look
    start(&bed, 3600.0, "tea");
    sleep_until("2026-03-10T12:00:00");
    bed.time.advance(60.0);
    assert_eq!(bed.session.texts()[1], "The tea timer is finished.");
}

#[test]
fn a_timer_can_be_cancelled_after_it_was_armed_again() {
    let bed = bed();
    start(&bed, 600.0, "pasta");
    bed.time.advance(150.0);
    assert_eq!(cancel(&bed, "pasta"), "Cancelled.");
    assert_eq!(bed.time.armed(), 0);
}

#[test]
fn reminders_can_be_listed_and_cancelled() {
    let bed = bed();
    let said = |args: Value| bed.call("reminder", args);
    let stop = |message: &str| said(json!({"action": "cancel", "message": message}));
    assert_eq!(said(json!({"action": "list"})), "No reminders are set.");
    bed.call("schedule_task", json!({"text": "every day at 8 am take vitamins"}));
    bed.call("schedule_task", json!({"text": "at 10 am call Sam"}));
    said(json!({"date": "2026-03-10", "time": "17:00", "message": "call Sam"}));
    assert_eq!(
        said(json!({"action": "list"})),
        "call Sam, today at 10:00 AM; call Sam, today at 5:00 PM; take vitamins, every day at 8:00 AM."
    );
    // every task is named "voice reminder" or "reminder": that must not match them all
    assert!(stop("reminder").starts_with("No reminder matches. Reminders: call Sam"));
    let several = "Several match: call Sam, today at 10:00 AM; call Sam, today at 5:00 PM. Which one?";
    assert_eq!(stop("call sam"), several);
    assert!(stop("").starts_with("Several match"));
    assert_eq!(tasks(&bed).len(), 3);
    assert_eq!(stop("Vitamins"), "Cancelled: take vitamins, every day at 8:00 AM.");
    assert_eq!(
        said(json!({"action": "cancel", "message": "call Sam", "time": "17:00"})),
        "Cancelled: call Sam, today at 5:00 PM."
    );
    bed.call("schedule_task", json!({"text": "at 10 am call Sam"}));
    assert_eq!(stop("call Sam"), "Cancelled: call Sam, today at 10:00 AM.");
    assert!(tasks(&bed).is_empty());
    bed.time.advance(2.0 * 86400.0);
    assert!(bed.session.texts().is_empty());
}

#[test]
fn schedule_task_takes_the_day_from_either_argument() {
    let bed = bed();
    let out = bed.call("schedule_task", json!({"text": "call the bank at 10 am", "schedule": "tomorrow"}));
    assert_eq!(out, "Reminder set. Tomorrow at 10:00 AM: call the bank.");
    let out = bed.call("schedule_task", json!({"text": "water plants at 10 am", "schedule": "every Monday"}));
    assert!(out.contains("reminder tool") && out.contains("not supported"), "{out}");
    let out = bed.call("schedule_task", json!({"text": "pack for tomorrow", "schedule": "at 9 pm"}));
    assert_eq!(out, "Reminder set. Today at 9:00 PM: pack for tomorrow.");
    assert_eq!(tasks(&bed).len(), 2);
}

#[test]
fn a_job_is_scheduled_only_after_yes() {
    let bed = bed();
    let args = json!({"text": "every morning at 8 sum up the news", "action_type": "job"}); // as in the description
    assert!(bed.call("schedule_task", args).starts_with("[CONFIRMATION_PENDING]"));
    assert!(tasks(&bed).is_empty());
    assert_eq!(bed.answer(true), "Job scheduled. Every day at 8:00 AM: sum up the news.");
    assert_eq!(tasks(&bed)[0].s("action_type"), "job");
    let list = bed.call("reminder", json!({"action": "list"}));
    assert_eq!(list, "job: sum up the news, every day at 8:00 AM.");
}
