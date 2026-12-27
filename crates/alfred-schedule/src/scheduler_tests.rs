use alfred_core::testkit::{TestBed, rt};
use alfred_core::{AlfredError, Bus, EventKind};

use super::*;

const PATH: &str = "schedule.json";

fn make(bed: &mut TestBed) -> Arc<TaskScheduler> {
    let mut out = None;
    bed.install(rt(), |boot| {
        out = Some(TaskScheduler::new(boot));
        Ok(())
    })
    .unwrap();
    out.unwrap()
}
fn started() -> (TestBed, Arc<TaskScheduler>) {
    let mut bed = TestBed::new();
    let s = make(&mut bed);
    s.start();
    (bed, s)
}
fn mins(n: i64) -> NaiveDateTime {
    parse_iso("2026-03-10T09:00:00").unwrap() + Duration::minutes(n)
}
fn add(s: &TaskScheduler, name: &str, at: i64, rec: &str, kind: &str, payload: Value) -> Value {
    s.add(name, mins(at), rec, kind, payload).unwrap()
}
fn remind(s: &TaskScheduler, at: i64, text: &str) -> Value {
    add(s, "voice reminder", at, "once", "reminder", text.into())
}
fn reminders(bed: &TestBed) -> Option<(usize, String)> {
    match bed.seen(EventKind::RemindersChanged).pop()? {
        Event::RemindersChanged { count, next_text } => Some((count, next_text)),
        _ => None,
    }
}
fn seed(bed: &TestBed, rows: Value) {
    let path = bed.core.paths.data_file(PATH);
    bed.core.store.change_file(&path, json!([]), 2, "", |d| *d = rows).unwrap();
}
fn row(id: &str, at: NaiveDateTime, rec: &str) -> Value {
    json!({"id": id, "name": "n", "trigger_time": iso(at), "recurrence": rec,
           "action_type": "reminder", "payload": {"message": id}, "status": "pending",
           "warned": false, "acknowledged": false, "extra": 1})
}
fn macro_text() -> Value {
    json!({"target_app": "Terminal", "target_tab": "", "paste_text": "make test", "hit_run": true})
        .to_string()
        .into()
}
fn typed(bed: &TestBed) -> Vec<String> {
    bed.platform.called().into_iter().filter(|c| c.starts_with("paste") || c.starts_with("press")).collect()
}

#[test]
fn the_ledger_has_the_python_shape_in_the_data_root() {
    let (bed, s) = started();
    let task = remind(&s, 5, "tea");
    let text = std::fs::read_to_string(bed.core.paths.data_file(PATH)).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), json!([task]));
    let keys: Vec<_> = task.as_object().unwrap().keys().cloned().collect();
    assert_eq!(
        keys,
        [
            "id",
            "name",
            "trigger_time",
            "recurrence",
            "action_type",
            "payload",
            "status",
            "warned",
            "acknowledged"
        ]
    );
    assert_eq!((task.s("id").len(), task.s("status")), (32, "pending"));
    assert_eq!(task["payload"], json!({"message": "tea"}));
    assert_eq!(task.s("trigger_time"), "2026-03-10T09:05:00");
}

#[test]
fn one_timer_and_a_far_task_is_rechecked() {
    let (bed, s) = started();
    assert_eq!(bed.time.armed(), 0);
    remind(&s, 60, "far");
    remind(&s, 1, "sooner");
    assert_eq!(bed.time.armed(), 1);
    assert_eq!(s.cancel("sooner"), Ok(1));
    bed.time.advance(3599.0);
    assert!(bed.session.texts().is_empty());
    assert_eq!(bed.time.armed(), 1);
    bed.time.advance(1.0);
    assert_eq!(bed.session.texts(), ["Reminder: far"]);
    assert_eq!(bed.time.armed(), 0);
}

#[test]
fn a_sleeping_machine_catches_up_by_the_wall_clock() {
    let (bed, s) = started();
    remind(&s, 60, "far");
    bed.time.set_now(mins(61));
    bed.time.advance(RECHECK_S);
    assert_eq!(bed.session.texts(), ["Missed reminder from 10:00: far"]);
}

#[test]
fn a_due_task_speaks_notifies_and_publishes_on_change_only() {
    let (bed, s) = started();
    let task = remind(&s, 2, "stretch");
    assert_eq!(reminders(&bed), Some((1, "stretch at 09:02".into())));
    bed.time.advance(120.0);
    let said = bed.session.said.lock().clone();
    assert_eq!(said, [Prompt::announce("Reminder: stretch").key(task.s("id")).ttl(600.0)]);
    assert_eq!(bed.platform.called(), ["notify Reminder: stretch"]);
    assert_eq!(reminders(&bed), Some((0, String::new())));
    assert!(s.tasks(true).is_empty());
    assert_eq!(s.tasks(false)[0].s("status"), "done");
    let events = bed.seen(EventKind::RemindersChanged).len();
    bed.time.advance(5000.0);
    s.arm(false);
    assert_eq!((bed.session.texts().len(), bed.time.armed()), (1, 0));
    assert_eq!(bed.seen(EventKind::RemindersChanged).len(), events);
}

#[test]
fn a_notify_failure_is_ignored() {
    let (bed, s) = started();
    *bed.platform.fail.lock() = Some(AlfredError::unsupported());
    remind(&s, 1, "x");
    bed.time.advance(60.0);
    assert_eq!(bed.session.texts().len(), 1);
}

#[test]
fn daily_rolls_forward() {
    let (bed, s) = started();
    add(&s, "daily", 1, "daily", "speak", "vitamins".into());
    bed.time.advance(60.0);
    assert_eq!(bed.session.texts().len(), 1);
    assert_eq!(s.tasks(true)[0].s("trigger_time"), iso(mins(1 + 1440)));
    bed.time.advance(86400.0);
    assert_eq!(bed.session.texts().len(), 2);
}

#[test]
fn missed_and_bad_tasks_at_boot_keep_unknown_fields() {
    let mut bed = TestBed::new();
    seed(
        &bed,
        json!([
            row("m0", mins(-30), "once"),
            row("m1", mins(-120), "once"),
            row("m2", mins(-120), "daily"),
            row("m3", mins(-10), "daily"),
            {"id": "bad", "status": "pending", "trigger_time": "soon"},
        ]),
    );
    let s = make(&mut bed);
    s.start();
    assert_eq!(bed.session.texts(), ["Missed reminder from 08:30: m0", "Missed reminder from 08:50: m3"]);
    let all = s.tasks(false);
    let get = |id: &str| all.iter().find(|t| t.s("id") == id).unwrap();
    assert_eq!((get("m0").s("status"), get("m1").s("status")), ("done", "missed"));
    assert_eq!((get("m2").s("status"), get("m2").s("trigger_time")), ("pending", &*iso(mins(1320))));
    assert_eq!(get("m3").s("trigger_time"), iso(mins(1430)));
    assert_eq!((get("bad").s("status"), get("bad").s("error")), ("failed", "Invalid trigger time."));
    assert_eq!(get("m0")["extra"], 1);
    bed.time.advance(3600.0);
    assert_eq!(bed.session.texts().len(), 2);
}

#[test]
fn a_macro_runs_only_after_yes() {
    let (bed, s) = started();
    add(&s, "scheduled macro", 1, "once", "macro", macro_text());
    bed.time.advance(60.0);
    assert!(typed(&bed).is_empty());
    assert!(bed.session.texts()[0].contains("Yes or No"));
    assert_eq!(bed.answer(true), "Pasted the scheduled text into Terminal.");
    assert_eq!(bed.platform.called(), ["focus_window Terminal", "paste_text make test", "press enter"]);
}

#[test]
fn a_macro_types_nothing_while_look_only_is_on() {
    let (bed, s) = started();
    add(&s, "scheduled macro", 1, "once", "macro", macro_text());
    bed.time.advance(60.0);
    bed.core.config.set("look_only", true.into()).unwrap();
    assert!(bed.answer(true).contains("Look only is on"));
    assert!(bed.platform.called().is_empty());
}

#[test]
fn a_refused_or_windowless_macro_never_types() {
    let (bed, s) = started();
    add(&s, "scheduled macro", 1, "once", "macro", macro_text());
    bed.time.advance(60.0);
    bed.answer(false);
    assert!(typed(&bed).is_empty());

    let mut bed = TestBed::new();
    bed.gate = Confirm::new(
        Bus::new(), // nobody shows confirmations
        bed.core.timers.clone(),
        bed.core.workers.clone(),
        30.0,
        Arc::new(|_| {}),
    );
    let s = make(&mut bed);
    s.start();
    add(&s, "scheduled macro", 1, "once", "macro", macro_text());
    bed.time.advance(60.0);
    assert!(typed(&bed).is_empty());
    assert!(bed.session.texts()[0].contains("did not run"));
    let task = &s.tasks(false)[0];
    assert_eq!(task.s("status"), "failed");
    assert!(task.s("error").contains("confirmation"));
}

#[test]
fn cancel_due_on_and_validation() {
    let (_bed, s) = started();
    let a = remind(&s, 5, "call Sam");
    add(&s, "daily", 10, "daily", "speak", "vitamins".into());
    assert_eq!(s.due_on(mins(0).date()).len(), 2);
    let later = s.due_on(mins(3 * 1440).date());
    assert_eq!(later.iter().map(|t| t.s("name")).collect::<Vec<_>>(), ["daily"]);
    assert_eq!((s.cancel(""), s.cancel("nothing like it")), (Ok(0), Ok(0)));
    assert_eq!((s.cancel(a.s("id")), s.cancel("VITAMINS")), (Ok(1), Ok(1)));
    assert!(s.tasks(true).is_empty());
    let err = |rec: &str, kind: &str, p: Value| s.add("x", mins(1), rec, kind, p).unwrap_err().say;
    assert_eq!(err("weekly", "speak", "a".into()), "A task repeats once or daily.");
    assert_eq!(err("once", "nap", "a".into()), "Unknown task type 'nap'.");
    assert_eq!(err("once", "macro", "not json".into()), "That task has no usable details.");
}

#[test]
fn without_start_nothing_is_armed_and_stop_disarms() {
    let mut bed = TestBed::new();
    let s = make(&mut bed);
    remind(&s, 1, "x");
    assert_eq!((bed.time.armed(), reminders(&bed)), (0, Some((1, "x at 09:01".into()))));
    s.start();
    assert_eq!(bed.time.armed(), 1);
    s.stop();
    remind(&s, 2, "y");
    assert_eq!(bed.time.armed(), 0);
    bed.time.advance(600.0);
    assert!(bed.session.texts().is_empty());
}

#[test]
fn a_job_is_given_to_the_model_with_its_tools() {
    let (bed, s) = started();
    add(&s, "scheduled job", 1, "daily", "job", "sum up the news".into());
    bed.time.advance(60.0);
    let said = bed.session.said.lock();
    let [prompt] = said.as_slice() else { panic!("{} prompts", said.len()) };
    assert_eq!((&*prompt.tag, &*prompt.text), ("SCHEDULED_JOB", "Scheduled job: sum up the news"));
    assert!(prompt.tools_allowed);
    assert_eq!(s.tasks(true).len(), 1, "again tomorrow");
}

#[test]
fn a_due_job_waits_for_the_link() {
    let (bed, s) = started();
    *bed.session.now.lock() = alfred_core::State::Offline;
    add(&s, "scheduled job", 1, "daily", "job", "sum up the news".into());
    remind(&s, 2, "tea");
    bed.time.advance(60.0);
    assert!(bed.session.texts().is_empty() && bed.platform.called().is_empty());
    bed.time.advance(60.0);
    assert_eq!(bed.session.texts(), ["Reminder: tea"], "it holds up nothing else");
    assert_eq!(bed.time.armed(), 1);
    *bed.session.parked.lock() = true; // asleep: a prompt wakes the link
    bed.time.advance(JOB_RETRY_S);
    assert_eq!(bed.session.texts()[1..], ["Scheduled job: sum up the news"]);
    assert_eq!(s.tasks(true)[0].s("trigger_time"), iso(mins(1 + 1440)));
}

#[test]
fn a_job_missed_by_more_than_an_hour_is_told_once_and_not_done() {
    let (bed, s) = started();
    *bed.session.now.lock() = alfred_core::State::Offline;
    add(&s, "scheduled job", 1, "daily", "job", "sum up the news".into());
    add(&s, "scheduled job", 1, "once", "job", "tidy up".into());
    bed.time.set_now(mins(90));
    bed.time.advance(60.0);
    let said = bed.session.said.lock().clone();
    let told: Vec<_> = said.iter().map(|p| (&*p.tag, &*p.text)).collect();
    let want = ["I missed the 09:01 job: sum up the news", "I missed the 09:01 job: tidy up"];
    assert_eq!(told, want.map(|text| ("ANNOUNCE", text)));
    assert_eq!(bed.platform.called()[0], "notify Missed job: sum up the news");
    bed.time.advance(7200.0);
    assert_eq!(bed.session.texts().len(), 2);
    let status: Vec<_> = s.tasks(false).iter().map(|t| t.s("status").to_owned()).collect();
    assert!(status.contains(&"missed".into()) && status.contains(&"pending".into()));
}
