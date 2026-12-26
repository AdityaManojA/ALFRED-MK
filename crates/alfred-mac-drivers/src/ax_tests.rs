use std::sync::atomic::{AtomicUsize, Ordering};

use alfred_core::ErrorKind;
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
    did: Arc<Mutex<Vec<String>>>,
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
    }
    fn app_element(&self, _: i32) -> El {
        self.root.clone()
    }
    fn attr(&self, el: &El, name: &str) -> Option<Val<El>> {
        el.attrs.iter().find(|(n, _)| *n == name).map(|(_, v)| v.clone())
    }
    fn set(&self, el: &El, name: &str, value: &Val<El>) -> bool {
        self.did.lock().push(format!("{name}={value:?}"));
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
    let mut fake =
        Fake { trusted: true, root, app, starts_after: 0, looks: AtomicUsize::new(0), did: did.clone() };
    change(&mut fake);
    let ax = Ax::new(bed.core.clone(), fake);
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
    assert_eq!((e.kind, e.say.as_str()), (ErrorKind::NeedsUser, ax.permission_hint()));
    assert!(ax.menu("Notes", "File").is_err() && ax.move_window("7:0", 0, 0, 1, 1).is_err());
    assert_eq!(ax.list_windows().unwrap(), []);
    assert_eq!(ax.key("cmd+n").unwrap_err().kind, ErrorKind::NeedsUser);
    assert!(did.lock().is_empty()); // no key was posted
}

#[test]
fn press_falls_back_to_a_click() {
    let place = vec![("AXPosition", Val::Point(10.0, 20.0)), ("AXSize", Val::Size(30.0, 11.0))];
    let (_bed, ax, did) = plain(node(vec![]));
    *ax.refs.lock() = vec![refusing(place, &["AXPress"]), refusing(vec![], &["AXPress"])];
    assert_eq!(ax.press(1).unwrap(), "clicked at 25,25");
    assert_eq!(*did.lock(), ["AXPress", "click 25 25.5"]);
    assert_eq!(say(ax.press(2)), "That element has no position on screen.");
}

#[test]
fn text_is_set_directly_or_typed() {
    const HOSTILE: &str = r#"x"; do shell script "rm -rf ~"; ""#;
    let (bed, ax, did) = plain(node(vec![]));
    *ax.refs.lock() = vec![node(vec![]), refusing(vec![], &["AXValue"])];
    assert_eq!(ax.set_text(1, "hello", true).unwrap(), "typed");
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
    assert_eq!(ax.set_text(2, "x", false).unwrap(), "typed"); // already has the cursor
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
    for (n, set) in [(1, "AXSelectedText"), (2, "AXSelectedText"), (3, "AXValue"), (4, "AXValue")] {
        assert_eq!(ax.set_text(n, "milk", false).unwrap(), "typed");
        assert_eq!(last(), format!("{set}=Text(\"milk\")"));
    }
    bed.proc.on(&["osascript"], "");
    ax.set_text(5, "milk", false).unwrap(); // typed at the cursor, never set as the value
    assert_eq!(last(), "AXSelectedText=Text(\"milk\")");
    assert_eq!(bed.proc.argvs(), [["osascript", "-", "milk"]]);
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
    ax.find("Notes", words).unwrap().into_iter().map(|s| (s.name, s.kind, s.at.x)).collect()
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
    // the whole label before a part of one, a control before plain text, never part of a word
    assert_eq!(found(&ax, "export"), [button("Export…", 2.0)]);
    assert_eq!(found(&ax, "copy"), [button("Copy link", 5.0), button("Copy text", 6.0)]);
    assert_eq!(found(&ax, "share"), [button("Share", 12.0)]); // one in another: the inner one
    for gone in ["my secret", "far", "empty", "expo"] {
        assert_eq!(found(&ax, gone), [], "{gone}");
    }
    assert_eq!(found(&ax, "file")[0].1, "menu bar item");
    let print = ax.find("Notes", "print").unwrap().remove(0);
    assert_eq!((print.via.as_str(), print.at.x), ("File > Print…", 60.0));
    assert!(ax.refs.lock().is_empty() && did.lock().is_empty()); // the numbers stay, nothing is pressed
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
