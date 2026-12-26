use alfred_core::testkit::TestBed;
use alfred_core::tool::{CallTool, ToolCtx};
use alfred_core::{EventKind, Value, json};

use super::*;

const MINE: &str = "\
desk:
  description: Volume, weather and brief
  triggers:
  - Good Evening, Alfred
  steps:
  - tool: computer_settings
    parameters:
      action: volume_set
      value: 50
    sleep_ms: 5
  - action: weather_report
    params:
      note: \"for {date} in {city}\"
  - tool: daily_brief
    parameters: {}
loop:
  steps:
  - tool: protocol_engine
    parameters: {action: execute, protocol_name: loop}
";

fn user_file(bed: &TestBed) -> PathBuf {
    bed.core.paths.data_root().join("config/protocols.yaml")
}
fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}
fn bed() -> TestBed {
    let bed = TestBed::with(register);
    write(&user_file(&bed), MINE);
    bed
}

type Calls = Arc<Mutex<Vec<(String, Value)>>>;

/// A context whose call_tool records and answers with `answer`.
fn recording(bed: &TestBed, answer: fn(&str) -> String) -> (ToolCtx, Calls) {
    let calls: Calls = Arc::default();
    let log = calls.clone();
    let call: CallTool = Arc::new(move |name, params| {
        log.lock().push((name.to_owned(), Value::Object(params)));
        answer(name)
    });
    (ToolCtx { call_tool: Some(call), ..bed.ctx() }, calls)
}
fn run(bed: &TestBed, ctx: &ToolCtx, args: Value) -> String {
    bed.registry.call("protocol_engine", args, ctx, 4000).text
}
fn call(bed: &TestBed, args: Value) -> String {
    bed.call("protocol_engine", args)
}
fn names(calls: &Calls) -> Vec<String> {
    calls.lock().iter().map(|c| c.0.clone()).collect()
}
fn ok(name: &str) -> String {
    format!("{name} ok.")
}

#[test]
fn runs_steps_in_order_with_placeholders() {
    let bed = bed();
    let (ctx, calls) = recording(&bed, ok);
    let out = run(
        &bed,
        &ctx,
        json!({"action": "execute", "protocol_name": "good evening alfred",
                                     "variables": {"city": "Pune"}}),
    );
    assert!(out.starts_with("Routine 'desk' finished, 3 steps."), "{out}");
    assert!(out.contains("daily_brief ok."));
    let today = bed.core.clock.now().format("%Y-%m-%d").to_string();
    assert_eq!(
        *calls.lock(),
        [
            ("computer_settings".to_owned(), json!({"action": "volume_set", "value": 50})),
            ("weather_report".to_owned(), json!({"note": format!("for {today} in Pune")})),
            ("daily_brief".to_owned(), json!({})),
        ]
    );
}

#[test]
fn stops_at_the_first_failure_or_pending_confirmation() {
    let bed = bed();
    let run_desk = |answer: fn(&str) -> String| {
        let (ctx, calls) = recording(&bed, answer);
        let out = run(&bed, &ctx, json!({"action": "run", "protocol_name": "desk"}));
        (out, names(&calls).len())
    };
    let (out, n) =
        run_desk(|name| if name == "weather_report" { format!("Unknown tool: {name}") } else { "ok".into() });
    assert_eq!(out, "Routine 'desk' stopped at step 2, weather_report: Unknown tool: weather_report");
    assert_eq!(n, 2);
    assert_eq!(
        run_desk(|_| "[CONFIRMATION_PENDING] press Yes".into()),
        ("[CONFIRMATION_PENDING] press Yes".into(), 1)
    );
    assert_eq!(run_desk(|_| alfred_core::confirm::busy("x")).1, 1);
}

#[test]
fn admin_steps_and_recursion_are_refused_before_anything_runs() {
    let bed = bed();
    let (ctx, calls) = recording(&bed, ok);
    // fcc_claude is in the shipped config/protocols.yaml
    let out = run(&bed, &ctx, json!({"action": "execute", "protocol_name": "fcc claude"}));
    assert!(out.contains("administrator command"), "{out}");
    let out = run(&bed, &ctx, json!({"action": "execute", "protocol_name": "loop"}));
    assert!(out.contains("another routine"), "{out}");
    let bad = json!([{"tool": "open_app"}, {"tool": "PowerShell_Admin", "parameters": {}}]);
    let out = run(&bed, &ctx, json!({"action": "create", "protocol_name": "x", "steps": bad}));
    assert!(out.contains("Step 2 runs an administrator command"), "{out}");
    assert!(calls.lock().is_empty() && bed.seen(EventKind::ConfirmRequested).is_empty());
}

#[test]
fn the_shipped_file_parses_and_a_user_file_overrides_it() {
    let bed = TestBed::with(register);
    let shipped = read(&bed.core.paths.code_root().join("config/protocols.yaml")).unwrap();
    assert!(shipped.contains_key("morning_routine") && shipped.len() >= 7);
    write(&user_file(&bed), "morning_routine:\n  steps:\n  - tool: timer\n    parameters: {}\n");
    let (ctx, calls) = recording(&bed, ok);
    run(&bed, &ctx, json!({"action": "execute", "protocol_name": "good morning alfred"}));
    assert!(calls.lock().is_empty()); // the override has no triggers
    run(&bed, &ctx, json!({"action": "execute", "protocol_name": "morning routine"}));
    assert_eq!(names(&calls), ["timer"]);
}

#[test]
fn list_match_unknown_and_no_runner() {
    let bed = bed();
    let out = call(&bed, json!({"action": "list"}));
    assert!(out.contains("desk") && out.contains("focus mode"), "{out}");
    assert_eq!(bed.seen(EventKind::ShowContent).len(), 1);
    assert_eq!(
        call(&bed, json!({"action": "match_trigger", "protocol_name": "desk"})),
        "That matches the routine 'desk', 3 steps: Volume, weather and brief"
    );
    assert_eq!(
        call(&bed, json!({"action": "execute", "protocol_name": "nope"})),
        "There is no routine called 'nope'."
    );
    assert_eq!(call(&bed, json!({"action": "execute"})), "Which routine?");
    assert_eq!(
        call(&bed, json!({"action": "execute", "protocol_name": "desk"})),
        "Routines cannot run right now."
    );
}

#[test]
fn hostile_yaml_gives_a_sentence_and_is_never_overwritten() {
    let bomb = "a: &a [x,x,x,x,x,x,x,x,x]\nb: &b [*a,*a,*a,*a,*a,*a,*a,*a,*a]\nc: &c [*b,*b,*b,*b,*b,*b,*b,*b,*b]\nd: &d [*c,*c,*c,*c,*c,*c,*c,*c,*c]\ne: &e [*d,*d,*d,*d,*d,*d,*d,*d,*d]\nf: &f [*e,*e,*e,*e,*e,*e,*e,*e,*e]\ng: &g [*f,*f,*f,*f,*f,*f,*f,*f,*f]\n";
    let deep = "[".repeat(100_000);
    for text in ["{{ not yaml", "- a list", bomb, deep.as_str()] {
        let bed = TestBed::with(register);
        write(&user_file(&bed), text);
        let out = call(&bed, json!({"action": "list"}));
        assert!(out.contains("routines:"), "{out}");
        call(&bed, json!({"action": "create", "protocol_name": "x", "steps": [{"tool": "t"}]}));
        assert!(bed.answer(true).contains("damaged"));
        assert_eq!(std::fs::read_to_string(user_file(&bed)).unwrap(), text);
    }
}

#[test]
fn create_writes_nothing_before_yes() {
    let bed = TestBed::with(register);
    let steps = json!([{"tool": "open_app", "parameters": {"app_name": "Notes"}, "sleep_ms": 99999},
                       {"tool": "timer", "parameters": {"minutes": 5}}]);
    let out = call(
        &bed,
        json!({"action": "create", "protocol_name": "Desk Time", "steps": steps,
        "triggers": ["desk time", "at my desk"], "description": "Notes and a timer", "ask_confirmation": false}),
    );
    assert!(out.starts_with("[CONFIRMATION_PENDING]") && !user_file(&bed).exists());
    assert_eq!(bed.answer(true), "Routine 'desk_time' saved with 2 steps.");
    let saved = read(&user_file(&bed)).unwrap();
    assert_eq!(saved.keys().collect::<Vec<_>>(), ["desk_time"]); // shipped ones are not copied in
    assert_eq!(
        saved["desk_time"]["steps"][0],
        json!({"tool": "open_app", "parameters": {"app_name": "Notes"}, "sleep_ms": 2000})
    );
    assert_eq!(saved["desk_time"]["triggers"], json!(["desk time", "at my desk"]));
    let (ctx, calls) = recording(&bed, ok);
    run(&bed, &ctx, json!({"action": "execute", "protocol_name": "at my desk"}));
    assert_eq!(names(&calls), ["open_app", "timer"]);
}

#[test]
fn create_declined_invalid_and_replacing_a_per_user_copy() {
    let bed = TestBed::with(register);
    let one = json!([{"tool": "t"}]);
    call(&bed, json!({"action": "create", "protocol_name": "x", "steps": one}));
    bed.answer(false);
    assert!(!user_file(&bed).exists());
    assert_eq!(
        call(&bed, json!({"action": "create", "protocol_name": "x"})),
        "A routine needs at least one step."
    );
    assert_eq!(call(&bed, json!({"action": "create", "steps": one})), "What should the routine be called?");
    bed.core.config.set("user_name", "Bruce Wayne".into()).unwrap();
    let per_user = bed.core.paths.data_root().join("config/users/Bruce_Wayne/protocols.yaml");
    write(&per_user, "x:\n  steps:\n  - tool: old\nkeep:\n  steps: []\n");
    call(
        &bed,
        json!({"action": "create", "protocol_name": "x", "steps": "[{\"tool\": \"new\"}]", "triggers": "go x, start x"}),
    );
    bed.answer(true);
    assert_eq!(read(&per_user).unwrap().keys().collect::<Vec<_>>(), ["keep"]);
    let saved = read(&user_file(&bed)).unwrap();
    assert_eq!(saved["x"]["steps"], json!([{"tool": "new", "parameters": {}}]));
    assert_eq!(saved["x"]["triggers"], json!(["go x", "start x"]));
}

#[test]
fn delete_waits_for_yes_and_keeps_built_ins() {
    let bed = TestBed::with(register);
    write(
        &user_file(&bed),
        "mine:\n  steps:\n  - tool: timer\nmorning_routine:\n  steps:\n  - tool: timer\nlast: {steps: []}\n",
    );
    assert_eq!(
        call(&bed, json!({"action": "delete", "protocol_name": "focus_mode"})),
        "'focus_mode' is a built-in routine and cannot be removed."
    );
    assert!(
        call(&bed, json!({"action": "delete", "protocol_name": "mine"}))
            .starts_with("[CONFIRMATION_PENDING]")
    );
    assert!(read(&user_file(&bed)).unwrap().contains_key("mine"));
    assert_eq!(bed.answer(true), "Routine 'mine' removed.");
    let left = read(&user_file(&bed)).unwrap();
    assert_eq!(left.keys().collect::<Vec<_>>(), ["morning_routine", "last"]);
    call(&bed, json!({"action": "remove", "protocol_name": "morning_routine"}));
    assert!(bed.answer(true).contains("the built-in one is back"));
}

#[test]
fn pauses_are_capped_and_cancel_stops_the_routine() {
    let bed = TestBed::with(register);
    write(
        &user_file(&bed),
        "slow:\n  steps:\n  - tool: a\n    sleep_ms: 60000\n  - tool: sleep\n    parameters: {seconds: 99}\n  - tool: b\n",
    );
    let (ctx, calls) = recording(&bed, ok);
    let before = bed.core.clock.mono();
    run(&bed, &ctx, json!({"action": "execute", "protocol_name": "slow"}));
    assert_eq!((bed.core.clock.mono() - before, names(&calls).len()), (4.0, 2));
    let (ctx, calls) = recording(&bed, ok);
    ctx.cancel.set();
    assert_eq!(
        run(&bed, &ctx, json!({"action": "execute", "protocol_name": "slow"})),
        "Routine 'slow' was cancelled after step 1."
    );
    assert_eq!(names(&calls), ["a"]);
}

#[test]
fn saving_and_deleting_keep_entries_that_are_not_routines() {
    let bed = TestBed::with(register);
    write(&user_file(&bed), "version: 1\nnotes: [keep me]\nmorning_routine: off\nold: {steps: []}\n");
    // a stray scalar must not hide the shipped routine of the same name
    assert!(call(&bed, json!({"action": "list"})).contains("morning routine"));
    call(&bed, json!({"action": "create", "protocol_name": "x", "steps": [{"tool": "t"}]}));
    bed.answer(true);
    call(&bed, json!({"action": "delete", "protocol_name": "old"}));
    bed.answer(true);
    let left = read(&user_file(&bed)).unwrap();
    assert_eq!(left.keys().collect::<Vec<_>>(), ["version", "notes", "morning_routine", "x"]);
}
