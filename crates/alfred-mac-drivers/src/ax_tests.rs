use std::sync::atomic::{AtomicUsize, Ordering};

use alfred_core::ErrorKind;
use alfred_core::bus::{Event, EventKind};
use alfred_core::marks::MarkOp;
use alfred_core::platform::Perm;
use alfred_core::testkit::TestBed;

use super::*;

/// An element is its attributes and what it refuses.
#[derive(Debug, Default, PartialEq)]
struct Node {
    attrs: Vec<(&'static str, Val<El>)>,
    refuse: Vec<&'static str>,
}
type El = Arc<Node>;
fn node(attrs: Vec<(&'static str, Val<El>)>) -> El {
    Arc::new(Node { attrs, refuse: vec![] })
}
fn refusing(attrs: Vec<(&'static str, Val<El>)>, refuse: &[&'static str]) -> El {
    Arc::new(Node { attrs, refuse: refuse.to_vec() })
}
const UNREAD: &str = "typed, but the field does not tell what it has: look";
fn t(s: &str) -> Val<El> {
    Val::Text(s.into())
}

struct Fake {
    trusted: bool,
    root: El,
    app: Option<App>,
    /// `running` finds the app from this look on.
    starts_after: usize,
    looks: AtomicUsize,
    /// What a hit test finds: the first one whose box has the point.
    hits: Vec<((f64, f64, f64, f64), El)>,
    did: Arc<Mutex<Vec<String>>>,
    /// The app is in front, or comes there when asked to.
    front: Mutex<bool>,
    stays_behind: bool,
    /// What was put into the fields that tell their text.
    texts: Mutex<Vec<(El, String)>>,
}
impl Native for Fake {
    type El = El;
    fn trusted(&self) -> bool {
        self.trusted
    }
    fn running(&self, _: &str) -> Option<App> {
        let look = self.looks.fetch_add(1, Ordering::Relaxed);
        self.app.clone().filter(|_| look >= self.starts_after)
    }
    fn regular_apps(&self) -> Vec<App> {
        self.app.iter().cloned().collect()
    }
    fn activate(&self, pid: i32) {
        self.did.lock().push(format!("activate {pid}"));
        *self.front.lock() |= !self.stays_behind;
    }
    fn app_element(&self, _: i32) -> El {
        self.root.clone()
    }
    fn attr(&self, el: &El, name: &str) -> Option<Val<El>> {
        if name == "AXFrontmost" {
            return Some(Val::Bool(*self.front.lock()));
        }
        if name == "AXValue"
            && let Some((_, now)) = self.texts.lock().iter().rev().find(|(e, _)| Arc::ptr_eq(e, el))
        {
            return Some(Val::Text(now.clone()));
        }
        el.attrs.iter().find(|(n, _)| *n == name).map(|(_, v)| v.clone())
    }
    fn hit(&self, _: &El, x: f64, y: f64) -> Option<El> {
        let inside = |b: &(f64, f64, f64, f64)| x >= b.0 && y >= b.1 && x < b.0 + b.2 && y < b.1 + b.3;
        self.hits.iter().find(|h| inside(&h.0)).map(|h| h.1.clone())
    }
    fn set(&self, el: &El, name: &str, value: &Val<El>) -> bool {
        self.did.lock().push(format!("{name}={value:?}"));
        if let (false, Val::Text(new), Some(Val::Text(old))) =
            (el.refuse.contains(&name), value, self.attr(el, "AXValue"))
        {
            let now = if name == "AXSelectedText" { old + new } else { new.clone() };
            self.texts.lock().push((el.clone(), now));
        }
        !el.refuse.contains(&name)
    }
    fn act(&self, el: &El, action: &str) -> bool {
        self.did.lock().push(action.into());
        !el.refuse.contains(&action)
    }
    fn post_key(&self, code: u16, flags: u64, down: bool) -> bool {
        self.did.lock().push(format!("key {code} {flags:#x} {down}"));
        true
    }
    fn click(&self, x: f64, y: f64) -> bool {
        self.did.lock().push(format!("click {x} {y}"));
        true
    }
    fn visible_frame(&self) -> Option<(f64, f64, f64, f64)> {
        Some((0.0, 25.0, 1440.0, 800.0))
    }
}

type Did = Arc<Mutex<Vec<String>>>;
fn with(root: El, change: impl FnOnce(&mut Fake)) -> (TestBed, Ax<Fake>, Did) {
    let (bed, did) = (TestBed::new(), Did::default());
    let app = Some(App { pid: 7, name: "Notes".into() });
    let looks = AtomicUsize::new(0);
    let mut fake = Fake {
        trusted: true,
        root,
        app,
        starts_after: 0,
        looks,
        hits: vec![],
        did: did.clone(),
        front: Mutex::new(true),
        stays_behind: false,
        texts: Mutex::default(),
    };
    change(&mut fake);
    let owner = Some((7, fake.root.clone()));
    let ax = Ax::new(bed.core.clone(), fake);
    *ax.owner.lock() = owner; // the tests put their elements into `refs` themselves
    (bed, ax, did)
}
fn plain(root: El) -> (TestBed, Ax<Fake>, Did) {
    with(root, |_| {})
}
fn say<T: std::fmt::Debug>(r: Res<T>) -> String {
    r.unwrap_err().say
}

#[test]
fn key_codes() {
    let got = ["a", "s", "v", "b", "n", "m", "l", ".", "0", "return", "tab", "space", "escape", "up"]
        .map(|k| key_code(k).unwrap());
    assert_eq!(got, [0, 1, 9, 11, 45, 46, 37, 47, 29, 36, 48, 49, 53, 126]);
    assert!(["\0", "", "nosuchkey", "é"].iter().all(|k| key_code(k).is_none()));
}

#[test]
fn combos() {
    assert_eq!(parse_combo("Cmd+Shift+N").unwrap(), (45, COMMAND | SHIFT));
    assert_eq!(parse_combo(" ctrl + alt + Delete").unwrap(), (51, CONTROL | OPTION));
    assert_eq!(parse_combo("Return").unwrap(), (36, 0));
    assert_eq!(say(parse_combo("cmd+nosuchkey")), "Unknown key 'cmd+nosuchkey'.");
    assert_eq!(say(parse_combo("")), "Unknown key ''.");
    assert_eq!(say(parse_combo("hyper+n")), "Unknown modifier 'hyper'.");
}

#[test]
fn a_key_goes_down_and_up() {
    let (_bed, ax, did) = plain(node(vec![]));
    assert_eq!(ax.key("Cmd+Shift+N").unwrap(), "pressed Cmd+Shift+N");
    assert_eq!(*did.lock(), ["key 45 0x120000 true", "key 45 0x120000 false"]);
}

#[test]
fn menu_paths() {
    assert_eq!(menu_names("File > New Window >"), ["File", "New Window"]);
    assert_eq!(plain_title(" Open… "), plain_title("open..."));
}

fn notes_window() -> El {
    let group = node(vec![
        ("AXRole", t("AXGroup")),
        (
            "AXChildren",
            Val::Els(vec![
                node(vec![
                    ("AXRole", t("AXTextField")),
                    ("AXValue", t("s3cret")),
                    ("AXSubrole", t("AXSecureTextField")),
                ]),
                node(vec![
                    ("AXRole", t("AXButton")),
                    ("AXTitle", t("Delete")),
                    ("AXEnabled", Val::Bool(false)),
                ]),
            ]),
        ),
    ]);
    let hidden = node(vec![("AXRole", t("AXButton")), ("AXTitle", t("hidden"))]);
    node(vec![
        ("AXRole", t("AXWindow")),
        ("AXTitle", t("Notes")),
        (
            "AXChildren",
            Val::Els(vec![
                node(vec![("AXRole", t("AXButton")), ("AXTitle", t("New Note"))]),
                node(vec![("AXRole", t("AXImage")), ("AXDescription", t("decoration"))]),
                group,
                node(vec![("AXRole", t("AXMenu")), ("AXChildren", Val::Els(vec![hidden]))]),
            ]),
        ),
    ])
}

#[test]
fn snapshot_numbers_elements() {
    let (_bed, ax, _) = plain(node(vec![("AXFocusedWindow", Val::El(notes_window()))]));
    let snap = ax.snapshot("Notes").unwrap();
    assert_eq!((snap.app.as_str(), snap.window.as_str()), ("Notes", "Notes"));
    assert_eq!(
        snap.elements,
        ["[1] Button \"New Note\"", "[2] TextField \"\"", "[3] Button \"Delete\" (disabled)"]
    );
    assert_eq!(ax.press(1).unwrap(), "pressed");
    assert_eq!(say(ax.press(9)), "There is no element 9 in the last snapshot.");
    assert_eq!(say(ax.press(0)), "There is no element 0 in the last snapshot.");
    let e = ax.set_text(2, "hunter2", false).unwrap_err();
    assert!(e.kind == ErrorKind::NeedsUser && e.say.contains("password field"));
}

#[test]
fn snapshot_falls_back_to_other_windows_and_stops_at_the_limit() {
    let many = (0..300).map(|_| node(vec![("AXRole", t("AXButton"))])).collect();
    let win = node(vec![("AXChildren", Val::Els(many))]);
    let (_bed, ax, _) = plain(node(vec![("AXWindows", Val::Els(vec![win]))]));
    let snap = ax.snapshot("Notes").unwrap();
    assert_eq!((snap.window.as_str(), snap.elements.len()), ("(untitled)", MAX_ELEMENTS));
    let (_bed, ax, _) = plain(node(vec![]));
    assert_eq!(ax.snapshot("Notes").unwrap().window, "(no window open)");
    let (_bed, ax, _) = with(node(vec![]), |f| f.app = None);
    assert_eq!(say(ax.snapshot("Notes")), "Notes is not running.");
}

#[test]
fn labels() {
    let (_bed, ax, _) = plain(node(vec![]));
    let label = |attrs| ax.label(&node(attrs));
    assert_eq!(
        label(vec![("AXTitle", t("A\n b")), ("AXDescription", t("d")), ("AXValue", t("v"))]),
        "A b | d | v"
    );
    assert_eq!(label(vec![("AXTitle", t("same")), ("AXValue", t("same"))]), "same");
    assert_eq!(label(vec![("AXIdentifier", t("_NS:12"))]), "");
    assert_eq!(label(vec![("AXHelp", t("")), ("AXPlaceholderValue", t("Search"))]), "Search");
    assert_eq!(label(vec![("AXValue", Val::Bool(true))]), "");
    assert_eq!(label(vec![("AXValue", t(&"é".repeat(300)))]).chars().count(), 80);
}

#[test]
fn nothing_works_without_the_permission() {
    let (_bed, ax, did) = with(node(vec![]), |f| f.trusted = false);
    let e = ax.snapshot("Notes").unwrap_err();
    assert_eq!((e.kind, e.say.as_str()), (ErrorKind::NeedsUser, PERMISSION_HINT));
    let again = ax.snapshot("Notes").unwrap_err();
    assert!(
        again.say.starts_with(PERMISSION_HINT)
            && again.say.contains("Repair there, or quit me and open me again")
    );
    for say in [&e.say, &again.say] {
        assert_eq!(Perm::refused_in(say), Some(Perm::Accessibility), "the window opens on that row");
    }
    assert!(ax.menu("Notes", "File").is_err() && ax.move_window("7:0", 0, 0, 1, 1).is_err());
    assert_eq!(ax.list_windows().unwrap(), []);
    assert_eq!(ax.key("cmd+n").unwrap_err().kind, ErrorKind::NeedsUser);
    assert!(did.lock().is_empty()); // no key was posted
}

#[test]
fn press_falls_back_to_a_click() {
    let place = vec![("AXPosition", Val::Point(10.0, 20.0)), ("AXSize", Val::Size(30.0, 11.0))];
    let (bed, ax, did) = plain(node(vec![]));
    *ax.refs.lock() = vec![refusing(place, &["AXPress"]), refusing(vec![], &["AXPress"])];
    assert_eq!(ax.press(1).unwrap(), "clicked at 25,25");
    let through = Event::Marks { op: MarkOp::Through };
    assert_eq!(bed.seen(EventKind::Marks), [through], "a card over it lets the click through");
    assert_eq!(*did.lock(), ["AXPress", "click 25 25.5"]);
    assert_eq!(say(ax.press(2)), "That element has no position on screen.");
}

#[test]
fn no_key_and_no_click_while_the_box_to_type_in_is_open() {
    let place = vec![("AXPosition", Val::Point(10.0, 20.0)), ("AXSize", Val::Size(30.0, 11.0))];
    let (bed, ax, did) = plain(node(vec![]));
    *ax.refs.lock() = vec![refusing(place, &["AXPress"]), node(vec![]), refusing(vec![], &["AXValue"])];
    bed.core.ask_box.set(true);
    let refused = [ax.key("return"), ax.press(1), ax.set_text(2, "x", true), ax.set_text(3, "x", false)];
    for e in refused {
        assert!(say(e).contains("question box"));
    }
    assert!(
        bed.proc.argvs().is_empty()
            && !did.lock().iter().any(|d| d.starts_with("key") || d.starts_with("click"))
    );
    assert_eq!(ax.set_text(2, "x", false).unwrap(), UNREAD, "that needs no keyboard");
}

#[test]
fn text_is_set_directly_or_typed() {
    const HOSTILE: &str = r#"x"; do shell script "rm -rf ~"; ""#;
    let (bed, ax, did) = plain(node(vec![]));
    *ax.refs.lock() = vec![node(vec![]), refusing(vec![], &["AXValue"])];
    assert_eq!(ax.set_text(1, "hello", true).unwrap(), UNREAD);
    assert_eq!(did.lock()[1..], ["AXValue=Text(\"hello\")", "key 36 0x0 true", "key 36 0x0 false"]);
    assert!(bed.proc.argvs().is_empty());
    bed.proc.on(&["osascript"], "");
    ax.set_text(2, HOSTILE, false).unwrap();
    assert_eq!(bed.proc.argvs(), [["osascript", "-", HOSTILE]]);
    let script = String::from_utf8(bed.proc.ran.lock()[0].stdin.clone()).unwrap();
    assert!(!script.contains("rm -rf") && script.contains("keystroke (item 1 of argv)"));
    bed.proc.on_result(&["osascript"], 1, "", "not allowed to send keystrokes\n");
    assert_eq!(say(ax.set_text(2, "x", false)), "not allowed to send keystrokes");
    bed.proc.on_result(&["osascript"], 1, "", "");
    assert_eq!(say(ax.set_text(2, "x", false)), "Typing failed.");
}

#[test]
fn keys_are_not_typed_into_some_other_field() {
    let (bed, ax, _) = plain(node(vec![]));
    let refuse = ["AXValue", "AXFocused"];
    let focused = vec![("AXFocused", Val::Bool(true))];
    *ax.refs.lock() = vec![refusing(vec![], &refuse), refusing(focused, &refuse)];
    assert_eq!(say(ax.set_text(1, "x", true)), "I could not put the cursor in that field.");
    assert!(bed.proc.argvs().is_empty());
    bed.proc.on(&["osascript"], "");
    assert_eq!(ax.set_text(2, "x", false).unwrap(), UNREAD); // already has the cursor
}

#[test]
fn open_app_starts_or_activates() {
    let (bed, ax, did) = plain(node(vec![]));
    assert_eq!(ax.open_app("notes").unwrap(), "Notes");
    assert_eq!(*did.lock(), ["activate 7"]);
    assert!(bed.proc.argvs().is_empty()); // a running app is not launched again

    let (bed, ax, did) = with(node(vec![]), |f| f.starts_after = 5);
    bed.proc.on(&["open"], "");
    assert_eq!(ax.open_app(" Notes ").unwrap(), "Notes");
    assert_eq!(bed.proc.argvs(), [["open", "-a", "Notes"]]);
    assert_eq!(did.lock().len(), 1);

    let (bed, ax, _) = with(node(vec![]), |f| f.app = None);
    bed.proc.on(&["open"], "");
    assert_eq!(say(ax.open_app("Slow")), "Slow did not start.");
    bed.proc.on_result(&["open"], 1, "", "Unable to find application named 'Nope'");
    assert_eq!(say(ax.open_app("Nope")), "I could not find an app called Nope.");
}

#[test]
fn open_app_refuses_paths_and_options() {
    let (bed, ax, _) = plain(node(vec![]));
    for name in ["/tmp/evil.app", "-n", "  ", "../Evil"] {
        assert!(say(ax.open_app(name)).starts_with("I could not find an app called"));
    }
    assert_eq!(ax.native.looks.load(Ordering::Relaxed), 0);
    assert!(bed.proc.argvs().is_empty());
}

#[test]
fn menus() {
    let items =
        vec![node(vec![("AXTitle", t("New Note…"))]), refusing(vec![("AXTitle", t("Close"))], &["AXPress"])];
    let menu = node(vec![("AXChildren", Val::Els(items))]);
    let file = node(vec![("AXTitle", t("File")), ("AXChildren", Val::Els(vec![menu]))]);
    let bar = node(vec![("AXChildren", Val::Els(vec![file]))]);
    let (_bed, ax, _) = plain(node(vec![("AXMenuBar", Val::El(bar))]));
    assert_eq!(ax.menu("Notes", "file > New Note...").unwrap(), "chose file > New Note...");
    assert_eq!(say(ax.menu("Notes", "Edit > Copy")), "There is no menu item 'Edit'; there is: File");
    assert_eq!(say(ax.menu("Notes", "File > Close")), "'Close' could not be chosen. It may be disabled.");
    assert_eq!(say(ax.menu("Notes", " > ")), "The menu path is empty.");
}

#[test]
fn windows_move_and_change_state() {
    let win = refusing(
        vec![
            ("AXTitle", t("Ideas")),
            ("AXPosition", Val::Point(1.9, 2.0)),
            ("AXSize", Val::Size(300.0, 200.0)),
            ("AXCloseButton", Val::El(node(vec![]))),
        ],
        &["AXFullScreen"],
    );
    let no_frame = node(vec![("AXTitle", t("odd"))]);
    let (_bed, ax, did) = plain(node(vec![("AXWindows", Val::Els(vec![no_frame, win]))]));
    let info = WindowInfo {
        id: "7:1".into(),
        app: "Notes".into(),
        title: "Ideas".into(),
        x: 1,
        y: 2,
        w: 300,
        h: 200,
    };
    assert_eq!(ax.list_windows().unwrap(), [info]);
    ax.wins.lock().clear(); // an unknown id is looked up once more
    let last = || did.lock().last().cloned().unwrap();
    ax.move_window("7:1", 10, 20, 300, 200).unwrap();
    assert_eq!(*did.lock(), ["AXPosition=Point(10.0, 20.0)", "AXSize=Size(300.0, 200.0)"]);
    ax.set_window_state("7:1", WinState::Maximize).unwrap();
    assert_eq!(last(), "AXSize=Size(1440.0, 800.0)");
    ax.set_window_state("7:1", WinState::Minimize).unwrap();
    assert_eq!(last(), "AXMinimized=Bool(true)");
    ax.set_window_state("7:1", WinState::Restore).unwrap();
    assert_eq!(last(), "AXMinimized=Bool(false)");
    ax.set_window_state("7:1", WinState::Close).unwrap();
    assert_eq!(last(), "AXPress");
    let e = say(ax.set_window_state("7:1", WinState::Fullscreen));
    assert_eq!(e, "That window would not fullscreen.");
    assert_eq!(say(ax.move_window("gone", 0, 0, 1, 1)), "That window is no longer open.");
}

#[test]
fn text_is_inserted_into_a_document_not_put_over_it() {
    let (bed, ax, did) = plain(node(vec![]));
    let area = |value| vec![("AXRole", t("AXTextArea")), ("AXValue", value)];
    let field = vec![("AXRole", t("AXTextField")), ("AXValue", t("old"))];
    let last = || did.lock().last().cloned().unwrap();
    *ax.refs.lock() = vec![
        node(area(t("eggs"))),
        node(vec![("AXRole", t("AXTextArea"))]), // its value cannot be read
        node(area(t(""))),
        node(field),
        refusing(area(t("eggs")), &["AXSelectedText"]),
    ];
    let (inside, holds) = ("typed, and it is in the text now", "typed, and the field now has 'milk'");
    for (n, set, told) in [
        (1, "AXSelectedText", inside),
        (2, "AXSelectedText", UNREAD),
        (3, "AXValue", holds),
        (4, "AXValue", holds),
    ] {
        assert_eq!(ax.set_text(n, "milk", false).unwrap(), told);
        assert_eq!(last(), format!("{set}=Text(\"milk\")"));
    }
    bed.proc.on(&["osascript"], "");
    // typed at the cursor, never set as the value; these keys arrive nowhere, and that is told
    assert_eq!(say(ax.set_text(5, "milk", false)), "I typed it, but the text does not have it.");
    assert_eq!(last(), "AXSelectedText=Text(\"milk\")");
    assert_eq!(bed.proc.argvs(), [["osascript", "-", "milk"]]);
}

#[test]
fn a_field_that_changes_what_it_gets_is_told() {
    let old = Some("old");
    for (was, now, text, longer, ok) in [
        (old, "1,200", "1200", false, true),
        (old, "₹1,20,000.00", "120000", false, true),
        (old, "12 kg", "12", false, true),
        (old, "+1 (555) 010", "1555010", false, true),
        (old, "a.test/x", "a.test", true, true), // an address bar completes
        (Some("a.test/x"), "a.test/x", "a.test", true, false), // it had that before
        (old, "a.test/x", "a.test", false, false),
        (old, "Hello  World", "hello world", false, true),
        (old, "12", "a1b2", false, false),
        (old, "", "x", false, false),
        (old, "", "", false, true),
        (old, "old", "", false, false),
        (Some("10"), "10", "1", false, false),
        (old, "1250", "12.50", false, false),
        (old, "1250", "12,50", false, false),
        (old, "15", "1.5", false, false),
        (old, "5", "-5", false, false),
        (old, "129", "12", true, false),
        (old, "1234", "01234", false, false),
    ] {
        assert_eq!(more::took(was, now, text, longer), ok, "{was:?} {now:?} {text:?}");
    }
    for (was, picked, now, text, ok) in [
        (Some("eggs"), "", "eggs milk", "milk", true),
        (Some("eggs"), "", "eggs", "milk", false),
        (Some("eggs milk"), "", "eggs milk", "milk", false), // it was there before
        (Some("milk"), "", "milkmilk", "milk", true),
        (Some("milk"), "milk", "milk", "milk", true), // put over itself
        (Some("eggs"), "", "eggs\n", "\n", true),
        (None, "", "milk", "milk", true),
    ] {
        assert_eq!(more::inserted(was, picked, now, text), ok, "{was:?} {now:?} {text:?}");
    }
}

#[test]
fn a_control_is_named_by_words_that_only_it_has() {
    let (_bed, ax, _) = plain(node(vec![]));
    let one = |role: &str, title: &str| node(vec![("AXRole", t(role)), ("AXTitle", t(title))]);
    *ax.refs.lock() = vec![
        one("AXStaticText", "Export"),
        one("AXButton", "Export…"),
        one("AXButton", "Add item"),
        one("AXButton", "Add note"),
        one("AXButton", "Add"),
        one("AXButton", "Open"),
        one("AXButton", "Open"),
    ];
    assert_eq!((ax.named("export").unwrap(), ax.named("add").unwrap()), (2, 5));
    let more = "No control is called just 'item'. There is: [3] 'Add item'. Use the number if you mean that.";
    assert_eq!(say(ax.named("item")), more);
    for (only, words) in [("Don't Save", "Save"), ("Delete All", "Delete"), ("Send Later", "Send")] {
        ax.refs.lock().push(one("AXButton", only));
        let said = say(ax.named(words));
        assert!(said.contains("[8] ") && said.contains(only), "{said}");
        ax.refs.lock().pop();
    }
    assert_eq!(say(ax.named("open")), "Several controls say 'open': [6] 'Open', [7] 'Open'. Use the number.");
    assert_eq!(say(ax.named("send")), "No control in the window says 'send'.");
}

#[test]
fn keys_and_clicks_go_only_to_the_app_of_the_element() {
    let place = vec![("AXPosition", Val::Point(10.0, 20.0)), ("AXSize", Val::Size(30.0, 11.0))];
    for stays_behind in [false, true] {
        let (bed, ax, did) = with(node(vec![]), |f| {
            f.front = Mutex::new(false); // the user went to another app
            f.stays_behind = stays_behind;
        });
        bed.proc.on(&["osascript"], "");
        *ax.refs.lock() =
            vec![node(vec![]), refusing(vec![], &["AXValue"]), refusing(place.clone(), &["AXPress"])];
        let back = || *ax.native.front.lock() = false;
        let all = [
            ax.set_text(1, "milk", true),
            {
                back();
                ax.set_text(2, "milk", false)
            },
            {
                back();
                ax.press(3)
            },
        ];
        for said in all {
            assert_eq!(said.is_err(), stays_behind, "{said:?}");
        }
        let sent = did.lock().iter().filter(|d| d.starts_with("key") || d.starts_with("click")).count();
        assert_eq!((sent, bed.proc.argvs().len()), if stays_behind { (0, 0) } else { (3, 1) });
    }
}

#[test]
fn a_number_belongs_to_one_look() {
    let (_bed, ax, _) = plain(node(vec![("AXFocusedWindow", Val::El(notes_window()))]));
    let first = ax.snapshot("Notes").unwrap();
    assert!(ax.current(first.id));
    let second = ax.snapshot("Mail").unwrap(); // another tool
    assert!(!ax.current(first.id) && ax.current(second.id));
}

#[test]
fn an_electron_app_is_asked_once_for_its_elements() {
    let window = node(vec![("AXTitle", t("Chat"))]);
    let (bed, ax, did) = plain(node(vec![("AXFocusedWindow", Val::El(window))]));
    let start = bed.core.clock.mono();
    ax.snapshot("Notes").unwrap();
    let took = bed.core.clock.mono() - start;
    assert!(took > 1.0 && took < 3.0, "it waits for an empty window: {took}");
    ax.snapshot("Notes").unwrap();
    assert_eq!(*did.lock(), ["AXManualAccessibility=Bool(true)"]);
}

#[test]
fn alfreds_own_windows_are_left_alone() {
    let own = std::process::id() as i32;
    let win = node(vec![("AXPosition", Val::Point(0.0, 0.0)), ("AXSize", Val::Size(9.0, 9.0))]);
    let root = node(vec![("AXWindows", Val::Els(vec![win]))]);
    let (_bed, ax, did) = with(root, |f| f.app = Some(App { pid: own, name: "Alfred".into() }));
    assert_eq!(ax.list_windows().unwrap(), []);
    assert_eq!(say(ax.move_window(&format!("{own}:0"), 0, 0, 1, 1)), "That window is no longer open.");
    assert_eq!(say(ax.snapshot("Alfred")), "I cannot work in my own window.");
    assert_eq!(say(ax.menu("Alfred", "File")), "I cannot work in my own window.");
    assert!(did.lock().is_empty());
}

fn placed(role: &str, attrs: Vec<(&'static str, Val<El>)>, at: (f64, f64, f64, f64)) -> El {
    let place = [("AXPosition", Val::Point(at.0, at.1)), ("AXSize", Val::Size(at.2, at.3))];
    node([vec![("AXRole", t(role))], attrs, place.into()].concat())
}
fn found(ax: &Ax<Fake>, words: &str) -> Vec<(String, String, f32)> {
    let fits = |b: &Bit| rank(&b.text, words).is_some();
    ax.bits("Notes", true).unwrap().into_iter().filter(fits).map(|b| (b.text, b.kind, b.at.x)).collect()
}

#[test]
fn a_control_is_found_by_its_visible_words() {
    let titled = |s: &str| vec![("AXTitle", t(s))];
    let scroll = placed("AXScrollArea", vec![], (0.0, 0.0, 400.0, 300.0));
    let inner = placed("AXButton", titled("Share"), (12.0, 50.0, 20.0, 20.0));
    let window = node(vec![
        ("AXRole", t("AXWindow")),
        (
            "AXChildren",
            Val::Els(vec![
                placed("AXStaticText", vec![("AXValue", t("Export"))], (1.0, 0.0, 50.0, 20.0)),
                placed("AXButton", titled("Export…"), (2.0, 0.0, 50.0, 20.0)),
                placed("AXButton", titled("Exported files"), (3.0, 0.0, 50.0, 20.0)),
                placed("AXTextField", vec![("AXValue", t("my secret"))], (4.0, 0.0, 50.0, 20.0)),
                placed("AXButton", titled("Copy link"), (5.0, 0.0, 50.0, 20.0)),
                placed("AXButton", titled("Copy text"), (6.0, 0.0, 50.0, 20.0)),
                placed(
                    "AXButton",
                    [titled("Share"), vec![("AXChildren", Val::Els(vec![inner]))]].concat(),
                    (10.0, 48.0, 90.0, 30.0),
                ),
                placed(
                    "AXButton",
                    [titled("Far"), vec![("AXParent", Val::El(scroll))]].concat(),
                    (7.0, 900.0, 50.0, 20.0),
                ),
                placed("AXButton", titled("Empty"), (8.0, 0.0, 0.0, 0.0)),
            ]),
        ),
    ]);
    let items = vec![node(titled("New Note")), node(titled("Print…"))];
    let menu = node(vec![("AXChildren", Val::Els(items))]);
    let file = placed(
        "AXMenuBarItem",
        [titled("File"), vec![("AXChildren", Val::Els(vec![menu]))]].concat(),
        (60.0, 0.0, 40.0, 24.0),
    );
    let bar = node(vec![("AXChildren", Val::Els(vec![file]))]);
    let (_bed, ax, did) =
        plain(node(vec![("AXFocusedWindow", Val::El(window)), ("AXMenuBar", Val::El(bar))]));
    let button = |name: &str, x| (name.to_owned(), "button".to_owned(), x);
    let text = ("Export".to_owned(), "static text".to_owned(), 1.0);
    assert_eq!(found(&ax, "export"), [text, button("Export…", 2.0)]); // all, never part of a word
    assert_eq!(found(&ax, "copy"), [button("Copy link", 5.0), button("Copy text", 6.0)]);
    let bits = ax.bits("Notes", true).unwrap();
    let far = bits.iter().position(|b| b.text == "Far").unwrap();
    assert!(ax.place(&[far]).unwrap().at.is_empty()); // it is there, but scrolled out of view
    for gone in ["my secret", "empty", "expo"] {
        assert_eq!(found(&ax, gone), [], "{gone}");
    }
    assert_eq!(found(&ax, "file")[0].1, "menu bar item");
    let print = ax.menu_items("Notes", "print").unwrap().remove(0);
    assert_eq!((print.via.as_str(), print.at.x), ("File > Print…", 60.0));
    assert!(ax.refs.lock().is_empty());
    assert_eq!(*did.lock(), ["AXManualAccessibility=Bool(true)"]); // the numbers stay, nothing is pressed
}

#[test]
fn a_spot_never_says_what_a_field_holds() {
    let (_bed, ax, _) = plain(node(vec![]));
    let at = (5.0, 6.0, 70.0, 20.0);
    *ax.refs.lock() = vec![
        placed("AXTextField", vec![("AXValue", t("my secret"))], at),
        placed("AXPopUpButton", vec![("AXDescription", t("Zoom")), ("AXValue", t("my secret"))], at),
        node(vec![("AXRole", t("AXButton")), ("AXTitle", t("Nowhere"))]),
    ];
    let field = ax.spot(1).unwrap();
    assert_eq!((field.name.as_str(), field.at), ("text field", Area { x: 5.0, y: 6.0, w: 70.0, h: 20.0 }));
    let zoom = ax.spot(2).unwrap();
    assert_eq!((zoom.name.as_str(), zoom.kind.as_str()), ("Zoom", "pop up button"));
    assert!(ax.spot(3).is_none() && ax.spot(4).is_none() && ax.spot(0).is_none());
}

fn held_by(up: &El, role: &str, name: &str, at: (f64, f64, f64, f64)) -> El {
    placed(role, vec![("AXTitle", t(name)), ("AXParent", Val::El(up.clone()))], at)
}
fn front(children: Vec<El>) -> El {
    let window = node(vec![("AXRole", t("AXWindow")), ("AXChildren", Val::Els(children))]);
    node(vec![("AXFocusedWindow", Val::El(window))])
}

#[test]
fn what_is_covered_has_no_place() {
    let page = placed("AXWebArea", vec![], (0.0, 80.0, 800.0, 600.0));
    let head = held_by(&page, "AXGroup", "", (0.0, 80.0, 800.0, 50.0));
    let half = held_by(&page, "AXButton", "Save", (10.0, 120.0, 90.0, 30.0)); // its top is under the head
    let open = held_by(&page, "AXButton", "Save", (10.0, 300.0, 90.0, 30.0));
    let bare = held_by(&page, "AXButton", "Send", (10.0, 400.0, 90.0, 30.0)); // under a box without a name
    let native = placed("AXButton", vec![("AXTitle", t("Row"))], (10.0, 700.0, 90.0, 30.0));
    let under = placed("AXButton", vec![("AXTitle", t("Low"))], (10.0, 750.0, 90.0, 30.0));
    let bar = placed("AXToolbar", vec![], (0.0, 740.0, 800.0, 60.0));
    let other = placed("AXStaticText", vec![], (0.0, 690.0, 800.0, 50.0)); // beside or in a control
    let inspector = node(vec![("AXRole", t("AXWindow")), ("AXTitle", t("Inspector"))]);
    let panel = held_by(&inspector, "AXStaticText", "", (900.0, 0.0, 90.0, 800.0));
    let aside = held_by(&front(vec![]), "AXButton", "Aside", (910.0, 100.0, 30.0, 30.0));
    let all = [&half, &open, &bare, &native, &under, &aside].map(Clone::clone);
    let (_bed, ax, _) = with(front(all.to_vec()), |f| {
        f.hits = vec![
            ((0.0, 80.0, 800.0, 50.0), head),
            ((10.0, 120.0, 90.0, 30.0), half.clone()),
            ((10.0, 300.0, 90.0, 30.0), open),
            ((0.0, 80.0, 800.0, 600.0), page),
            ((0.0, 690.0, 800.0, 50.0), other),
            ((0.0, 740.0, 800.0, 60.0), bar),
            ((900.0, 0.0, 90.0, 800.0), panel), // a window that floats over this one
        ];
    });
    let places = |words: &str| -> Vec<f32> {
        let bits = ax.bits("Notes", true).unwrap();
        let all = bits.iter().enumerate().filter(|(_, b)| rank(&b.text, words).is_some());
        let at = all.map(|(i, _)| ax.place(&[i]).unwrap().at);
        at.map(|at| if at.is_empty() { -1.0 } else { at.y }).collect()
    };
    assert_eq!(places("save"), [-1.0, 300.0]); // only the one in the open
    assert_eq!((places("send"), places("low")), (vec![-1.0], vec![-1.0]));
    assert_eq!((places("row"), places("aside")), (vec![700.0], vec![-1.0]));
    *ax.refs.lock() = vec![half];
    let spot = ax.spot(1).unwrap();
    assert!(spot.name == "Save" && spot.at.is_empty());
}

#[test]
fn bits_say_what_they_stand_in() {
    let kids = |all: Vec<El>| ("AXChildren", Val::Els(all));
    let words = |s: &str, y| placed("AXStaticText", vec![("AXValue", t(s))], (600.0, y, 40.0, 15.0));
    let cell = |s: &str, y| placed("AXCell", vec![kids(vec![words(s, y + 5.0)])], (550.0, y, 100.0, 30.0));
    let (head, rate, low) = (cell("Rate", 100.0), cell("1.21%", 130.0), cell("0.82%", 900.0));
    let row = |c: &El| placed("AXRow", vec![kids(vec![c.clone()])], (0.0, 0.0, 9.0, 9.0));
    let column = placed("AXColumn", vec![kids(vec![head.clone(), rate.clone()])], (0.0, 0.0, 9.0, 9.0));
    let table = placed(
        "AXTable",
        vec![kids(vec![row(&head), row(&rate), row(&low), column])],
        (0.0, 100.0, 700.0, 900.0),
    );
    let side = placed(
        "AXGroup",
        vec![("AXSubrole", t("AXLandmarkComplementary")), kids(vec![words("Rate", 200.0)])],
        (700.0, 80.0, 100.0, 600.0),
    );
    let page = placed("AXWebArea", vec![kids(vec![table, side])], (0.0, 80.0, 800.0, 600.0));
    let tab = placed("AXRadioButton", vec![("AXTitle", t("Rate report"))], (0.0, 0.0, 90.0, 20.0));
    let (_bed, ax, _) = with(front(vec![tab, page]), |_| {});
    let seen = |page| -> Vec<(String, String, String, bool, f32)> {
        let bits = ax.bits("Notes", page).unwrap();
        bits.into_iter().map(|b| (b.text, b.kind, b.part, b.seen, b.cell.x)).collect()
    };
    let bit = |text: &str, kind: &str, part: &str, seen, x| {
        (text.to_owned(), kind.to_owned(), part.to_owned(), seen, x)
    };
    let around = bit("Rate report", "radio button", "window around the page", true, 0.0);
    assert_eq!(
        seen(true),
        [
            around.clone(),
            bit("Rate", "cell", "", true, 550.0),
            bit("1.21%", "cell", "", true, 550.0),
            bit("0.82%", "cell", "", false, 550.0),
            bit("Rate", "static text", "side panel", true, 0.0),
        ]
    );
    assert_eq!(seen(false), [around]);
}

#[test]
fn bits_leave_out_what_the_user_types() {
    let draft = placed("AXStaticText", vec![("AXValue", t("my private draft"))], (10.0, 100.0, 200.0, 15.0));
    let field =
        |role| placed(role, vec![("AXChildren", Val::Els(vec![draft.clone()]))], (0.0, 90.0, 400.0, 90.0));
    for role in FIELDS {
        let (_bed, ax, _) = with(front(vec![field(role)]), |_| {});
        assert!(ax.bits("Notes", true).unwrap().iter().all(|b| b.text != "my private draft"), "{role}");
    }
    let (_bed, ax, _) = with(front(vec![field("AXGroup")]), |_| {});
    assert_eq!(ax.bits("Notes", true).unwrap()[0].text, "my private draft");
}

#[test]
fn several_bits_are_one_place() {
    let b = |y| placed("AXButton", vec![], (10.0, y, 90.0, 30.0));
    let (one, two, three) = (b(100.0), b(200.0), b(300.0));
    let bar = placed("AXToolbar", vec![], (0.0, 290.0, 800.0, 60.0));
    let (_bed, ax, _) = with(node(vec![]), |f| f.hits = vec![((0.0, 290.0, 800.0, 60.0), bar)]);
    *ax.bits.lock() = vec![one, two, three];
    let at = ax.place(&[0, 1, 2]).unwrap().at; // the last one lies under a bar
    assert_eq!(at, Area { x: 10.0, y: 100.0, w: 90.0, h: 130.0 });
    assert!(ax.place(&[2]).unwrap().at.is_empty() && ax.place(&[9]).unwrap().at.is_empty());
}

#[test]
fn a_part_of_a_page_is_placed_by_what_the_browser_says() {
    let area = |title: &str, at| placed("AXWebArea", vec![("AXTitle", t(title))], at);
    let part = |title: &str| Part {
        title: title.into(),
        shown: (800.0, 480.0), // zoomed to 125 %
        at: Area { x: 100.0, y: 40.0, w: 40.0, h: 20.0 },
    };
    let place = |pages: Vec<El>, over: Option<El>| {
        let hits = over.or(pages.first().cloned()).map(|e| ((0.0, 0.0, 2000.0, 1000.0), e));
        let (_bed, ax, _) = with(front(pages), |f| f.hits = hits.into_iter().collect());
        ax.on_screen("Notes", &part("Shop"))
    };
    let (shop, side) =
        (area("Shop", (60.0, 200.0, 1000.0, 600.0)), area("Chat", (1060.0, 200.0, 300.0, 600.0)));
    let right = Some(Area { x: 185.0, y: 250.0, w: 50.0, h: 25.0 });
    assert_eq!(place(vec![shop.clone(), side.clone()], None), right); // beside a panel
    let twin = area("Other", (1060.0, 200.0, 1000.0, 600.0));
    assert_eq!(place(vec![shop.clone(), twin.clone()], None), right); // two pages of one size
    assert_eq!(place(vec![shop.clone(), shop.clone()], None), None);
    assert_eq!(place(vec![side], None), None); // no page of that shape
    assert_eq!(place(vec![shop], Some(node(vec![("AXRole", t("AXMenu"))]))), None); // a menu lies over it
    // Safari: the page is as long as its document, and what is around it is what shows
    let around = placed("AXScrollArea", vec![], (60.0, 200.0, 1000.0, 600.0));
    let long = placed("AXWebArea", vec![("AXParent", Val::El(around))], (60.0, -900.0, 1000.0, 5000.0));
    assert_eq!(place(vec![long], None), right);
}
