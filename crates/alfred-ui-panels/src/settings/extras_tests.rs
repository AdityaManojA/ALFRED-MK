//! The areas of the notes, the Connections page and the fade between pages.
use super::*;

#[test]
fn an_area_of_the_notes_is_created_and_chosen() {
    let bed = TestBed::new();
    let (core, vault) = (bed.core.clone(), bed.core.paths.user_home().join("Documents/Vault"));
    std::fs::create_dir_all(vault.join("Papers")).unwrap();
    let mut s = sheet_on(bed, &core, vec![None, Some(vault.clone()), Some(vault.join("Papers"))]);
    publish(&mut s, Event::OpenSettingsPage { page: "Data".into() });
    assert!(!s.nodes.iter().any(|n| n.label == "Create raw folder"), "no notes folder, no areas");
    core.config.set("notes_folder", vault.to_string_lossy().into()).unwrap();
    s.press("Close");
    publish(&mut s, Event::OpenSettingsPage { page: "Data".into() });
    let real = core.guard.areas()[2].path.parent().unwrap().to_owned();
    let path = |name: &str| real.join(name).to_string_lossy().into_owned();
    assert!(s.sees(&path("research")) && !s.sees("Found") && !s.disabled("Create research folder"));
    s.press("Create research folder");
    s.settle();
    assert!(vault.join("research").is_dir() && s.sees("Found") && s.disabled("Create research folder"));
    assert_eq!(core.config.str("notes_research"), path("research"), "so the voice model hears of it");
    let wrong = "Choose a folder inside your notes folder, apart from the other three.";
    let mut choose = || {
        s.press("Choose research folder");
        s.settle();
        (core.config.str("notes_research"), s.sees(wrong))
    };
    let made = path("research");
    assert_eq!(
        [choose(), choose(), choose()],
        [(made.clone(), false), (made, true), (path("Papers"), false)]
    );
    assert!(s.sees(&path("Papers")));
    // a research folder that was there before is not his to write in until it is chosen
    let own = "Alfred only reads this one. Choose it, and he saves his research here.";
    assert!(!s.sees(own));
    core.config.set("notes_research", "".into()).unwrap();
    s.press("Close");
    publish(&mut s, Event::OpenSettingsPage { page: "Data".into() });
    assert!(s.sees(&path("research")) && s.sees(own));
}

#[test]
fn connections_are_asked_for_on_their_page_only() {
    let mut s = sheet(|_| {});
    open(&mut s);
    assert_eq!(s.bed.proc.argvs().len(), 0, "not before the page is open");
    publish(&mut s, Event::OpenSettingsPage { page: "Connections".into() });
    for text in ["Connected", "Needs sign-in", "Not reachable"] {
        assert!(s.sees(text), "{text}");
    }
    s.settle();
    assert_eq!(s.bed.proc.argvs().len(), 1, "asked once");
    assert!(!s.ever_saw("KEY") && s.grey);
    s.bed.proc.on_result(&["claude", "mcp", "list"], 127, "", "not found");
    s.press("Check again");
    s.settle();
    assert!(s.sees("Claude Code is not installed on this PC."));
    s.press("Open Claude's page");
    assert_eq!(*s.bed.platform.calls.lock(), ["open_url https://claude.ai/settings/connectors"]);
}

#[test]
fn a_turned_page_comes_to_rest() {
    let mut s = sheet(|_| {});
    open(&mut s);
    s.press("Keys");
    assert!(s.repaint.is_zero());
    s.settle();
    assert_eq!(s.repaint, std::time::Duration::MAX);
}
