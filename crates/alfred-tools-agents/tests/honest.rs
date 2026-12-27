//! What keeps a job honest: proof before "done", no made-up addresses, its own tab, "Look only".
use std::sync::Arc;

use alfred_core::platform::TabInfo;
use alfred_core::services::{Ask, Llm, Services};
use alfred_core::testkit::TestBed;
use alfred_core::{AlfredError, ToolCtx, Value, json};
use fakes::{FakeAx, FakePage, proven};

#[allow(dead_code)]
mod fakes;

fn bed() -> (TestBed, Arc<FakePage>, Arc<FakeAx>) {
    let bed = TestBed::with(alfred_tools_agents::register);
    let (page, ax) = (Arc::new(FakePage::default()), Arc::new(FakeAx::default()));
    *page.text.lock() = "page words".into();
    *page.tabs.lock() = [("My Bank", "https://bank.test/", false), ("A", "https://a.test/", true)]
        .map(|(title, url, active)| TabInfo {
            id: title.into(),
            title: title.into(),
            url: url.into(),
            active,
        })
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
    *bed.platform.front.lock() = Default::default(); // the fake driver brings no app forward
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
fn a_heading_of_the_look_is_no_proof() {
    if !MAC {
        return;
    }
    let (bed, ..) = bed();
    let done = |proof: &str| json!({"do": "done", "say": "Saved.", "proof": proof});
    replies(&bed, &vec![done("Current page"); 3]);
    assert!(task(&bed, "x").starts_with("I could not confirm on the web page"));
    replies(&bed, &vec![done("Front window of Notes"); 3]);
    assert!(app(&bed, "Notes").starts_with("I could not confirm on the app window"));
    replies(&bed, &[done("All Notes")]);
    assert_eq!(app(&bed, "Notes"), "Saved.");
}

#[test]
fn made_up_addresses_are_refused() {
    if !MAC {
        return;
    }
    let (bed, page, _) = bed();
    *page.text.lock() = "See (https://www.shop.test/deals/), or netflix.com/title.".into();
    let go = |url: &str| json!({"do": "goto", "url": url});
    let refused = [
        go("https://made.up/orders/7"),
        go("https://shop.test/orders/7"), // the site was seen, this page of it was not
        go("https://shop.test/deal"),
        go("https://x.com/title"), // the end of another name
        go("https://bank.test/cards"),
    ];
    let opened = [
        go("https://made.up/"),
        go("https://shop.test/deals"),
        go("https://goal.test/x"),
        go("https://www.google.com/search?q=orders"),
    ];
    replies(&bed, &[&refused[..], &opened[..], &[json!({"do": "done", "say": "ok"})]].concat());
    assert_eq!(task(&bed, "open goal.test/x."), "ok");
    assert!(asked(&bed)[1].contains("failed: https://made.up/orders/7 is in no page or request I saw"));
    let gotos = |page: &FakePage| -> Vec<String> {
        page.log.calls().into_iter().filter(|c| c.starts_with("goto")).collect()
    };
    let want: Vec<_> = opened.iter().map(|g| format!("goto {}", g["url"].as_str().unwrap())).collect();
    assert_eq!(gotos(&page), want);

    // the page to begin on may be made up too
    page.log.calls.lock().clear();
    replies(&bed, &[json!({"do": "done", "say": "ok"})]);
    bed.call("browser_task", json!({"goal": "x", "start_url": "https://shop.test/invented"}));
    assert!(gotos(&page).is_empty());
    assert!(asked(&bed).last().unwrap().contains("0. opening https://shop.test/invented failed"));
}

/// Something happens each time the model thinks.
struct Meanwhile<F>(F, parking_lot::Mutex<Vec<Value>>);
impl<F: Fn(usize) + Send + Sync> Llm for Meanwhile<F> {
    fn text(&self, _: &Ask) -> Option<String> {
        None
    }
    fn json(&self, _: &Ask) -> Option<Value> {
        let mut left = self.1.lock();
        self.0(left.len());
        (!left.is_empty()).then(|| proven(&left.remove(0)))
    }
    fn search(&self, _: &str, _: f64) -> Option<String> {
        None
    }
}
fn meanwhile(bed: &TestBed, steps: &[Value], what: impl Fn(usize) + Send + Sync + 'static) -> ToolCtx {
    let services = Arc::new(Services::default());
    services.llm.set(Arc::new(Meanwhile(what, parking_lot::Mutex::new(steps.to_vec()))));
    ToolCtx { services, ..bed.ctx() }
}
fn to_the_bank(page: &FakePage) {
    page.tabs.lock().iter_mut().for_each(|t| t.active = t.id == "My Bank");
}

#[test]
fn a_tab_is_chosen_by_its_number() {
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
    let shown: Vec<_> = page.log.calls().into_iter().filter(|c| c.starts_with("show_tab")).collect();
    assert_eq!(shown, ["show_tab My Bank"]); // and the job stays there: it chose it
    assert!(asked(&bed)[3].contains("failed: 'name'"));
}

#[test]
fn a_job_looks_and_acts_only_in_its_own_tab() {
    if !MAC {
        return;
    }
    // the user goes to the bank whenever the model thinks: a "done" sent back, a refused step, a click
    let (bed, page, _) = bed();
    let steps = [
        json!({"do": "done", "say": "ok", "proof": "not there"}),
        json!({"do": "goto", "url": "https://made.up/1"}),
        json!({"do": "click", "ref": 1}),
        json!({"do": "done", "say": "ok"}),
    ];
    let user = page.clone();
    let ctx = meanwhile(&bed, &steps, move |_| to_the_bank(&user));
    let args = json!({"goal": "x", "tab": "current"});
    assert_eq!(bed.registry.call("browser_task", args.clone(), &ctx, 4_000).text, "ok");
    let mut own = true;
    for call in page.log.calls() {
        match call.as_str() {
            "show_tab A" => own = true,
            "snapshot" | "click [1]" => assert!(own, "{call} in the bank"),
            _ => {}
        }
        own &= call != "snapshot"; // then the model thinks
    }
    assert_eq!(page.log.calls().iter().filter(|c| *c == "show_tab A").count(), 3);

    // a new tab that cannot be read, and the first step opens a page: not over the user's
    let (bed, page, _) = self::bed();
    page.log.fail.lock().insert("snapshot", AlfredError::user("This tab is empty."));
    let steps = [json!({"do": "goto", "url": "https://shop.test"}), json!({"do": "ask", "say": "ok"})];
    let user = page.clone();
    let ctx = meanwhile(&bed, &steps, move |_| to_the_bank(&user));
    bed.registry.call("browser_task", json!({"goal": "x"}), &ctx, 4_000);
    let urls: Vec<_> = page.tabs.lock().iter().map(|t| t.url.clone()).collect();
    assert_eq!(urls, ["https://bank.test/", "https://a.test/", "https://shop.test"]);

    // the job's tab is closed, or the tabs cannot be told: nothing is done
    let (bed, page, _) = self::bed();
    let user = page.clone();
    let ctx = meanwhile(&bed, &[json!({"do": "click", "ref": 1})], move |_| {
        user.tabs.lock().retain(|t| t.id != "A");
        to_the_bank(&user);
    });
    let said = bed.registry.call("browser_task", args.clone(), &ctx, 4_000).text;
    assert_eq!(said, "The tab I was working in is gone, so I stopped.");
    let (bed, page_2, _) = self::bed();
    let user = page_2.clone();
    let ctx = meanwhile(&bed, &[json!({"do": "click", "ref": 1})], move |_| {
        user.log.fail.lock().insert("list_tabs", AlfredError::user("no answer"));
    });
    bed.registry.call("browser_task", args, &ctx, 4_000);
    for page in [page, page_2] {
        assert!(!page.log.calls().iter().any(|c| c.starts_with("click")));
    }
}

#[test]
fn a_tab_that_a_step_opened_is_told_and_not_taken() {
    if !MAC {
        return;
    }
    let (bed, page, _) = bed();
    let steps = [json!({"do": "click", "ref": 1}), json!({"do": "done", "say": "ok"})];
    replies(&bed, &steps);
    *page.pops_up.lock() = true;
    assert_eq!(bed.call("browser_task", json!({"goal": "x", "tab": "current"})), "ok");
    assert!(asked(&bed)[1].contains("One more tab opened") && asked(&bed)[1].contains("Open tabs:"));
    assert!(page.log.calls().contains(&"show_tab A".to_owned()));
}

#[test]
fn a_text_that_grows_with_every_step_is_not_typed_for_ever() {
    if !MAC {
        return;
    }
    let (bed, _, ax) = bed();
    *ax.grows.lock() = true;
    let milk = json!({"do": "type", "ref": 2, "text": "milk"});
    // looking around in between makes it no other step
    replies(
        &bed,
        &[milk.clone(), milk.clone(), json!({"do": "wait"}), milk.clone(), milk.clone(), milk.clone(), milk],
    );
    assert!(app(&bed, "Notes").starts_with("I got stuck"));
    assert_eq!(ax.log.calls().iter().filter(|c| c.starts_with("set_text")).count(), 3);
}

#[test]
fn an_element_number_is_not_used_after_another_tool_looked() {
    if !MAC {
        return;
    }
    let steps = [json!({"do": "press", "ref": 1}), json!({"do": "done", "say": "ok"})];
    for changed in [false, true] {
        let (bed, _, ax) = bed();
        *bed.platform.front.lock() = Default::default();
        let other = ax.clone();
        let ctx = meanwhile(&bed, &steps, move |_| {
            *other.looks.lock() += 1;
            *other.grows.lock() = changed;
        });
        assert_eq!(
            bed.registry.call("app_task", json!({"goal": "x", "app": "Notes"}), &ctx, 4_000).text,
            "ok"
        );
        // the same window: its numbers are right again after one more look
        assert_eq!(ax.log.calls().contains(&"press 1".to_owned()), !changed);
    }
}

#[test]
fn a_key_is_not_sent_to_another_app() {
    if !MAC {
        return;
    }
    let (bed, _, ax) = bed();
    let steps = [json!({"do": "key", "keys": "return"}), json!({"do": "done", "say": "ok"})];
    replies(&bed, &steps);
    *bed.platform.front.lock() = ("Slack".into(), String::new());
    assert_eq!(bed.call("app_task", json!({"goal": "x", "app": "Notes"})), "ok");
    assert!(!ax.log.calls().iter().any(|c| c.starts_with("key")));
    assert!(asked(&bed)[1].contains("Slack is in front, so I pressed nothing"));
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
