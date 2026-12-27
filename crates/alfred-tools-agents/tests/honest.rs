//! What keeps a job honest: proof before "done", no made-up addresses, its own tab, "Look only".
use std::sync::Arc;

use alfred_core::platform::TabInfo;
use alfred_core::testkit::TestBed;
use alfred_core::{Value, json};
use fakes::{FakeAx, FakePage, proven};

#[allow(dead_code)]
mod fakes;

fn bed() -> (TestBed, Arc<FakePage>, Arc<FakeAx>) {
    let bed = TestBed::with(alfred_tools_agents::register);
    let (page, ax) = (Arc::new(FakePage::default()), Arc::new(FakeAx::default()));
    *page.text.lock() = "page words".into();
    *page.tabs.lock() = [("My Bank", "https://bank.test/", false), ("A", "https://a.test/", true)]
        .map(|(title, url, active)| TabInfo { title: title.into(), url: url.into(), active })
        .into();
    *bed.platform.page.lock() = Some(page.clone());
    *bed.platform.ax.lock() = Some(ax.clone());
    (bed, page, ax)
}
fn control(bed: &TestBed, args: Value) -> String {
    bed.call("browser_control", args)
}
fn replies(bed: &TestBed, all: &[Value]) {
    all.iter().for_each(|r| bed.llm.reply(proven(r)));
}
fn asked(bed: &TestBed) -> Vec<String> {
    bed.llm.asked.lock().clone()
}
fn task(bed: &TestBed, goal: &str) -> String {
    bed.call("browser_task", json!({"goal": goal}))
}
fn app(bed: &TestBed, name: &str) -> String {
    bed.call("app_task", json!({"goal": "x", "app": name}))
}
const MAC: bool = cfg!(target_os = "macos");

#[test]
fn a_key_or_scroll_that_changes_nothing_is_stopped_too() {
    if !MAC {
        return;
    }
    for step in [json!({"do": "key", "keys": "Enter"}), json!({"do": "scroll", "dir": "down"})] {
        let (bed, _, _) = bed();
        replies(&bed, &vec![step.clone(); 20]);
        assert!(task(&bed, "x").starts_with("I got stuck"), "{step}");
        assert!(asked(&bed).len() < 10, "{step} {}", asked(&bed).len());
    }
}

#[test]
fn done_needs_proof_from_the_screen() {
    if !MAC {
        return;
    }
    let done = |proof: &str| json!({"do": "done", "say": "Sent it.", "proof": proof});
    let (bed, _, _) = bed();
    replies(&bed, &[done("Message sent"), done("[3] PAGE  words!")]);
    assert_eq!(task(&bed, "x"), "Sent it.");
    assert!(asked(&bed)[1].contains("failed: not done yet"));

    bed.llm.asked.lock().clear();
    replies(&bed, &[done("Message sent"), done(""), done("age word")]); // part of a word is no proof
    assert_eq!(task(&bed, "x"), "I could not confirm on the web page that it is done. What I have: Sent it.");
    assert_eq!(asked(&bed).len(), 3);

    // several things done: each has its own proof
    let both = |proof: Value| json!({"do": "done", "say": "Both.", "proof": proof});
    replies(&bed, &[both(json!(["page words", "Sent"])), both(json!(["page words", "\"Home\""]))]);
    assert_eq!(task(&bed, "x"), "Both.");
    replies(&bed, &[both(json!("words, Sent")), both(json!("\"page\" = \"words\", \"Home\""))]);
    assert_eq!(task(&bed, "x"), "Both.");
    assert_eq!(asked(&bed).len(), 7);

    replies(&bed, &[json!({"do": "fail", "say": "There is no order 7."})]);
    let out = bed.run("browser_task", json!({"goal": "x"}));
    assert_eq!((out.text.as_str(), out.failed), ("There is no order 7.", true));
}

#[test]
fn made_up_addresses_are_refused() {
    if !MAC {
        return;
    }
    let (bed, page, _) = bed();
    *page.text.lock() = "See shop.test/deals".into();
    let go = |url: &str| json!({"do": "goto", "url": url});
    let steps = [
        go("https://made.up/orders/7"),
        go("https://made.up/"),
        go("https://shop.test/deals"),
        go("https://goal.test/x"),
        go("https://bank.test/cards"),
        go("https://www.google.com/search?q=orders"),
        json!({"do": "done", "say": "ok"}),
    ];
    replies(&bed, &steps);
    assert_eq!(task(&bed, "open goal.test/x"), "ok");
    assert!(asked(&bed)[1].contains("failed: https://made.up/orders/7 is in no page or request I saw"));
    let gotos: Vec<_> = page.log.calls().into_iter().filter(|c| c.starts_with("goto")).collect();
    let want = [
        "https://made.up/",
        "https://shop.test/deals",
        "https://goal.test/x",
        "https://www.google.com/search?q=orders",
    ];
    assert_eq!(gotos, want.map(|u| format!("goto {u}"))); // the bank's tab was never listed for the model
}

#[test]
fn a_tab_is_chosen_by_its_number_and_the_job_stays_in_its_own() {
    if !MAC {
        return;
    }
    let (bed, page, _) = bed();
    let steps = [
        json!({"do": "tabs"}),
        json!({"do": "tab", "number": 1}),
        json!({"do": "tab", "number": 9}),
        json!({"do": "done", "say": "ok"}),
    ];
    replies(&bed, &steps);
    assert_eq!(task(&bed, "x"), "ok");
    assert!(page.log.calls().contains(&"show_tab https://bank.test/".to_owned()));
    assert!(asked(&bed)[3].contains("failed: 'name'"));

    // the user went to the bank's tab while the model was thinking
    page.log.calls.lock().clear();
    page.tabs.lock().iter_mut().for_each(|t| t.active = !t.active);
    replies(&bed, &[json!({"do": "click", "ref": 1}), json!({"do": "done", "say": "ok"})]);
    task(&bed, "x");
    let calls = page.log.calls();
    let at = |what: &str| calls.iter().position(|c| c == what).unwrap();
    assert!(at("show_tab https://a.test/") < at("click [1]"), "{calls:?}");
}

#[test]
fn look_only_reads_but_never_clicks_or_types() {
    if !MAC {
        return;
    }
    let (bed, page, ax) = bed();
    bed.core.config.set("look_only", true.into()).unwrap();
    let steps = [
        json!({"do": "click", "ref": 1}),
        json!({"do": "type", "ref": 1, "text": "x"}),
        json!({"do": "key", "keys": "Enter"}),
        json!({"do": "scroll", "dir": "down"}),
        json!({"do": "done", "say": "ok"}),
    ];
    replies(&bed, &steps);
    assert_eq!(task(&bed, "x"), "ok");
    assert!(
        asked(&bed)[0].contains("\"Look only\" on") && asked(&bed)[1].contains("failed: Look only is on")
    );
    let steps = [
        json!({"do": "press", "ref": 1}),
        json!({"do": "type", "ref": 1, "text": "x"}),
        json!({"do": "key", "keys": "cmd+s"}),
        json!({"do": "menu", "path": "File > Send"}),
        json!({"do": "done", "say": "ok"}),
    ];
    replies(&bed, &steps);
    assert_eq!(app(&bed, "Notes"), "ok");
    for action in ["click", "type", "fill_form", "press"] {
        let args = json!({"action": action, "selector": "a", "text": "x", "key": "Enter"});
        assert!(control(&bed, args).contains("Look only is on"), "{action}");
    }
    let acts = ["click", "type_text", "press", "set_text", "key", "menu"];
    let calls = [page.log.calls(), ax.log.calls()].concat();
    assert!(!calls.iter().any(|c| acts.contains(&c.split(' ').next().unwrap())), "{calls:?}");
    assert!(calls.contains(&"scroll down".to_owned()));
}

#[test]
fn an_app_step_says_what_it_changed_and_can_name_a_control_by_its_words() {
    if !MAC {
        return;
    }
    let (bed, _, ax) = bed();
    *ax.after.lock() = vec!["[2] StaticText \"Saved\"".into()];
    let steps = [
        json!({"do": "key", "keys": "cmd+s"}),
        json!({"do": "press", "text": "Save"}),
        json!({"do": "done", "say": "ok", "proof": "saved"}),
    ];
    replies(&bed, &steps);
    assert_eq!(app(&bed, "Notes"), "ok");
    assert!(ax.log.calls().contains(&"press 7".to_owned()));
    let prompts = asked(&bed);
    assert!(prompts[1].contains("key ok. Nothing in the window changed"));
    assert!(prompts[2].contains("press ok. New in it: StaticText \"Saved\""));
}
