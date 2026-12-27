use super::*;
use alfred_core::bus::{Event, EventKind};
use alfred_core::testkit::{InlineWorkers, TestBed};
use alfred_core::time::RealWorkers;
use alfred_core::tool::{Scheduling, string};
use alfred_core::{Args, Res, Tool, json};
use std::sync::atomic::{AtomicU64, Ordering};

type Late = Arc<Mutex<Vec<(String, String)>>>;
struct Rig {
    d: Arc<Dispatcher>,
    runs: Arc<Mutex<Vec<String>>>,
    ctxs: Arc<Mutex<Vec<ToolCtx>>>,
    late: Late,
    ids: AtomicU64,
    bed: TestBed,
}
type Run = fn(&Args, &ToolCtx) -> Res<ToolResult>;

/// A tool that counts its runs.
fn rig(threads: bool, tools: Vec<(Tool, Run)>) -> Rig {
    let bed = TestBed::new();
    let runs: Arc<Mutex<Vec<String>>> = Arc::default();
    let mut registry = Registry::new();
    for (mut spec, run) in tools {
        let (log, name) = (runs.clone(), spec.name);
        let made = Tool::new(name, "d", move |a, c| {
            log.lock().push(name.into());
            run(a, c)
        });
        let made = made.timeout(spec.timeout_s).repeat(spec.repeat).param("q", string("q"));
        let made = if spec.blocking { made } else { made.non_blocking() };
        spec = if spec.once_per_request { made.once_per_request() } else { made };
        registry.add(if name.starts_with("idle") { spec.scheduling(Scheduling::WhenIdle) } else { spec });
    }
    let (ctxs, late): (Arc<Mutex<Vec<ToolCtx>>>, Late) = Default::default();
    let (made, told, ctx) = (ctxs.clone(), late.clone(), Mutex::new(bed.ctx()));
    let d = Dispatcher::new(
        Arc::new(registry),
        if threads { Arc::new(RealWorkers) } else { Arc::new(InlineWorkers) },
        &Tunables::default(),
        Box::new(move || {
            let fresh = ToolCtx { cancel: Default::default(), ..ctx.lock().clone() };
            made.lock().push(fresh.clone());
            fresh
        }),
        Arc::new(move |n, r, _| told.lock().push((n.into(), r.text))),
    );
    Rig { d, runs, ctxs, late, ids: AtomicU64::new(1), bed }
}
fn tool(name: &'static str) -> Tool {
    Tool::new(name, "d", |_, _| Ok(""))
}
fn ok(_: &Args, _: &ToolCtx) -> Res<ToolResult> {
    Ok("fine".into())
}
fn call(id: &str, name: &str, args: Value) -> ToolCall {
    ToolCall { id: id.into(), name: name.into(), args: args.as_object().cloned().unwrap_or_default() }
}
impl Rig {
    fn call(&self, name: &str, args: Value, epoch: u64) -> ToolReply {
        let id = format!("id{}", self.ids.fetch_add(1, Ordering::Relaxed));
        self.d.run(call(&id, name, args), epoch)
    }
    /// Waits for a worker thread, at most 2 s.
    fn until(&self, what: impl Fn(&Self) -> bool) {
        for _ in 0..2000 {
            if what(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("it never happened");
    }
}

#[test]
fn d1_unknown_tool() {
    let r = rig(false, vec![]);
    let unknown = ToolReply { failed: true, ..ToolReply::plain("Unknown tool: nope", None) };
    assert_eq!(r.call("nope", json!({}), 1), unknown);
    assert_eq!(r.d.suppressed_streak(), 1);
}

#[test]
fn d2_no_tools_during_an_app_prompt() {
    let r = rig(false, vec![(tool("brief"), ok)]);
    let refused = r.d.start(call("a", "brief", json!({})), 1, false, Box::new(|_| panic!("it ran")));
    let Started::Refused(reply) = refused else { panic!("it ran") };
    assert_eq!(reply, ToolReply::plain(NO_TOOL, SILENT));
    assert!(r.call("brief", json!({}), 1).executed); // it did not use up the real call
}

#[test]
fn d3_a_new_epoch_clears_the_ledger() {
    let r = rig(false, vec![(tool("brief").once_per_request(), ok)]);
    let ran: Vec<bool> = [1, 1, 2, 2].map(|e| r.call("brief", json!({}), e).executed).into();
    assert_eq!(ran, [true, false, true, false]);
}

#[test]
fn d4_twelve_calls_per_epoch() {
    let r = rig(false, vec![(tool("lookup"), ok)]);
    let replies: Vec<ToolReply> = (0..14).map(|i| r.call("lookup", json!({"q": i}), 1)).collect();
    assert_eq!(replies.iter().filter(|x| x.executed).count(), 12);
    assert_eq!(replies[12], ToolReply::plain(TOO_MANY, None)); // he should speak, not stay silent
    assert!(r.call("lookup", json!({"q": "new"}), 2).executed);
}

#[test]
fn a_repeated_failure_is_still_a_failure() {
    let lost: Run = |_, _| Err(alfred_core::AlfredError::user("There is no order 7."));
    let r = rig(false, vec![(tool("task"), lost), (tool("search"), ok)]);
    let twice =
        |name: &str| [r.call(name, json!({}), 1), r.call(name, json!({}), 1)].map(|x| (x.executed, x.failed));
    assert_eq!(twice("task"), [(true, true), (false, true)]);
    assert_eq!(twice("search"), [(true, false), (false, false)]);
}

#[test]
fn d5_identical_calls_run_once() {
    let long: Run = |_, _| Ok("x".repeat(900).into());
    let brief: Run = |_, _| Ok("Rain at four.".into());
    let r = rig(
        false,
        vec![(tool("search"), ok), (tool("reader"), long), (tool("idle_brief").once_per_request(), brief)],
    );
    assert!(r.call("search", json!({"q": "Weather in Pune", "n": 3}), 1).executed);
    let same = r.call("search", json!({"n": 3, "q": "  weather in pune ", "z": null}), 1);
    assert!(!same.executed && same.text.starts_with("[ALREADY_DONE]"));
    assert!(r.call("search", json!({"q": "weather in delhi", "n": 3}), 1).executed);
    assert!(r.call("search", json!({"q": "weather in pune", "n": 4}), 1).executed);
    r.call("reader", json!({}), 1);
    let again = r.call("reader", json!({}), 1).text;
    assert!(again.ends_with(&format!("Result: {}", "x".repeat(300))));
    // the legacy loop: keyed by the name alone
    let first = r.call("idle_brief", json!({"mode": "morning"}), 1);
    assert_eq!((first.executed, first.scheduling), (true, Some("WHEN_IDLE")));
    for args in [json!({"mode": "morning"}), json!({"mode": "evening"}), json!({})] {
        let text = "[ALREADY_DONE] idle_brief already ran for this request. Result: Rain at four.";
        assert_eq!(r.call("idle_brief", args, 1), ToolReply::plain(text, SILENT));
    }
    assert_eq!(r.d.suppressed_streak(), 3);
    r.d.reset_streak();
    assert_eq!(r.d.suppressed_streak(), 0);
}

#[test]
fn d5_repeat_is_honoured_and_the_latest_result_is_told() {
    let count: Run = |_, c| Ok(format!("level {}", c.core.clock.mono()).into());
    let r = rig(false, vec![(tool("volume_up").repeat(3), count)]);
    let replies: Vec<ToolReply> = (0..5)
        .map(|_| {
            r.bed.time.advance(1.0);
            r.call("volume_up", json!({"q": "up"}), 1)
        })
        .collect();
    let ran: Vec<bool> = replies.iter().map(|x| x.executed).collect();
    assert_eq!(ran, [true, true, true, false, false]);
    assert!(replies[3].text.ends_with("Result: level 1003"));
}

#[test]
fn d6_timeout_then_late_result() {
    let slow: Run = |_, c| {
        let gate = c.services.ext::<std::sync::Barrier>()?;
        gate.wait();
        Ok("Build finished.".into())
    };
    let r = rig(true, vec![(tool("idle_build").timeout(0.02), slow), (tool("fast"), ok)]);
    r.bed.services.put_ext(Arc::new(std::sync::Barrier::new(2)));
    let reply = r.call("idle_build", json!({}), 1);
    assert_eq!(reply.text, "Still working on idle_build. I will tell you when it is done.");
    assert_eq!((reply.executed, reply.result, reply.scheduling), (true, None, Some("WHEN_IDLE")));
    let again = r.call("idle_build", json!({}), 1); // it must not start twice meanwhile
    assert!(!again.executed && again.text.contains("It is still running."));
    r.bed.services.ext::<std::sync::Barrier>().unwrap().wait();
    r.until(|r| !r.late.lock().is_empty());
    assert_eq!(*r.late.lock(), [("idle_build".to_owned(), "Build finished.".to_owned())]);
    assert!(r.call("idle_build", json!({}), 1).text.contains("Result: Build finished."));
    assert!(r.call("fast", json!({}), 1).executed);
    assert_eq!((r.late.lock().len(), r.runs.lock().len()), (1, 2));
}

#[test]
fn d7_scheduling() {
    let quiet: Run =
        |_, _| Ok(ToolResult { text: "Saved.".into(), silent: true, quiet_s: 2.0, ..Default::default() });
    let r = rig(false, vec![(tool("plain"), ok), (tool("idle"), ok), (tool("idle_quiet"), quiet)]);
    assert_eq!(r.call("plain", json!({}), 1).scheduling, None);
    assert_eq!(r.call("idle", json!({}), 1).scheduling, Some("WHEN_IDLE"));
    let reply = r.call("idle_quiet", json!({}), 1);
    assert_eq!((reply.scheduling, reply.text.as_str()), (SILENT, "Saved."));
    assert_eq!(reply.result.map(|r| r.quiet_s), Some(2.0));
}

#[test]
fn d8_the_streak_counts_consecutive_refusals() {
    let r = rig(false, vec![(tool("a"), ok), (tool("b"), ok)]);
    r.call("a", json!({}), 1);
    r.call("a", json!({}), 1);
    r.call("nope", json!({}), 1);
    assert_eq!(r.d.suppressed_streak(), 2);
    r.call("b", json!({}), 1); // an executed call resets it
    assert_eq!(r.d.suppressed_streak(), 0);
}

#[test]
fn errors_are_text_and_every_call_has_its_own_context() {
    let r = rig(false, vec![(tool("boom"), |_, _| Err(alfred_core::AlfredError::internal("disk on fire")))]);
    let reply = r.call("boom", json!({"q": 1}), 1);
    assert!(reply.executed && reply.text == "Tool 'boom' failed: disk on fire");
    r.call("boom", json!({"q": 2}), 1);
    let ctxs = r.ctxs.lock();
    ctxs[0].cancel.set();
    assert!(ctxs.len() == 2 && !ctxs[1].cancel.is_set());
}

#[test]
fn a_cancelled_call_stops_and_nobody_is_told() {
    let slow: Run = |_, c| {
        c.cancel.wait(5.0);
        Ok("cancelled work".into())
    };
    let r = rig(true, vec![(tool("slow").timeout(0.01), slow)]);
    let Started::Running(ticket) = r.d.start(call("x", "slow", json!({})), 1, true, Box::new(|_| {})) else {
        panic!("refused")
    };
    assert!(ticket.give_up().is_some_and(|x| x.text.starts_with("Still working on slow")));
    assert!(ticket.give_up().is_none());
    ticket.cancel();
    r.until(|r| r.d.guard.lock().alive == 0);
    assert!(r.late.lock().is_empty());
}

#[test]
fn a_job_the_user_stops_after_its_timeout_is_still_reported() {
    let job: Run = |_, c| {
        let _job = alfred_core::job::Working::steps(c, "slow", "x");
        c.cancel.wait(5.0);
        Ok("Stopped after 3 steps.".into())
    };
    let r = rig(true, vec![(tool("slow").timeout(0.01), job)]);
    assert!(r.call("slow", json!({}), 1).text.starts_with("Still working on slow"));
    let id = || {
        r.bed.seen(EventKind::Job).into_iter().find_map(|e| match e {
            Event::Job { id, step: Some(_), .. } => Some(id),
            _ => None,
        })
    };
    r.until(|_| id().is_some());
    r.bed.core.bus.publish(Event::StopJob { id: id().unwrap() });
    r.until(|r| r.d.guard.lock().alive == 0);
    assert_eq!(*r.late.lock(), [("slow".to_owned(), "Stopped after 3 steps.".to_owned())]);
}

#[test]
fn twelve_threads_at_most_and_a_call_cancelled_in_the_queue_never_runs() {
    let hold: Run = |_, c| {
        c.cancel.wait(5.0);
        Ok("held".into())
    };
    let r = rig(true, vec![(tool("hold"), hold), (tool("send"), ok)]);
    let start = |name: &str, i: u64, epoch: u64| match r.d.start(
        call("x", name, json!({"q": i})),
        epoch,
        true,
        Box::new(|_| {}),
    ) {
        Started::Running(ticket) => ticket,
        Started::Refused(reply) => panic!("{}", reply.text),
    };
    let held: Vec<Ticket> = (0..12).map(|i| start("hold", i, 1)).collect();
    r.until(|r| r.runs.lock().len() == 12);
    let queued = start("send", 0, 2);
    let waiting = {
        let g = r.d.guard.lock();
        (g.alive, g.queue.len())
    };
    assert_eq!(waiting, (12, 1));
    queued.cancel();
    held.iter().for_each(Ticket::cancel);
    r.until(|r| r.d.guard.lock().alive == 0);
    assert_eq!((r.runs.lock().len(), r.d.suppressed_streak()), (12, 0));
    assert!(r.call("send", json!({"q": 0}), 2).executed); // the call is forgotten, not refused
}

#[test]
fn the_chat_log_has_every_call_and_no_password() {
    let refuse: Run = |_, _| Ok("That is a password field. Please type the password yourself.".into());
    let r = rig(
        false,
        vec![
            (tool("lookup"), ok),
            (tool("job").non_blocking(), ok),
            (tool("form"), refuse),
            (tool("computer_control"), ok),
        ],
    );
    let paths = &r.bed.core.paths;
    alfred_core::logging::setup(paths, Arc::new(Vec::new), false).unwrap();
    r.call("lookup", json!({"q": "tea"}), 1);
    r.call("lookup", json!({"q": "tea"}), 1);
    r.call("job", json!({"q": "long"}), 1);
    r.call("form", json!({"q": "hunter2"}), 1);
    r.call("computer_control", json!({"text": "hunter2"}), 1);
    let log = std::fs::read_to_string(paths.log_dir().join("chat.log")).unwrap();
    for line in [
        r#" tool lookup: {"q":"tea"} -> fine"#,
        " tool lookup: refused: [ALREADY_DONE] lookup already ran",
        r#" tool job: {"q":"long"} started"#,
        r#" tool job: {"q":"long"} -> fine"#,
        " tool form: (hidden) -> That is a password field.",
        r#" tool computer_control: {"text":"(hidden)"} -> fine"#,
    ] {
        assert!(log.contains(line), "{line} is not in\n{log}");
    }
    assert!(!log.contains("hunter2"));
}
