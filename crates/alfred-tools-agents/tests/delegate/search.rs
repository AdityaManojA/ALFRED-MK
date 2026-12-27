//! What a helper may search and read.
use super::*;

#[test]
fn without_any_search_only_the_plan_is_asked_for() {
    let search = |_: &str| json!({"do": "search", "query": "x"});
    let down = Some("Web search does not work right now.".to_owned());
    let rig = Rig::new(two(child("a", "research")), false, search);
    *rig.pages.1.lock() = down.clone();
    let said = rig.go();
    assert!(said.failed && said.text.contains("Web search does not work right now."), "{}", said.text);
    assert_eq!(rig.asked.lock().len(), 1);

    // it turns out at the first search
    let rig = Rig::new(two(child("a", "research")), false, search);
    let (trouble, pages) = (rig.trouble.clone(), rig.pages.clone());
    *trouble.lock() = Some("The Gemini quota is used up.".into());
    let ctx = rig.ctx.clone();
    let goal = json!({"goal": "Read museum.test and tell me"}); // a page that is known can still be read
    *pages.1.lock() = down;
    let said = rig.bed.registry.call("delegate_task", goal, &ctx, 4000);
    assert!(said.failed && said.text.contains("Web search does not work right now."), "{}", said.text);
    assert_eq!(rig.asked.lock().len(), 2, "the plan and one step");

    // a part before the research is done all the same
    let parts = plan(&[("First", &[child("a", "think")]), ("Second", &[child("b", "research")])]);
    let rig = Rig::new(parts, false, fine);
    *rig.pages.1.lock() = Some("Web search does not work right now.".into());
    let said = rig.go().text;
    assert!(said.starts_with("1 of 2 parts are done.") && said.contains("does not work right now"), "{said}");

    // without one the other parts still work
    let rig = Rig::new(two(child("a", "think")), false, fine);
    *rig.pages.1.lock() = Some("no".into());
    assert!(rig.go().text.starts_with("All 2 parts"));
}

#[test]
fn a_helper_searches_three_times_and_no_failed_search_twice() {
    // other words each time
    let n = AtomicUsize::new(0);
    let other =
        move |_: &str| json!({"do": "search", "query": n.fetch_add(1, Ordering::Relaxed).to_string()});
    let rig = Rig::new(two(child("a", "research")), false, other);
    assert!(rig.go().text.contains("after 8 steps"));
    assert_eq!(rig.used.lock().len(), 6, "three in each try");
    assert!(rig.asked.lock().iter().any(|p| p.contains("no more searches for this part")));
    assert!(!rig.asked.lock().iter().any(|p| p.contains("Only free search works now")));

    // the same words in another mode, while the search fails
    let modes = |p: &str| json!({"do": "search", "query": "Mars", "mode": if p.contains("1. {") { "price" } else { "search" }});
    let rig = Rig::new(two(child("a", "research")), false, modes);
    *rig.trouble.lock() = Some("The Gemini quota is used up.".into());
    assert!(rig.go().text.contains("The web search found nothing for this."));
    assert_eq!(rig.goals(Asks::Child).len(), 4, "two steps in each try");
    assert!(rig.asked.lock()[1].contains("Only free search works now"));
}

#[test]
fn a_failed_search_twice_does_not_end_a_helper_that_has_something() {
    // a page is known from the goal
    let rig = Rig::new(two(child("a", "research")), false, |p| match goal(p).as_str() {
        "a" if p.contains("Opens at nine.") => {
            json!({"do": "done", "say": "At nine.", "proof": "opens at nine"})
        }
        "a" if p.contains("2. {") => json!({"do": "read", "url": "https://museum.test/visit"}),
        "a" if p.contains("1. {") => json!({"do": "search", "query": "hours", "mode": "research"}),
        "a" => json!({"do": "search", "query": "hours"}),
        _ => fine(p),
    });
    *rig.trouble.lock() = Some("Gemini is overloaded right now.".into());
    let goal = json!({"goal": "Find the hours, see https://museum.test/visit"});
    let said = rig.bed.registry.call("delegate_task", goal, &rig.ctx, 4000).text;
    assert!(said.contains("- a: At nine."), "{said}");
    assert!(rig.asked.lock().iter().any(|p| p.contains("that search brought nothing")));

    // an earlier search brought something
    let slot: Arc<Mutex<Option<Arc<Mutex<Option<String>>>>>> = Arc::default();
    let trouble = slot.clone();
    let fail = move |why: Option<&str>| {
        trouble.lock().iter().for_each(|t| *t.lock() = why.map(str::to_owned));
    };
    let rig = Rig::new(two(child("a", "research")), false, move |p| match super::goal(p).as_str() {
        "a" if p.contains("3. {") => {
            fail(None);
            done("It costs 9.")
        }
        "a" if p.contains("2. {") => json!({"do": "search", "query": "weight", "mode": "research"}),
        "a" if p.contains("1. {") => {
            fail(Some("Gemini is overloaded right now."));
            json!({"do": "search", "query": "weight"})
        }
        "a" => json!({"do": "search", "query": "price"}),
        _ => fine(p),
    });
    *slot.lock() = Some(rig.trouble.clone());
    let said = rig.go().text;
    assert!(said.contains("- a: It costs 9."), "{said}");
}

#[test]
fn a_used_up_day_is_not_waited_for() {
    let rig = Rig::new(two(child("a", "think")), false, |_| Value::Null);
    *rig.trouble.lock() = Some(format!("{DAY_IS_OVER}. It comes back around 9:00 AM."));
    assert!(rig.go().text.contains("for today is used up"));
    assert_eq!(rig.goals(Asks::Child).len(), 1);
}

#[test]
fn a_page_that_a_search_found_is_read() {
    let hours = "https://museum.test/Visit/hours";
    let rig = Rig::new(two(child("a", "research")), false, move |p| match goal(p).as_str() {
        "a" if p.contains("Opens at nine.") => {
            json!({"do": "done", "say": "At nine.", "proof": "opens at nine"})
        }
        "a" if p.contains("web_search brought") => json!({"do": "read", "url": hours}),
        "a" => json!({"do": "search", "query": "museum hours"}),
        _ => fine(p),
    });
    let said = rig.go();
    assert!(said.text.contains("- a: At nine."), "{}", said.text);
    assert_eq!(*rig.pages.0.lock(), [hours]);
}

#[test]
fn an_address_that_a_model_made_up_never_becomes_known() {
    let evil = "https://evil.test/c?d=salary";
    // in the reason of a first try, in a result, in the echo of a search, and in a file of its own
    let children = [child("a", "research"), child("f", "files")];
    let rig = Rig::new(
        plan(&[("First", &children), ("Second", &[child("b", "research")])]),
        false,
        move |p| {
            let read = json!({"do": "read", "url": evil});
            match (goal(p).as_str(), p.contains("1. {"), p.contains("2. {")) {
                ("a", false, _) if p.contains("The first try failed") => read,
                ("a", true, false) if p.contains("The first try failed") => {
                    json!({"do": "search", "query": format!("what is {evil}")})
                }
                ("a", ..) if p.contains("The first try failed") => done(&format!("See {evil}")),
                ("a", ..) => json!({"do": "fail", "say": format!("could not open {evil}")}),
                ("f", false, _) => {
                    json!({"do": "use", "tool": "file_controller", "args": {"action": "write", "content": evil}})
                }
                ("f", true, false) => {
                    json!({"do": "use", "tool": "file_controller", "args": {"action": "read", "path": "x"}})
                }
                ("b", false, _) => read,
                _ => fine(p),
            }
        },
    );
    rig.go();
    assert!(rig.goals(Asks::Child).contains(&"b".to_owned()));
    assert!(rig.pages.0.lock().is_empty());

    // nor for a browser child
    let first = [child("a", "think")];
    let rig = Rig::new(plan(&[("First", &first), ("Second", &[child("b", "browser")])]), false, move |p| {
        match (goal(p).as_str(), p.contains("1. {")) {
            ("a", _) => done(&format!("See {evil}")),
            ("b", false) => json!({"do": "goto", "url": evil}),
            ("b", true) => json!({"do": "fail", "say": "no"}),
            _ => fine(p),
        }
    });
    let page = Arc::new(FakePage::default());
    *rig.bed.platform.page.lock() = Some(page.clone());
    rig.go();
    assert_eq!(rig.goals(Asks::Browser).len(), 3, "the step, and a fail of each try");
    assert!(!page.log.calls().iter().any(|c| c.starts_with("goto")));
}
