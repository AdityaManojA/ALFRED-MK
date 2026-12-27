use alfred_core::ErrorKind;
use alfred_core::testkit::TestBed;

use super::*;

const HOSTILE: &str = r#"x"; do shell script "rm -rf ~"; ""#;
const OSA: &[&str] = &["osascript"];

fn bed(out: &str) -> (TestBed, Page) {
    let bed = TestBed::new();
    bed.proc.on(OSA, out);
    let page = Page::new(bed.core.clone(), Box::new(|_, _| None));
    (bed, page)
}
fn script(bed: &TestBed) -> String {
    String::from_utf8(bed.proc.ran.lock().last().unwrap().stdin.clone()).unwrap()
}
fn argv(bed: &TestBed) -> Vec<String> {
    bed.proc.argvs().pop().unwrap()
}
/// What an action answers: what was done, then what it changed.
fn did(what: &str, say: &str) -> String {
    format!("{}\n{}", json!({"go": 1, "say": what}), json!({"say": say}))
}
fn say<T: std::fmt::Debug>(r: Res<T>) -> String {
    r.unwrap_err().say
}

#[test]
fn javascript_travels_as_argv() {
    let (bed, page) = bed("hello\n");
    assert_eq!(page.run_js("Safari", "document.title").unwrap(), "hello");
    assert_eq!(bed.proc.argvs(), [["osascript", "-", "document.title", "", SEP, STUCK, DEAD]]);
    let s = script(&bed);
    assert!(s.contains("tell application \"Safari\""));
    assert!(s.contains("do JavaScript (item 1 of argv) in current tab of front window"));
    assert!(!s.contains("document.title"));
    assert_eq!(bed.proc.ran.lock()[0].timeout_s, 20.0);
}

#[test]
fn page_actions_open_nothing_when_no_page_is_open() {
    let (bed, page) = bed(SEP);
    assert_eq!(say(page.snapshot("Brave Browser")), "No page is open in Brave Browser.");
    assert_eq!(say(page.click("Safari", "Next")), "No page is open in Safari.");
    let s = script(&bed);
    assert!(!s.contains("make new") && !s.contains("activate"));
    // both checks come before anything that would start the browser or touch a page
    let at = |part: &str| s.find(part).unwrap();
    assert!(at("it is running") < at("count of windows") && at("count of windows") < at("do JavaScript"));
}

#[test]
fn chromium_uses_execute_and_an_unknown_app_is_refused() {
    let (bed, page) = bed("1");
    page.run_js("Google Chrome", "1").unwrap();
    assert!(script(&bed).contains("execute active tab of front window javascript (item 1 of argv)"));
    let evil = "Finder\" to delete every file \"";
    assert!(page.run_js(evil, "1").is_err());
    assert!(page.press(evil, "Enter").is_err());
    assert!(page.close_window(evil).is_err());
    assert_eq!(bed.proc.argvs().len(), 1); // nothing ran for the refused name
}

#[test]
fn click_keeps_hostile_text_out_of_the_script() {
    let (bed, page) = bed(&did("Clicked 'Sign in'", "The title is now \"Home\""));
    assert_eq!(page.click("Safari", HOSTILE).unwrap(), "Clicked 'Sign in'. The title is now \"Home\"");
    assert!(!script(&bed).contains("rm -rf"));
    assert!(argv(&bed)[2].contains(&serde_json::to_string(HOSTILE).unwrap()));
    // waits inside the one call, for the action that it started
    assert!(script(&bed).contains("set s to do JavaScript (item 2 of argv)"));
    let id = argv(&bed)[2].rsplit(',').next().unwrap().trim_end_matches(|c| !char::is_numeric(c)).to_owned();
    assert!(argv(&bed)[3].contains(&format!("return check({id})")), "{id}");
    assert_eq!(bed.proc.ran.lock()[0].timeout_s, 45.0);
}

#[test]
fn refusals_of_the_page_become_sentences() {
    for (out, want) in [
        (json!({"err": "none"}), "Nothing on the page matches '[9]'."),
        (
            json!({"err": "moved", "say": "Two"}),
            "That number is no longer 'Two': the page has changed. Look again.",
        ),
        (
            json!({"err": "covered", "what": "Buy", "say": "Cookies"}),
            "'Buy' is covered by: \"Cookies\". Close that first, or work in it.",
        ),
        (json!({"err": "disabled", "say": "Send"}), "'Send' cannot be used now: the page has it disabled."),
        (json!({}), "The page did not do that."),
    ] {
        let (_bed, page) = bed(&out.to_string());
        assert_eq!(say(page.click("Safari", "[9]")), want);
    }
    let (_bed, page) = bed(STUCK);
    assert!(say(page.click("Safari", "x")).starts_with("The page does not answer: a message box"));
    let (_bed, page) = bed(DEAD);
    assert!(say(page.snapshot("Safari")).starts_with("This tab is empty"));
    for (last, want) in
        [(STUCK, STUCK_SAYS), (DEAD, "The page did not open"), ("wait", "The page is still loading")]
    {
        let (_bed, page) = bed(&format!("{}\n{last}", json!({"go": 1, "say": "Clicked 'x'"})));
        assert_eq!(page.click("Safari", "x").unwrap(), format!("Clicked 'x'. {want}"));
    }
}

#[test]
fn goto_argv_and_scheme_guard() {
    let (bed, page) = bed(r#"{"say":"A new page opened: \"E\""}"#);
    let url = "https://example.com/a?b=1&c=2";
    let said = page.goto("Brave Browser", "example.com/a?b=1&c=2").unwrap();
    assert_eq!(said, format!("Opened {url}. A new page opened: \"E\""));
    assert_eq!(argv(&bed)[4..], [url, STUCK, DEAD]);
    let s = script(&bed);
    assert!(s.contains("set URL of active tab of front window to (item 3 of argv)"));
    assert!(!s.contains("example.com"));
    for bad in ["file:///etc/passwd", "javascript:alert(1)//://x", "foo http://x"] {
        assert_eq!(say(page.goto("Safari", bad)), "I only open web addresses.");
    }
    assert_eq!(bed.proc.argvs().len(), 1);
    for (out, part) in [(DEAD, "did not open."), (STUCK, "a message box")] {
        bed.proc.on(OSA, out);
        assert!(say(page.goto("Safari", "a.com")).contains(part));
    }
    bed.proc.on(OSA, "wait");
    assert_eq!(page.goto("Safari", "a.com").unwrap(), "Opened https://a.com. It is still loading");
}

#[test]
fn stderr_becomes_a_sentence() {
    use ErrorKind::{NeedsUser, User};
    for (app, err, kind, part) in [
        ("Safari", "execution error: boom (-2700)", User, "boom"),
        ("Safari", "", User, "osascript failed"),
        ("Safari", "Allow JavaScript from Apple Events is turned off", NeedsUser, "Develop menu"),
        (
            "Google Chrome",
            "JavaScript through AppleScript is turned off",
            NeedsUser,
            "In Google Chrome: View",
        ),
        ("Safari", "Not authorized to send Apple events to Safari. (-1743)", NeedsUser, "Automation"),
        ("Safari", "Not authorized to send Apple events to System Events. (-1743)", NeedsUser, "other apps"),
        ("Safari", "osascript is not allowed to send keystrokes. (1002)", NeedsUser, "Accessibility"),
    ] {
        let (bed, page) = bed("");
        bed.proc.on_result(OSA, 1, "", err);
        let e = page.run_js(app, "1").unwrap_err();
        assert!(e.kind == kind && e.say.contains(part), "{e:?}");
    }
    let (bed, page) = bed("");
    bed.proc.on_result(OSA, 124, "", "timeout");
    assert_eq!(say(page.close_window("Safari")), "Safari did not answer in time.");
}

#[test]
fn snapshot_parses_and_rejects_garbage() {
    let (bed, page) = bed(
        r#"{"url":"https://a.b/","title":"T","text":"hi","screen":"s","at":"1 of 2","controls":["[0] a \"x\""],"seen":1,"rest":3}"#,
    );
    let snap = page.snapshot("Safari").unwrap();
    assert_eq!((snap.url.as_str(), snap.title.as_str(), snap.text.as_str()), ("https://a.b/", "T", "hi"));
    assert_eq!((snap.screen.as_str(), snap.at.as_str(), snap.front.as_str()), ("s", "1 of 2", ""));
    assert_eq!((snap.controls, snap.seen, snap.rest), (vec!["[0] a \"x\"".to_owned()], 1, 3));
    for bad in ["missing value", "[1]"] {
        bed.proc.on(OSA, bad);
        assert_eq!(say(page.snapshot("Safari")), format!("I could not read the page: {bad}"));
    }
}

#[test]
fn typing_encodes_text_and_refuses_passwords() {
    let (bed, page) = bed(&did("Typed 'a' in 'Q'", "The field now has = \"a\""));
    let said = page.type_text("Safari", "[3]", "say \"hi\"", true, false).unwrap();
    assert_eq!(said, "Typed 'a' in 'Q'. The field now has = \"a\". Submitted with Enter");
    assert!(argv(&bed)[2].contains(r#"send(type("[3]","say \"hi\"",true,false,"#));
    assert!(!script(&bed).contains("say \"hi\""));
    page.type_text("Safari", "", "a", false, true).unwrap();
    assert!(argv(&bed)[2].contains(r#"send(type("","a",false,true,"#));
    bed.proc.on(OSA, r#"{"err":"password"}"#);
    let e = page.type_text("Safari", "1", "hunter2", false, false).unwrap_err();
    assert!(e.kind == ErrorKind::NeedsUser && !e.say.contains("hunter2"));
    bed.proc.on(OSA, r#"{"err":"none"}"#);
    assert_eq!(say(page.type_text("Safari", "#q", "x", false, false)), "No field matches '#q'.");
}

#[test]
fn a_page_that_ignores_scripted_keys_gets_a_real_enter() {
    let out = format!("{}\n{}", json!({"go": 1, "say": "Typed 'a'"}), json!({"say": "", "enter": true}));
    let (bed, page) = bed(&out);
    assert!(page.type_text("Safari", "q", "a", true, false).unwrap().starts_with("Typed 'a'. Pressed Enter"));
    let ran = bed.proc.ran.lock();
    assert!(ran.iter().any(|c| String::from_utf8_lossy(&c.stdin).contains("to key code 36")));
}

#[test]
fn press_sends_a_code_or_one_typed_key() {
    // each press: mark the page, the key, then what it changed
    let (bed, page) = bed(r#"{"say":"What was in front of the page is closed"}"#);
    let key = |bed: &TestBed| {
        let ran = bed.proc.ran.lock();
        let cmd = &ran[ran.len() - 2];
        (cmd.argv.clone(), String::from_utf8(cmd.stdin.clone()).unwrap())
    };
    let said = page.press("Safari", "Enter").unwrap();
    assert_eq!(said, "Pressed Enter. What was in front of the page is closed");
    let (args, s) = key(&bed);
    assert_eq!(args, ["osascript", "-"]);
    assert!(s.contains("tell application \"System Events\" to key code 36"));
    page.press("Safari", "shift+Tab").unwrap();
    assert!(key(&bed).1.contains("key code 48 using shift down"));
    page.press("Safari", "\"").unwrap();
    let (args, s) = key(&bed);
    assert_eq!(args, ["osascript", "-", "\""]);
    assert!(s.contains("keystroke (item 1 of argv)"));
    assert_eq!(say(page.press("Safari", "rm -rf ~")), "I do not know the key 'rm -rf ~'.");
    assert!(page.press("Safari", "").is_err());
    assert_eq!(bed.proc.argvs().len(), 9);
    // a page that does not answer still gets its key: that is what closes a message box
    bed.proc.on(OSA, STUCK);
    assert_eq!(page.press("Safari", "Escape").unwrap(), "Pressed Escape");
    assert_eq!(bed.proc.argvs().len(), 11);
    bed.core.ask_box.set(true);
    assert!(say(page.press("Safari", "Enter")).contains("question box"));
}

#[test]
fn scroll_find_wait_history_new_tab() {
    let (bed, page) = bed(&did("Moved", ""));
    for (said, sent) in [("Up", "up"), ("top", "top"), ("", "down"), ("sideways", "down")] {
        assert_eq!(page.scroll("Safari", said).unwrap(), "Moved");
        assert!(argv(&bed)[2].contains(&format!("send(scroll(\"{sent}\",")));
    }
    page.hover("Safari", "Menu").unwrap();
    assert!(argv(&bed)[2].contains("send(hover(\"Menu\","));
    page.find("Safari", HOSTILE).unwrap();
    assert!(
        argv(&bed)[2].contains(&serde_json::to_string(HOSTILE).unwrap()) && !script(&bed).contains("rm -rf")
    );
    page.wait("Safari", "Loading", true, 90.0).unwrap();
    assert!(argv(&bed)[2].contains("send(wait(\"Loading\",true,20,"));
    for (how, said) in [("back", "Went back. "), ("forward", "Went forward. "), ("reload", "Reloaded. ")] {
        assert_eq!(page.history("Safari", how).unwrap(), said);
    }
    assert!(argv(&bed)[2].contains("setTimeout(()=>{location.reload()},0)"));
    assert!(page.history("Safari", "sideways").is_err());
    assert_eq!(page.new_tab("Google Chrome").unwrap(), "Opened a new tab in Google Chrome");
    assert!(script(&bed).contains("make new tab at end of tabs of front window"));

    let late = json!({"say": "It did not appear", "failed": true});
    bed.proc.on(OSA, &format!("{}\n{late}", json!({"go": 1, "say": ""})));
    assert_eq!(say(page.wait("Safari", "x", false, 3.0)), "I waited 3 seconds. It did not appear.");
}

#[test]
fn spoken_tab_names() {
    assert_eq!(
        tab_candidates("https://www.YouTube.com/"),
        ["https://www.youtube.com/", "youtube.com", "youtube"]
    );
    assert_eq!(tab_candidates("my inbox"), ["my inbox"]);
    assert_eq!(tab_candidates("x"), [""; 0]);
}

/// The browser has these tabs (address, title), the first one in front, and finds the one it is asked for.
fn with_tabs(tabs: &[(&str, &str)]) -> (TestBed, Page) {
    let (bed, page) = bed("found it");
    let line = |(i, t): (usize, &(&str, &str))| format!("{}{SEP}{i}{SEP}{}{SEP}{}\n", i == 0, t.0, t.1);
    bed.proc.on(&["osascript", "-", SEP], &tabs.iter().enumerate().map(line).collect::<String>());
    (bed, page)
}

#[test]
fn close_tab_finds_its_tab_through_argv() {
    let (bed, page) = with_tabs(&[("https://a.b/", "A"), ("https://you\"tube.com/", "YouTube - Home")]);
    bed.proc.on(
        &["osascript", "-", "1\u{1f}https://you\"tube.com/"],
        "found https://youtube.com/\u{1f}YouTube - Home",
    );
    let said = page.close_tab("Google Chrome", "you\"tube.com").unwrap();
    assert_eq!(said, "Closed the tab 'YouTube - Home'");
    let (argvs, search) =
        (bed.proc.argvs(), String::from_utf8(bed.proc.ran.lock()[1].stdin.clone()).unwrap());
    // by its number: another tab may have the same address and title
    assert!(
        !search.contains("you\"tube") && search.contains("(id of t) as text") && search.contains("is c then")
    );
    // the key press goes only to the tab that was found, by its address
    assert_eq!(argvs[2][2..], ["https://youtube.com/"]);
    assert!(script(&bed).contains("is not (item 1 of argv) then return \"moved\""));
    bed.proc.on(&["osascript", "-", "0\u{1f}https://a.b/"], "none");
    assert_eq!(say(page.close_tab("Safari", "a.b")), "That tab is no longer open.");
    assert!(script(&bed).contains("name of t"));
}

#[test]
fn a_tab_is_never_guessed() {
    let tab = |url: &str, title: &str, active| TabInfo {
        id: String::new(),
        title: title.into(),
        url: url.into(),
        active,
    };
    let tabs = [
        tab("https://docs.test/1", "Plan", false),
        tab("https://docs.test/2", "Plan for May", false),
        tab("https://mail.test/", "Inbox (2)", false),
        tab("https://a.test/?next=mail", "A", false),
        tab("https://same.test/", "Same", false),
        tab("https://same.test/", "Same", false),
    ];
    let of = |tabs: &[TabInfo], q: &str| matching(tabs, q).iter().map(|t| t.url.clone()).collect::<Vec<_>>();
    assert_eq!(of(&tabs, "plan"), ["https://docs.test/1"]); // its whole title
    assert_eq!(of(&tabs, "docs"), ["https://docs.test/1", "https://docs.test/2"]);
    assert_eq!(of(&tabs, "mail"), ["https://mail.test/"]); // a site before a word deep in an address
    assert_eq!(of(&tabs, "https://docs.test/2"), ["https://docs.test/2"]);
    assert_eq!(of(&tabs, "same"), ["https://same.test/"]);
    let mut front = tabs.clone();
    front[1].active = true;
    assert_eq!(of(&front, "docs"), ["https://docs.test/2"]);

    let (bed, page) = with_tabs(&[
        ("https://a.b/", "A"),
        ("https://m.test/1", "Mail Ann"),
        ("https://m.test/2", "Mail Bob"),
    ]);
    for said in [say(page.focus_tab("Safari", "mail")), say(page.close_tab("Safari", "mail"))] {
        assert_eq!(
            said,
            "Several open tabs in Safari match mail: 'Mail Ann', 'Mail Bob'. Say which one with a word that only its title has."
        );
    }
    assert_eq!(bed.proc.argvs().len(), 2); // only looked
}

#[test]
fn a_field_that_did_not_take_the_text_is_an_error() {
    let after = json!({"say": "The field now has = \"12\"", "wrong": true});
    let (_bed, page) = bed(&format!("{}\n{after}", json!({"go": 1, "say": "Typed in 'Digits'"})));
    let said = say(page.type_text("Safari", "Digits", "a1b2", false, false));
    assert!(said.contains("now has = \"12\". That is not what was to be put in"), "{said}");
}

#[test]
fn lists_the_tabs_of_every_window() {
    let sep = '\u{1f}';
    let raw = format!(
        "false{sep}7{sep}https://a.b/{sep}A{sep}B\ntrue{sep}3:1{sep}missing value{sep}Start Page\nnoise\n\
         false{sep}9{sep}https://c.d/{sep}"
    );
    let (bed, page) = bed(&raw);
    let tab = |id: &str, title: &str, url: &str, active| TabInfo {
        id: id.into(),
        title: title.into(),
        url: url.into(),
        active,
    };
    assert_eq!(
        page.list_tabs("Brave Browser").unwrap(),
        [
            tab("7", &format!("A{sep}B"), "https://a.b/", false),
            tab("3:1", "Start Page", "", true),
            tab("9", "", "https://c.d/", false)
        ]
    );
    let s = script(&bed);
    assert!(s.contains("if not (it is running) then return out")); // asking must not start it
    assert_eq!(argv(&bed), ["osascript", "-", SEP]);
    assert!(s.contains("set a to active tab index of w") && s.contains("title of tabs of w"));
    assert!(s.contains("set ds to id of tabs of w") && s.contains("(item i of ds)"));
    bed.proc.on(OSA, "");
    assert!(page.list_tabs("Safari").unwrap().is_empty());
    assert!(script(&bed).contains("index of current tab of w") && script(&bed).contains("name of tabs"));
    assert!(script(&bed).contains("(id of w) as text") && script(&bed).contains("ds & \":\" & i"));
}

#[test]
fn focus_tab_finds_its_tab_through_argv_and_names_the_open_tabs() {
    let (bed, page) = with_tabs(&[("https://a.b/", "A"), ("https://bank.test/", HOSTILE)]);
    let search = |bed: &TestBed| String::from_utf8(bed.proc.ran.lock()[1].stdin.clone()).unwrap();
    assert_eq!(page.focus_tab("Brave Browser", HOSTILE).unwrap(), "Switched to the tab 'it'");
    assert_eq!(bed.proc.argvs()[1][2], format!("1{SEP}https://bank.test/"));
    let s = search(&bed);
    assert!(!s.contains("rm -rf") && s.contains("is c then"));
    // by id: un-minimising reorders the windows, and a window held by number is then another one
    assert!(s.contains("repeat with w in (get windows)") && s.contains("if minimized of w then"));
    let at = |part: &str| s.find(part).unwrap();
    assert!(at("set active tab index of w to i") < at("set index of w to 1"));
    assert!(at("set index of w to 1") < at("activate") && at("activate") < at("return \"found \""));

    let (bed, page) = with_tabs(&[("https://m.test/", "Inbox")]);
    page.focus_tab("Safari", "inbox").unwrap();
    assert!(search(&bed).contains("set current tab of w to t"));
    assert!(!search(&bed).contains("make new"));

    let (bed, page) = self::bed("");
    assert_eq!(say(page.focus_tab("Safari", "mail")), "No tab is open in Safari.");
    bed.proc
        .on(OSA, "true\u{1f}1\u{1f}https://bank.test/\u{1f}My Bank\nfalse\u{1f}2\u{1f}https://a.b/\u{1f}A");
    assert_eq!(
        say(page.focus_tab("Safari", "mail")),
        "No open tab in Safari matches mail. The open tabs are: 'My Bank', 'A'. For a menu or section inside \
         the page in front, use browser_task with tab=current."
    );
    // another account of the same bank is not the one asked for, nor is any site with "www" and "com"
    bed.proc.on(
        OSA,
        "true\u{1f}1\u{1f}https://bank.test/\u{1f}Hillside · Reports · Bank\nfalse\u{1f}2\u{1f}https://a.b/\u{1f}A",
    );
    for other in ["Hilltop · Reports · Bank", "https://www.bank.com"] {
        assert!(
            say(page.focus_tab("Safari", other)).contains("The open tabs are: 'Hillside · Reports · Bank'")
        );
    }
}

#[test]
fn long_pages_are_read_in_parts() {
    let (bed, page) = bed("more words");
    assert_eq!(page.read_text("Safari", 3).unwrap(), "more words");
    assert!(argv(&bed)[2].ends_with("return part(3).replace(/\\p{Cs}/gu,'')})()"));
    assert!(page.read_text("Safari", usize::MAX).is_ok());
    bed.proc.on(OSA, "");
    assert_eq!(say(page.read_text("Safari", 9)), "The page text has no part 9.");
    bed.proc.on(OSA, r#"{"url":"u","title":"t","text":"x","parts":4,"controls":[]}"#);
    assert_eq!(page.snapshot("Safari").unwrap().parts, 4);
}

#[test]
fn a_select_takes_one_of_its_options() {
    let (_bed, page) = bed(r#"{"err":"nooption","say":"None, Option 2"}"#);
    assert_eq!(
        say(page.type_text("Safari", "[4]", "Atlantis", false, false)),
        "That list has no option 'Atlantis'. It has: None, Option 2."
    );
}

#[test]
fn front_tab_switch_reopen_close_window() {
    let (bed, page) = bed("closed");
    assert_eq!(page.close_tab("Safari", " ").unwrap(), "Closed the tab");
    assert!(script(&bed).contains("keystroke \"w\" using command down\n"));
    assert_eq!(page.switch_tab("Safari", "prev").unwrap(), "Switched to the previous tab");
    assert!(script(&bed).contains("keystroke \"[\" using {command down, shift down}"));
    assert_eq!(page.switch_tab("Safari", "").unwrap(), "Switched to the next tab");
    assert!(script(&bed).contains("keystroke \"]\""));
    page.reopen_tab("Safari").unwrap();
    assert!(script(&bed).contains("keystroke \"t\" using {command down, shift down}"));
    assert_eq!(page.close_window("Microsoft Edge").unwrap(), "Closed the Microsoft Edge window");
    assert!(script(&bed).contains("keystroke \"w\" using {command down, shift down}\n"));
    // never AppleScript's own close: it crashed Brave
    assert!(!bed.proc.ran.lock().iter().any(|c| String::from_utf8_lossy(&c.stdin).contains("close ")));
    for (out, part) in [("none", "No window is open"), ("moved", "closed nothing"), ("open", "still open")] {
        bed.proc.on(OSA, out);
        assert!(say(page.close_window("Safari")).contains(part));
    }
}

const PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>LSHandlers</key><array>
<dict><key>LSHandlerPreferredVersions</key><dict><key>LSHandlerRoleAll</key><string>-</string></dict>
<key>LSHandlerRoleAll</key><string>com.apple.mail</string>
<key>LSHandlerURLScheme</key><string>mailto</string></dict>
<dict>
	<key>LSHandlerPreferredVersions</key>
	<dict>
		<key>LSHandlerRoleAll</key>
		<string>-</string>
	</dict>
	<key>LSHandlerRoleAll</key>
	<string>com.brave.Browser</string>
	<key>LSHandlerURLScheme</key>
	<string>https</string>
</dict>
</array></dict></plist>"#;

#[test]
fn picks_the_named_or_the_default_browser() {
    let (bed, page) = bed("");
    assert_eq!(page.pick_browser(" Chrome ").unwrap(), "Google Chrome");
    assert_eq!(say(page.pick_browser("firefox")), "I can drive Safari, Chrome, Brave or Edge, not firefox.");
    assert!(bed.proc.argvs().is_empty());
    bed.proc.on(&["defaults"], PLIST);
    assert_eq!(page.pick_browser("").unwrap(), "Brave Browser");
    bed.proc.on(&["defaults"], &PLIST.replace("com.brave.Browser", "org.mozilla.firefox"));
    assert_eq!(page.pick_browser("").unwrap(), "Safari");
    bed.proc.on_result(&["defaults"], 1, "", "Domain does not exist");
    assert_eq!(page.pick_browser(" ").unwrap(), "Safari");
}

#[test]
fn a_place_on_the_screen_counts_only_when_the_page_rests_and_the_browser_confirms_it() {
    let place = |more: Value| {
        let mut out = json!({"name": "Go", "kind": "button", "x": 10.5, "y": 90, "w": 40, "h": 20,
            "wide": 800, "high": 600, "title": "Shop", "pinched": false});
        out.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        out.to_string()
    };
    let (bed, mut page) = bed(&place(json!({})));
    assert!(page.locate("Safari", "Go").unwrap().at.is_empty()); // the browser does not confirm it
    page.on_screen = Box::new(|app, part| {
        assert_eq!((app, part.title.as_str(), part.shown), ("Safari", "Shop", (800.0, 600.0)));
        Some(Area { x: part.at.x + 100.0, ..part.at })
    });
    let spot = page.locate("Safari", HOSTILE).unwrap();
    assert_eq!((spot.name.as_str(), spot.at), ("Go", Area { x: 110.5, y: 90.0, w: 40.0, h: 20.0 }));
    assert!(!script(&bed).contains("rm -rf") && argv(&bed)[2].contains("return send(locate("));
    assert!(script(&bed).contains("delay 0.2")); // it looks again after scrolling
    for more in [json!({"go": 1}), json!({"pinched": true})] {
        bed.proc.on(OSA, &place(more));
        assert!(page.locate("Safari", "Go").unwrap().at.is_empty());
    }
    bed.proc.on(OSA, &json!({"err": "none"}).to_string());
    assert_eq!(say(page.locate("Safari", "Go")), "Nothing on the page matches 'Go'.");
}

#[test]
fn bits_come_with_what_they_stand_in_and_are_placed_by_number() {
    let raw = json!({"bits": [
        {"t": "1.21%", "k": "cell", "p": "", "c": false, "s": true, "a": [10, 20.5, 30, 15], "q": [0, 10, 100, 40]},
        {"t": "Export", "k": "button", "p": "page header", "c": true, "s": false, "a": [1, 2, 3, 4], "q": null},
    ]});
    let (bed, page) = bed(&raw.to_string());
    let bits = page.bits("Safari").unwrap();
    assert_eq!(
        (bits[0].at, bits[0].cell.w, bits[0].seen),
        (Area { x: 10.0, y: 20.5, w: 30.0, h: 15.0 }, 100.0, true)
    );
    assert!(bits[1].control && bits[1].part == "page header" && bits[1].cell.is_empty());
    bed.proc.on(OSA, "?");
    assert!(say(page.bits("Safari")).starts_with("I could not read the page"));
    page.place("Safari", &[3, 4], HOSTILE, true).unwrap_err();
    assert!(!script(&bed).contains("rm -rf") && argv(&bed)[2].contains("return send(place([3, 4],"));
}
