use super::*;
use alfred_core::Res;
use alfred_core::bus::EventKind;
use alfred_core::config::BACKUP_MODELS;
use alfred_core::net::Body;
use alfred_core::testkit::{FakeTime, TestBed};

// the backups as they come; the model for quick answers is the first of them
const FAST: &[&str] =
    &["gemini-3.5-flash-lite", "gemini-3.1-flash-lite", "gemini-flash-lite-latest", "gemini-flash-latest"];
const SMART: &[&str] = FAST;
const SEARCH: &[&str] = FAST;
const STEPS: &[&str] = &["gemini-3-flash-preview", FAST[0], FAST[1], FAST[2], FAST[3]];

fn bed() -> (TestBed, Gemini) {
    let bed = TestBed::new();
    bed.core.config.set("gemini_api_key", "test-key".into()).unwrap();
    let g = Gemini::new(&bed.core);
    (bed, g)
}
fn says(bed: &TestBed, model: &str, text: &str) {
    let parts = json!([{"text": "hmm", "thought": true}, {"text": text}]);
    bed.net.on_json(&format!("/{model}:"), json!({"candidates": [{"content": {"parts": parts}}]}));
}
fn fails(bed: &TestBed, models: &[&str], status: u16, body: &str) {
    models.iter().for_each(|m| bed.net.on_bytes(&format!("/{m}:"), status, body.as_bytes()));
}
/// The models asked since the last call.
fn asked(bed: &TestBed) -> Vec<String> {
    let sent = std::mem::take(&mut *bed.net.sent.lock());
    let name = |r: &Req| r.url.split("/models/").nth(1).unwrap().split(':').next().unwrap().to_owned();
    sent.iter().map(name).collect()
}
fn own(models: &[&str]) -> Vec<String> {
    models.iter().map(|m| m.to_string()).collect()
}
/// The setting that holds this model.
fn backup(model: &str) -> &'static str {
    BACKUP_MODELS.iter().find(|b| b.1 == model).unwrap().0
}
fn text(g: &Gemini) -> Option<String> {
    g.text(&Ask::fast("q"))
}

#[test]
fn first_rung_answers_with_parts_and_min_timeout() {
    let (bed, g) = bed();
    says(&bed, FAST[0], " hello ");
    let ask = Ask::fast("hi").part(vec![0xff, 0xd8], "image/jpeg");
    assert_eq!(g.text(&ask.clone().timeout(1.0)).as_deref(), Some("hello"));
    g.text(&ask.timeout(45.0));
    let sent = bed.net.sent.lock();
    assert_eq!((sent[0].timeout_s, sent[1].timeout_s), (10.0, 45.0));
    assert_eq!(
        sent[0].url,
        "https://generativelanguage.googleapis.com/v1beta/models/gemini-3.5-flash-lite:generateContent"
    );
    assert_eq!(sent[0].headers, [("x-goog-api-key".to_owned(), "test-key".to_owned())]);
    let parts = json!([{"inlineData": {"data": "/9g=", "mimeType": "image/jpeg"}}, {"text": "hi"}]);
    assert_eq!(sent[0].body, Body::Json(json!({"contents": [{"role": "user", "parts": parts}]})));
}

#[test]
fn ladder_falls_back_and_rests_quota_and_missing_models() {
    let (bed, g) = bed();
    fails(&bed, &FAST[..1], 429, "{}");
    fails(&bed, &FAST[1..2], 404, "model is no longer available");
    says(&bed, FAST[2], "third");
    assert_eq!(text(&g).as_deref(), Some("third"));
    assert_eq!((asked(&bed), g.answered()), (own(&FAST[..3]), Some(FAST[2].into())));
    text(&g);
    assert_eq!(asked(&bed), FAST[2..3]);
    bed.time.advance(301.0);
    says(&bed, FAST[0], "back");
    assert_eq!(text(&g).as_deref(), Some("back"));
}

#[test]
fn other_errors_do_not_rest_a_model() {
    let (bed, g) = bed();
    fails(&bed, &FAST[..1], 504, "timed out after 14290 ms, id 84041");
    bed.net.on_error(FAST[1], "I could not reach it.");
    says(&bed, FAST[2], "ok");
    for _ in 0..2 {
        assert_eq!(text(&g).as_deref(), Some("ok"));
        assert_eq!(asked(&bed), FAST[..3]);
    }
}

#[test]
fn everything_failing_is_none() {
    let (bed, g) = bed();
    fails(&bed, SMART, 500, "{}");
    assert_eq!((g.text(&Ask::smart("q")), g.trouble()), (None, None));
    assert_eq!(asked(&bed), SMART);
    for body in ["", "{}", "[]", r#"{"candidates": []}"#] {
        fails(&bed, FAST, 200, body);
        assert_eq!(text(&g), None);
    }
}

#[test]
fn all_resting_makes_no_request_and_says_why() {
    let (bed, g) = bed();
    fails(&bed, FAST, 429, r#"{"error": {"details": [{"retryDelay": "119s"}]}}"#);
    for _ in 0..2 {
        assert_eq!((text(&g), g.json(&Ask::fast("q"))), (None, None));
        let said = "The Gemini quota is used up for the moment. Try again in about 2 minutes.";
        assert_eq!(g.trouble().as_deref(), Some(said));
    }
    assert_eq!(asked(&bed), FAST); // once each
    bed.time.advance(117.0);
    says(&bed, FAST[0], "back");
    assert_eq!((text(&g).as_deref(), g.trouble()), (Some("back"), None)); // free in 3 s: tried anyway
}

#[test]
fn an_overloaded_model_rests_longer_each_time_until_it_answers() {
    let (bed, g) = bed();
    fails(&bed, &FAST[..1], 503, "{}");
    says(&bed, FAST[1], "ok");
    for rest in [20.0, 40.0] {
        text(&g);
        assert_eq!(asked(&bed), FAST[..2]);
        bed.time.advance(rest - 1.0);
        text(&g);
        assert_eq!(asked(&bed), FAST[1..2]);
        bed.time.advance(2.0);
    }
    says(&bed, FAST[0], "back");
    text(&g);
    assert!(g.limits.lock().busy.is_empty());
}

#[test]
fn the_users_model_comes_first() {
    let (bed, g) = bed();
    bed.core.config.set("model_fast", "gemini-3.5-flash".into()).unwrap();
    fails(&bed, &["gemini-3.5-flash"], 400, "{}");
    says(&bed, FAST[0], "ok");
    assert_eq!(text(&g).as_deref(), Some("ok"));
    assert_eq!(asked(&bed), ["gemini-3.5-flash", FAST[0]]);
    bed.core.config.set("model_fast", FAST[1].into()).unwrap();
    fails(&bed, &FAST[1..2], 400, "{}");
    text(&g);
    assert_eq!(asked(&bed), [FAST[1], FAST[0]]); // not twice
}

#[test]
fn two_timed_out_rungs_end_the_walk() {
    struct Slow(Arc<FakeTime>, Mutex<usize>);
    impl Net for Slow {
        fn send(&self, _: &Req) -> Res<Resp> {
            self.0.advance(20.0);
            *self.1.lock() += 1;
            alfred_core::bail!("timed out")
        }
    }
    let (bed, mut g) = bed();
    let slow = Arc::new(Slow(bed.time.clone(), Mutex::new(0)));
    g.net = slow.clone();
    assert_eq!((text(&g), *slow.1.lock()), (None, 2));
}

#[test]
fn a_step_leaves_a_hung_model_for_the_next_and_thinks_first() {
    struct Hangs(Arc<FakeTime>, Mutex<Vec<Req>>);
    impl Net for Hangs {
        fn send(&self, req: &Req) -> Res<Resp> {
            self.0.advance(req.timeout_s);
            self.1.lock().push(req.clone());
            alfred_core::bail!("timed out")
        }
    }
    let (bed, mut g) = bed();
    let hangs = Arc::new(Hangs(bed.time.clone(), Mutex::default()));
    g.net = hangs.clone();
    assert_eq!(g.json(&Ask::steps("q")), None);
    let sent = std::mem::take(&mut *hangs.1.lock());
    assert_eq!((sent.len(), sent[0].timeout_s), (3, STEP_TIMEOUT_S)); // 36 s in all
    let Body::Json(body) = &sent[0].body else { panic!() };
    assert_eq!(body["generationConfig"]["thinkingConfig"], json!({"thinkingLevel": "medium"}));
    g.net = bed.net.clone();
    says(&bed, STEPS[3], "{}"); // the others rest
    assert_eq!(g.json(&Ask::steps("q")), Some(json!({})));
    assert_eq!(asked(&bed), STEPS[3..4]);
}

#[test]
fn a_model_that_hangs_leaves_time_for_a_backup() {
    /// The first model asked takes all its time; the next answers.
    struct Hangs(Arc<FakeTime>, Arc<dyn Net>, Mutex<Vec<f64>>);
    impl Net for Hangs {
        fn send(&self, req: &Req) -> Res<Resp> {
            self.2.lock().push(req.timeout_s);
            if self.2.lock().len() > 1 {
                return self.1.send(req);
            }
            self.0.advance(req.timeout_s);
            alfred_core::bail!("timed out")
        }
    }
    for (ask, want) in
        [(10.0, [10.0, 10.0]), (20.0, [20.0, 10.0]), (60.0, [60.0, 30.0]), (180.0, [180.0, 180.0])]
    {
        let (bed, mut g) = bed();
        says(&bed, FAST[1], "ok");
        let hangs = Arc::new(Hangs(bed.time.clone(), bed.net.clone(), Mutex::default()));
        g.net = hangs.clone();
        assert_eq!(g.text(&Ask::smart("q").timeout(ask)).as_deref(), Some("ok"));
        assert_eq!(*hangs.2.lock(), want);
        text(&g);
        assert_eq!(asked(&bed), [FAST[1], FAST[1]], "the first one rests");
    }
    let (bed, g) = bed();
    FAST[1..].iter().for_each(|m| bed.core.config.set(backup(m), "".into()).unwrap());
    says(&bed, FAST[0], "ok");
    g.text(&Ask::smart("q").timeout(60.0));
    assert_eq!(bed.net.sent.lock()[0].timeout_s, 60.0, "no backup: all the time for the one");
}

#[test]
fn a_dead_connection_does_not_close_the_door() {
    struct Dead(Arc<FakeTime>, Mutex<usize>);
    impl Net for Dead {
        fn send(&self, req: &Req) -> Res<Resp> {
            self.0.advance(req.timeout_s);
            *self.1.lock() += 1;
            alfred_core::bail!("timed out")
        }
    }
    for backups in [true, false] {
        let (bed, mut g) = bed();
        if !backups {
            BACKUP_MODELS.iter().for_each(|b| bed.core.config.set(b.0, "".into()).unwrap());
        }
        let dead = Arc::new(Dead(bed.time.clone(), Mutex::default()));
        g.net = dead.clone();
        for _ in 0..4 {
            assert_eq!(text(&g), None);
        }
        let said = g.trouble().unwrap();
        assert!(said.starts_with("Gemini is not answering"), "{said}");
        g.net = bed.net.clone(); // the connection is back
        FAST.iter().for_each(|m| says(&bed, m, "ok"));
        assert_eq!((text(&g).as_deref(), g.trouble()), (Some("ok"), None));
        assert_eq!((asked(&bed).len(), bed.seen(EventKind::QuotaUsedUp).len()), (1, 0));
    }
}

/// The first model is made to answer 429 here; the next one is real. The key comes from this checkout's
/// config. One call, unless that model is out of quota too.
#[test]
#[ignore = "asks the real model"]
fn a_real_backup_answers() {
    struct First429(alfred_core::net::RealNet, String);
    impl Net for First429 {
        fn send(&self, req: &Req) -> Res<Resp> {
            let first = req.url.contains(&format!("/{}:", self.1));
            let sent = if first { None } else { Some(self.0.send(req)?) };
            Ok(sent.unwrap_or_else(|| Resp { status: 429, ..Default::default() }))
        }
    }
    let mut bed = TestBed::new();
    let core = Arc::get_mut(&mut bed.core).unwrap();
    alfred_core::net::init_tls();
    let keys = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/api_keys.json");
    core.config = Arc::new(Config::new(keys, None));
    let first = core.config.models("steps")[0].clone();
    core.net = Arc::new(First429(alfred_core::net::RealNet::new(), first.clone()));
    let g = Gemini::new(&bed.core);
    let answer = g.json(&Ask::steps(r#"Reply with this JSON object: {"ok": true}"#));
    println!("answered: {:?} trouble: {:?}", g.answered(), g.trouble());
    assert_eq!(answer, Some(json!({"ok": true})));
    assert!(g.answered().is_some_and(|m| m != first));
}

#[test]
fn lite_mode_takes_the_lightest_model_and_thinks_less() {
    let (bed, g) = bed();
    bed.core.config.set("model_steps", "gemini-3.8-flash".into()).unwrap();
    bed.core.config.set("lite_mode", true.into()).unwrap();
    says(&bed, FAST[0], "{}");
    for ask in [Ask::steps("q"), Ask::plan("q")] {
        assert_eq!(g.json(&ask), Some(json!({})));
    }
    let Body::Json(body) = bed.net.sent.lock()[0].body.clone() else { panic!() };
    assert_eq!(body["generationConfig"]["thinkingConfig"]["thinkingLevel"], "low");
    assert_eq!(asked(&bed), [FAST[0], FAST[0]]);
}

#[test]
fn only_a_quota_that_is_used_up_is_told() {
    let (bed, g) = bed();
    let told = |bed: &TestBed| bed.seen(EventKind::QuotaUsedUp).len();
    fails(&bed, FAST, 503, "{}");
    text(&g);
    bed.time.advance(200.0);
    fails(&bed, FAST, 429, "{}");
    g.search("q", 20.0); // it has a quota of its own
    assert_eq!(told(&bed), 0);
    text(&g);
    assert_eq!(told(&bed), 1);
}

#[test]
fn a_watch_sends_medium_pictures() {
    let (bed, g) = bed();
    says(&bed, FAST[0], "{}");
    g.json(&Ask::fast("q").medium_pictures());
    let Body::Json(body) = &bed.net.sent.lock()[0].body else { panic!() };
    assert_eq!(body["generationConfig"]["mediaResolution"], "MEDIA_RESOLUTION_MEDIUM");
}

#[test]
fn json_asks_for_json_and_tolerates_fences() {
    let (bed, g) = bed();
    says(&bed, FAST[0], "Sure:\n```json\n{\"a\": [1, 2]}\n```");
    assert_eq!(g.json(&Ask::fast("q")), Some(json!({"a": [1, 2]})));
    let Body::Json(body) = &bed.net.sent.lock()[0].body else { panic!() };
    assert_eq!(body["generationConfig"], json!({"responseMimeType": "application/json"}));
    for (raw, want) in [
        ("[1, 2]", json!([1, 2])),
        (r#"[1, {"a": 1}]"#, json!([1, {"a": 1}])),
        (r#"Here: [{"a": 1}, {"b": 2}] done"#, json!([{"a": 1}, {"b": 2}])),
        (r#"{"a": [1, 2]} and a stray ]"#, json!({"a": [1, 2]})),
        (r#"{"do": "done"}}"#, json!({"do": "done"})), // seen live: it ended a job
        (r#"{"do": "a"} {"do": "b"}"#, json!({"do": "a"})),
        (r#"see [note] {"do": "a"}"#, json!({"do": "a"})),
    ] {
        assert_eq!(parse_json(raw), Some(want));
    }
    assert!(["no json here", "{broken", "} é {", ""].iter().all(|raw| parse_json(raw).is_none()));
}

#[test]
fn search_grounds_and_the_breaker_opens_for_15_minutes() {
    let (bed, g) = bed();
    says(&bed, SEARCH[0], "grounded");
    assert_eq!(g.search("news", 20.0).as_deref(), Some("grounded"));
    let Body::Json(body) = bed.net.sent.lock()[0].body.clone() else { panic!() };
    assert_eq!(body["tools"], json!([{"google_search": {}}]));
    asked(&bed);
    fails(&bed, SEARCH, 429, "RESOURCE_EXHAUSTED");
    assert_eq!(g.search("news", 20.0), None);
    assert_eq!(asked(&bed), SEARCH[..1], "the others are not asked");
    assert_eq!(g.search("news", 20.0), None);
    assert!(asked(&bed).is_empty()); // no call at all
    g.limits.lock().trouble = None; // a good answer to something else came in between
    assert_eq!(g.search("news", 20.0), None);
    let said = "The Gemini quota is used up for the moment. Try again in about 15 minutes.";
    assert_eq!(g.trouble().as_deref(), Some(said));
    says(&bed, FAST[0], "plain"); // grounding's quota does not rest the text ladder
    assert_eq!(text(&g).as_deref(), Some("plain"));
    assert_eq!(asked(&bed), FAST[..1]);
    bed.time.advance(SEARCH_BREAKER_S + 1.0);
    says(&bed, SEARCH[0], "again");
    assert_eq!(g.search("news", 20.0).as_deref(), Some("again"));
}

#[test]
fn the_search_pause_doubles_and_every_process_knows() {
    let (bed, g) = bed();
    fails(&bed, SEARCH, 429, "{}");
    for minutes in [15.0, 30.0, 60.0, 120.0, 240.0, 360.0, 360.0] {
        let minutes = f64::min(minutes, until_reset(bed.core.clock.unix()) / 60.0 + 1.0);
        assert!(!g.search_closed());
        assert_eq!((g.search("x", 20.0), asked(&bed).len()), (None, 1));
        let other = Gemini::new(&bed.core); // a restart
        assert_eq!((other.search("x", 20.0), asked(&bed).len()), (None, 0));
        assert!(other.trouble().is_some() && other.search_closed());
        bed.time.advance(minutes * 60.0 - 1.0);
        assert!(g.search_closed(), "{minutes}");
        bed.time.advance(2.0);
    }
    SEARCH.iter().for_each(|m| says(&bed, m, "ok"));
    assert!(g.search("x", 20.0).is_some());
    fails(&bed, SEARCH, 429, "{}");
    g.search("x", 20.0);
    bed.time.advance(SEARCH_BREAKER_S + 1.0);
    assert!(!g.search_closed(), "a success starts the count anew");
    g.search("x", 20.0);
    assert!(g.search_closed());
    let saved = std::fs::read_to_string(bed.core.paths.store_file(SEARCH_PAUSE)).unwrap();
    assert!(!saved.contains("test-key"));
    bed.core.config.set("gemini_api_key", "another-key".into()).unwrap();
    assert!(!g.search_closed());
}

#[test]
fn a_full_minute_of_one_model_does_not_close_the_search() {
    let (bed, g) = bed();
    let minute =
        r#"{"error": {"details": [{"violations": [{"quotaId": "GenerateRequestsPerMinutePerProject"}]}]}}"#;
    fails(&bed, &SEARCH[..1], 429, minute);
    says(&bed, SEARCH[1], "ok");
    assert_eq!((g.search("x", 20.0).as_deref(), g.search_closed()), (Some("ok"), false));
    assert_eq!(asked(&bed), SEARCH[..2]);
}

#[test]
fn a_used_up_day_of_one_model_leaves_the_search_to_the_next() {
    let (bed, g) = bed();
    let day =
        |id: &str| format!(r#"{{"error": {{"details": [{{"violations": [{{"quotaId": "{id}"}}]}}]}}}}"#);
    let own = day("GenerateRequestsPerDayPerProjectPerModel-FreeTier");
    fails(&bed, &SEARCH[..1], 429, &own);
    says(&bed, SEARCH[1], "ok");
    assert_eq!((g.search("x", 20.0).as_deref(), g.search_closed()), (Some("ok"), false));
    fails(&bed, SEARCH, 429, &own);
    assert_eq!((g.search("x", 20.0), g.search_pause()), (None, None));
    assert!(g.search_closed(), "no model is left to search with");
    g.limits.lock().trouble = None;
    assert!(g.search_closed() && g.trouble().is_none(), "it only looks");
    bed.time.advance(until_reset(bed.core.clock.unix()) + 1.0);
    assert!(!g.search_closed());
    // one for all of them closes it at once
    asked(&bed);
    fails(&bed, SEARCH, 429, &day("GroundingRequestsPerDayPerProject"));
    g.search("x", 20.0);
    assert_eq!((asked(&bed).len(), g.search_pause().is_some()), (1, true));
}

#[test]
fn the_search_pause_ends_when_the_day_does() {
    let (bed, g) = bed();
    fails(&bed, SEARCH, 429, "{}");
    let left = until_reset(bed.core.clock.unix());
    bed.time.advance(left - 300.0);
    g.search("x", 20.0);
    assert!(g.search_pause().is_some_and(|s| (s - 360.0).abs() < 1.0));
}

#[test]
fn a_slow_search_does_not_take_the_next_ones_answer() {
    let (bed, g) = bed();
    says(&bed, SEARCH[0], "ok");
    let _slow = g.searching.lock();
    assert_eq!(g.search("x", 20.0).as_deref(), Some("ok"));
}

#[test]
fn two_searches_at_once_are_refused_once() {
    struct Slow(Arc<dyn Net>);
    impl Net for Slow {
        fn send(&self, req: &Req) -> Res<Resp> {
            std::thread::sleep(Duration::from_millis(50));
            self.0.send(req)
        }
    }
    let (bed, mut g) = bed();
    fails(&bed, SEARCH, 429, "{}");
    g.net = Arc::new(Slow(bed.net.clone()));
    std::thread::scope(|t| {
        for _ in 0..2 {
            t.spawn(|| assert_eq!(g.search("x", 20.0), None));
        }
    });
    assert_eq!(asked(&bed), SEARCH[..1]);
}

#[test]
fn light_steps_think_too_but_spare_the_best_model() {
    let (bed, g) = bed();
    says(&bed, FAST[0], "{}");
    assert_eq!(g.json(&Ask::light_steps("q")), Some(json!({})));
    let sent = bed.net.sent.lock()[0].clone();
    let Body::Json(body) = sent.body else { panic!() };
    assert_eq!(body["generationConfig"]["thinkingConfig"], json!({"thinkingLevel": "medium"}));
    assert_eq!((asked(&bed), sent.timeout_s), (own(&FAST[..1]), STEP_TIMEOUT_S));
    says(&bed, "picked", "{}");
    bed.core.config.set("model_steps", "picked".into()).unwrap();
    g.json(&Ask::light_steps("q"));
    assert_eq!(asked(&bed), ["picked"]);
}

#[test]
fn a_grounded_answer_names_its_pages() {
    let (bed, g) = bed();
    let chunks = json!([{"web": {"uri": "https://g.test/r/1", "title": "a.test"}}, {"maps": {}}]);
    let reply =
        json!({"content": {"parts": [{"text": "At 9."}]}, "groundingMetadata": {"groundingChunks": chunks}});
    bed.net.on_json(SEARCH[0], json!({"candidates": [reply]}));
    let pages = vec![("a.test".to_owned(), "https://g.test/r/1".to_owned())];
    assert_eq!(g.search_pages("hours", 20.0), Some(("At 9.".into(), pages)));
}

#[test]
fn a_search_that_failed_otherwise_leaves_the_breaker_closed() {
    let (bed, g) = bed();
    fails(&bed, SEARCH, 500, "{}");
    for _ in 0..2 {
        assert_eq!((g.search("x", 20.0), g.search_closed()), (None, false));
        assert_eq!(asked(&bed), SEARCH);
    }
}

#[test]
fn an_overload_does_not_close_the_search() {
    let (bed, g) = bed();
    fails(&bed, SEARCH, 503, "{}");
    assert_eq!((g.search("x", 20.0), asked(&bed).len()), (None, SEARCH.len()));
    bed.time.advance(5.0);
    assert_eq!((g.search("x", 20.0), asked(&bed).len()), (None, 0));
    assert!(g.trouble().is_some_and(|t| t.contains("overloaded")));
    bed.time.advance(30.0);
    says(&bed, SEARCH[0], "back");
    assert_eq!(g.search("x", 20.0).as_deref(), Some("back"));
}

#[test]
fn text_quota_also_skips_that_model_for_search() {
    let (bed, g) = bed();
    fails(&bed, &FAST[..1], 429, "{}");
    says(&bed, FAST[1], "ok");
    text(&g);
    asked(&bed);
    assert_eq!(g.search("news", 20.0).as_deref(), Some("ok"));
    assert_eq!(asked(&bed), SEARCH[1..2]);
}

#[test]
fn a_key_is_checked_with_one_small_call() {
    let (bed, g) = bed();
    fails(&bed, &FAST[..1], 400, r#"{"error": {"details": [{"reason": "API_KEY_INVALID"}]}}"#);
    assert_eq!(g.check_key("typed-key"), KeyCheck::Wrong);
    let sent = bed.net.sent.lock()[0].clone();
    assert_eq!(sent.headers, [("x-goog-api-key".to_owned(), "typed-key".to_owned())]);
    assert_eq!(asked(&bed), FAST[..1], "no backup is asked");
    bed.net.on_error(FAST[0], "I could not reach it.");
    assert_eq!(g.check_key("typed-key"), KeyCheck::NoAnswer);
    says(&bed, FAST[0], "ok");
    assert_eq!((g.check_key("k"), text(&g).as_deref()), (KeyCheck::Works, Some("ok")), "nothing rests");
}

#[test]
fn no_key_means_no_call() {
    let bed = TestBed::new();
    let g = Gemini::new(&bed.core);
    assert_eq!((text(&g), g.search("q", 20.0)), (None, None));
    assert!(bed.net.sent.lock().is_empty());
}
