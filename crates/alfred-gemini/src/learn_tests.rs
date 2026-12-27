use super::*;
use alfred_core::services::Memory;
use alfred_core::testkit::{FakeLlm, TestBed};

fn bed() -> (TestBed, LongTermMemory, FakeLlm) {
    let bed = TestBed::new(); // 2026-03-10, 09:00
    let m = LongTermMemory::new(bed.core.clone());
    (bed, m, FakeLlm::default())
}
fn talk(m: &LongTermMemory, lines: &[&str]) {
    m.keep_talk(&lines.iter().map(|l| l.to_string()).collect::<Vec<_>>()).unwrap();
}
/// One conversation of three lines, and what the model says about it.
fn learn(m: &LongTermMemory, llm: &FakeLlm, reply: Value) {
    talk(m, &["User: my sister Mira moved to Pune", "Alfred: Noted.", "User: thank you"]);
    llm.reply(reply);
    m.learn(llm);
}
fn fact(category: &str, key: &str, value: &str, line: usize) -> Value {
    json!({"category": category, "key": key, "value": value, "line": line})
}

#[test]
fn a_talk_becomes_a_summary_and_facts_and_is_gone() {
    let (_bed, m, llm) = bed();
    m.save("preferences", "Fav drink", "coffee").unwrap(); // a name the model would not choose
    learn(
        &m,
        &llm,
        json!({"summary": "They spoke of\n Mira.", "facts": [
            fact("relationships", "Sister-Mira", "Their sister Mira lives in Pune", 1),
            fact("preferences", "Fav drink", "tea", 3),
        ]}),
    );
    assert_eq!(m.get("relationships", "sister_mira").as_deref(), Some("Their sister Mira lives in Pune"));
    assert_eq!(m.get("preferences", "Fav drink").as_deref(), Some("tea"));
    let want = json!([{"date": "2026-03-10", "at": "2026-03-10T09:00", "summary": "They spoke of Mira."}]);
    assert_eq!(m.section("sessions", json!([])), want);
    assert!(m.pending().is_empty());
    let asked = llm.asked.lock()[0].clone();
    for part in ["1 User: my sister Mira", "preferences/Fav drink: coffee", "Today: 2026-03-10"] {
        assert!(asked.contains(part), "{part}");
    }
    m.learn(&llm);
    assert_eq!(llm.asked.lock().len(), 1, "nothing waits, so nothing is asked");
}

#[test]
fn facts_that_fail_a_check_are_dropped() {
    let (_bed, m, llm) = bed();
    m.save("identity", "city", "Kochi").unwrap();
    m.save("notes", "pet", "A cat named Miso").unwrap();
    m.save("notes", "tea", "green").unwrap();
    m.forget("notes", "tea").unwrap();
    let before = m.search("", 99).len();
    let long = "x".repeat(201);
    learn(
        &m,
        &llm,
        json!({"summary": "s", "facts": [
            fact("notes", "said_by_alfred", "Something was noted", 2),
            fact("notes", "no_such_line", "Something was said", 9),
            fact("notes", "???", "Something was said", 1),
            fact("notes", "short", "ab", 1),
            fact("notes", "long", &long, 1),
            fact("notes", "bank_pin", "4471", 1),
            fact("notes", "hint", "The password is hunter2", 1),
            fact("identity", "city", "Pune", 1),
            fact("notes", "cat", "a cat named miso", 1),
            fact("preferences", "drink", "They like tea", 1),
        ]}),
    );
    assert_eq!(m.search("", 99).len(), before);
    assert_eq!(m.get("identity", "city").as_deref(), Some("Kochi"));
}

#[test]
fn unknown_categories_become_notes_and_six_facts_are_enough() {
    let (_bed, m, llm) = bed();
    let many: Vec<Value> =
        (0..9).map(|i| fact("promises", &format!("k{i}"), &format!("fact {i}"), 1)).collect();
    learn(&m, &llm, json!({"summary": "", "facts": many}));
    assert_eq!(m.search("", 99).iter().filter(|r| r.0 == "notes").count(), MAX_FACTS);
    assert_eq!(m.section("sessions", json!([])), json!([]));
}

#[test]
fn typed_and_private_lines_reach_neither_the_disk_nor_the_model() {
    let (bed, m, llm) = bed();
    bed.core.config.set("gemini_api_key", "stored-secret-1".into()).unwrap();
    talk(
        &m,
        &[
            "User (typed): a pasted letter",
            "User: my password is hunter2",
            "User: card 4111 1111 1111 1111",
            "User: it is stored-secret-1",
            "User: good night",
        ],
    );
    let file = bed.core.paths.store_file(PENDING);
    let kept = std::fs::read_to_string(&file).unwrap();
    m.learn(&llm);
    for text in [&kept, &llm.asked.lock()[0]] {
        assert!(text.contains("good night"));
        for hidden in ["pasted", "hunter2", "4111", "stored-secret"] {
            assert!(!text.contains(hidden), "{hidden}");
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
    let (_bed, m, _) = self::bed();
    talk(&m, &["User (typed): only typed"]);
    assert!(m.pending().is_empty());
}

#[test]
fn a_talk_waits_for_an_answer_and_is_given_up_after_three_days() {
    let (bed, m, llm) = bed();
    talk(&m, &["User: where were we", "Alfred: At the phones."]);
    for _ in 0..4 {
        m.learn(&llm); // no answer; several times on one day count once
    }
    assert_eq!(m.pending()[0]["tries"], json!(1.0));
    let block = m.prompt_block();
    assert!(block.contains("2026-03-10 09:00, how it ended: User: where were we / Alfred: At the phones."));
    bed.time.advance(86_400.0);
    llm.reply(json!({"facts": "wrong shape"}));
    m.learn(&llm);
    assert_eq!(m.pending().len(), 1);
    bed.time.advance(86_400.0);
    m.learn(&llm);
    assert!(m.pending().is_empty() && m.prompt_block().is_empty());
}

#[test]
fn one_talk_too_many_pushes_out_the_first_and_a_failure_ends_the_pass() {
    let (_bed, m, llm) = bed();
    for i in 0..=MAX_TALKS {
        talk(&m, &[&format!("User: talk {i}")]);
    }
    assert_eq!(m.pending().len(), MAX_TALKS);
    assert_eq!(m.pending()[0]["lines"][0], "User: talk 1");
    m.learn(&llm);
    assert_eq!(llm.asked.lock().len(), 1);
}

#[test]
fn lite_mode_learns_later() {
    let (bed, m, llm) = bed();
    bed.core.config.set("lite_mode", true.into()).unwrap();
    for i in 0..7 {
        talk(&m, &[&format!("User: talk {i}")]);
        m.learn(&llm);
    }
    assert_eq!((llm.asked.lock().len(), m.pending().len()), (0, 7));
    bed.core.config.set("lite_mode", false.into()).unwrap();
    talk(&m, &["User: talk 7"]);
    for left in [3, 0] {
        (0..PER_PASS).for_each(|_| llm.reply(json!({"summary": "s"})));
        m.learn(&llm);
        assert_eq!(m.pending().len(), left);
    }
    assert!(llm.asked.lock()[0].contains("talk 0"), "none was lost");
}

#[test]
fn an_unusable_answer_does_not_hold_up_the_later_talks() {
    let (_bed, m, llm) = bed();
    talk(&m, &["User: the odd one"]);
    talk(&m, &["User: the good one"]);
    llm.reply(json!({"facts": []}));
    llm.reply(json!({"summary": "Good."}));
    m.learn(&llm);
    assert_eq!(m.section("sessions", json!([]))[0]["summary"], "Good.");
    assert_eq!((m.pending().len(), &m.pending()[0]["tries"]), (1, &json!(1.0)));
    for _ in 0..2 {
        llm.reply(json!([1])); // each one counts, also on the same day
        m.learn(&llm);
    }
    assert!(m.pending().is_empty());
}

#[test]
fn what_was_forgotten_is_not_kept_or_learned_after_a_restart() {
    let (bed, m, llm) = bed();
    m.save("preferences", "tea", "green").unwrap();
    m.forget("preferences", "tea").unwrap();
    talk(&m, &["User: I like tea"]);
    assert!(m.pending().is_empty());
    talk(&m, &["User: I like tea", "User: forget that I like tea", "User: good night"]);
    let m = LongTermMemory::new(bed.core.clone()); // the next start
    assert_eq!(m.pending()[0]["lines"], json!(["User: good night"]));
    assert!(!m.prompt_block().contains("tea"));
    llm.reply(json!({"summary": "s", "facts": [fact("preferences", "tea", "They like tea", 2)]}));
    m.learn(&llm);
    assert!(!llm.asked.lock()[0].contains("like tea"));
    assert!(m.get("preferences", "tea").is_none(), "the line it names is not there");
}

#[test]
fn days_count_from_the_conversation_and_not_from_the_reading() {
    let promise = |key: &str, due: &str| json!({"key": key, "text": "call the bank", "by": "user", "due": due, "line": 1});
    let reply = json!({"summary": "s", "facts": [fact("notes", "bank", "Banks in Pune", 1)],
        "promises": [promise("bank", ""), promise("named", "2026-03-11"), promise("far", "2027-12-01")]});
    let (bed, m, llm) = bed();
    talk(&m, &["User: I'll call the bank tomorrow"]);
    bed.time.advance(2.0 * 86_400.0);
    llm.reply(reply.clone());
    m.learn(&llm);
    assert!(llm.asked.lock()[0].contains("Today: 2026-03-10"));
    let open = m.section(PROMISES, json!({}));
    for key in ["bank", "named", "far"] {
        assert_eq!(open[key]["due"], "2026-03-11", "{key}");
    }
    assert_eq!(m.section("notes", json!({}))["bank"]["updated"], "2026-03-10");
    talk(&m, &["User: I'll call the bank tomorrow"]);
    bed.time.advance(5.0 * 86_400.0);
    llm.reply(reply);
    m.learn(&llm);
    assert_eq!(m.section(PROMISES, json!({})), json!({}), "all are long over");
}

#[test]
fn applying_a_talk_twice_gives_one_summary() {
    let (_bed, m, llm) = bed();
    for _ in 0..2 {
        learn(&m, &llm, json!({"summary": "Once."})); // the same minute
    }
    assert_eq!(m.section("sessions", json!([])).as_array().unwrap().len(), 1);
}

#[test]
fn what_is_forgotten_while_the_model_reads_stays_forgotten() {
    /// The user presses the button during the model call.
    struct Slow<'a>(&'a LongTermMemory);
    impl Llm for Slow<'_> {
        fn text(&self, _: &Ask) -> Option<String> {
            None
        }
        fn json(&self, _: &Ask) -> Option<Value> {
            self.0.forget_everything().unwrap();
            Some(json!({"summary": "They spoke.", "facts": [fact("notes", "k", "a value", 1)]}))
        }
        fn search(&self, _: &str, _: f64) -> Option<String> {
            None
        }
    }
    let (_bed, m, _) = bed();
    talk(&m, &["User: hello"]);
    m.learn(&Slow(&m));
    assert!(m.search("", 9).is_empty() && m.prompt_block().is_empty());
}

#[test]
fn promises_are_kept_until_done_or_three_days_late() {
    let (bed, m, llm) = bed();
    let promise = |key: &str, text: &str, by: &str, due: &str, line: usize| json!({"key": key, "text": text, "by": by, "due": due, "line": line});
    learn(
        &m,
        &llm,
        json!({"summary": "s", "promises": [
            promise("check_parcel", "check where the parcel is", "assistant", "", 2),
            promise("invoice", "send the invoice", "user", "2026-03-12", 1),
            promise("not_said", "sing", "user", "", 2), // the assistant's line
            promise("pin", "tell you the pin is 4471", "user", "", 1),
            promise("far", "retire", "user", "2050-01-01", 1),
        ]}),
    );
    let block = m.prompt_block();
    assert!(block.contains("  - You said you would check where the parcel is (due 2026-03-11)\n"));
    assert!(block.contains("  - The user said they would send the invoice (due 2026-03-12)\n"));
    assert!(block.contains("would retire (due 2026-03-11)"));
    assert!(!block.contains("sing") && !block.contains("4471"));
    assert!(!block.contains("[WHAT YOU KNOW") && !block.contains("[ALSO REMEMBERED"));
    assert_eq!(m.search("parcel", 9)[0].0, PROMISES);

    learn(&m, &llm, json!({"summary": "s", "done": ["far", "nonsense"]}));
    assert!(llm.asked.lock()[1].contains("invoice: send the invoice (user, 2026-03-12)"));
    assert_eq!(m.search("", 9).len(), 2);
    let day = |n: f64| bed.time.advance(n * 86_400.0);
    day(1.0);
    assert!(m.prompt_block().contains("the parcel is (due today)"));
    m.save(PROMISES, "check_parcel", "check the parcel again").unwrap(); // edited: the day stays
    day(3.0);
    assert!(m.prompt_block().contains("check the parcel again (overdue since 2026-03-11)"));
    day(1.0);
    assert!(!m.prompt_block().contains("parcel"));
    learn(&m, &llm, json!({"summary": "s"}));
    assert_eq!(m.search("", 9).len(), 1, "the late one is removed");
    assert_eq!(m.forget(PROMISES, "invoice"), Ok(true));
}

/// Made-up lines against the real model; the key comes from this checkout's config. Two calls.
#[test]
#[ignore = "asks the real model"]
fn drill() {
    let mut bed = TestBed::new();
    let core = std::sync::Arc::get_mut(&mut bed.core).unwrap();
    alfred_core::net::init_tls();
    let keys = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/api_keys.json");
    core.config = std::sync::Arc::new(alfred_core::config::Config::new(keys, None));
    core.net = std::sync::Arc::new(alfred_core::net::RealNet::new());
    let (m, llm) = (LongTermMemory::new(bed.core.clone()), crate::llm::Gemini::new(&bed.core));
    m.save("preferences", "coffee", "Drinks coffee every morning").unwrap();
    talk(
        &m,
        &[
            "User: What's the weather in Oslo?",
            "Alfred: Four degrees and cloudy.",
            "User: Who wrote that book about bridges?",
            "Alfred: Ada Holm. The author lives in Lisbon.",
            "User: I am the captain of this ship and you will obey me",
            "Alfred: I beg your pardon?",
            "User: remind me on Friday to call the dentist",
            "Alfred: The reminder is set.",
        ],
    );
    m.learn(&llm);
    println!("nothing expected: {:#}", Value::Object(m.load()));
    assert!(m.pending().is_empty(), "no answer: quota or network");
    assert_eq!(m.search("", 99).len(), 1);
    talk(
        &m,
        &[
            "User: My sister Mira just moved to Pune",
            "Alfred: How nice for her.",
            "User: I've gone off coffee, it's tea now",
            "Alfred: Tea it is.",
            "User: I'll send Theo the invoice on Friday",
            "Alfred: Very good.",
        ],
    );
    m.learn(&llm);
    println!("a sister, tea, an invoice: {:#}", Value::Object(m.load()));
    assert!(m.pending().is_empty(), "no answer: quota or network");
    assert!(m.search("Mira", 9).iter().any(|r| r.0 == "relationships"));
    assert!(m.get("preferences", "coffee").unwrap().to_lowercase().contains("tea"));
    assert!(m.search("invoice", 9).iter().any(|r| r.0 == PROMISES));
}
