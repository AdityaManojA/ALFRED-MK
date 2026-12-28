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
    assert!(s.sees(&path("research")) && !s.disabled("Create research folder"));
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
fn a_gmail_password_is_saved_and_never_shown() {
    let mut s = sheet(|_| {});
    publish(&mut s, Event::OpenSettingsPage { page: "Connections".into() });
    let config = s.bed.core.config.clone();
    let password = |s: &mut Stage, typed: &str| {
        s.press_focus("App password");
        s.frame(vec![Input::Paste(typed.into())]);
        s.press("Save password");
        s.settle();
        config.str("gmail_app_password")
    };
    assert_eq!(password(&mut s, "hunter2"), "");
    assert!(s.sees("An app password has 16 letters. It is not your usual Google password."));
    s.press_focus("App password");
    s.erase();
    assert_eq!(password(&mut s, "abcd efgh ijkl mnop"), "abcdefghijklmnop");
    assert!(s.sees("A password is saved") && s.value("App password").is_empty());
    s.press_focus("App password");
    s.undo();
    assert!(s.value("App password").is_empty(), "undo does not bring it back");
    assert!(!s.ever_saw("abcd") && s.grey);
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

#[test]
fn a_new_notes_folder_is_made_where_the_user_wants_it() {
    let bed = TestBed::new();
    let (core, home) = (bed.core.clone(), bed.core.paths.user_home().to_owned());
    let mut s = sheet_on(bed, &core, vec![None, Some(home.clone()), Some(home.clone())]);
    publish(&mut s, Event::OpenSettingsPage { page: "Data".into() });
    assert!(s.sees("Not chosen yet.") && s.sees(&core.paths.home_root().join("skills").to_string_lossy()));
    s.press("Create a new one");
    s.settle();
    assert!(!core.config.exists() && !s.disabled("Create a new one"), "cancelled");
    s.press("Create a new one");
    s.settle();
    let root = home.join(alfred_core::guard::NEW_NOTES);
    assert!(root.join("projects").is_dir() && s.sees(&core.config.str("notes_folder")));
    for area in ["raw", "context", "research", "projects"] {
        assert!(s.disabled(&format!("Create {area} folder")), "{area} is there");
    }
    s.press("Create a new one");
    s.settle();
    assert!(s.drawn.iter().any(|t| t.starts_with("I could not make Alfred Notes there.")));
    s.press("Create skills folder");
    s.settle();
    assert!(core.paths.home_root().join("skills").is_dir() && s.disabled("Create skills folder"));
    std::fs::remove_dir_all(&root).unwrap();
    s.press("Close");
    publish(&mut s, Event::OpenSettingsPage { page: "Data".into() });
    assert!(s.sees("This folder is gone, or Alfred may not use it.") && s.grey);
}

#[test]
fn a_key_is_checked_and_a_right_one_saved() {
    use alfred_core::services::KeyCheck::{self, *};
    let mut s = sheet(|_| {});
    publish(&mut s, Event::OpenSettingsPage { page: "Gemini key".into() });
    let config = s.bed.core.config.clone();
    let check = |s: &mut Stage, says: KeyCheck, words: &str| {
        *s.bed.llm.key.lock() = Some(says);
        s.press("Check");
        s.settle();
        assert!(s.drawn.iter().any(|t| t.starts_with(words)), "{words} {:?}", s.drawn);
    };
    assert!(s.sees("There is no key yet."));
    check(&mut s, Works, "Paste a key first.");
    s.frame(vec![Input::Paste(NEW_KEY.into())]); // the field has the keyboard now
    check(&mut s, Wrong, "Google does not accept this key.");
    check(&mut s, NoAnswer, "Google gave no answer about this key.");
    assert!(config.api_key().is_empty() && s.bed.seen(EventKind::ApiKeySaved).is_empty());
    check(&mut s, QuotaUsedUp, "This key is right and saved, but its quota is used up");
    assert_eq!((config.api_key().as_str(), s.bed.seen(EventKind::ApiKeySaved).len()), (NEW_KEY, 1));
    assert!(s.sees("Set") && s.value("Gemini API key").is_empty());
    check(&mut s, Works, "This key works.");
    check(&mut s, Wrong, "Google does not accept this key.");
    assert_eq!(config.api_key(), NEW_KEY, "a check of the saved key changes nothing");
    assert!(!s.ever_saw(NEW_KEY) && s.grey);
}

#[test]
fn the_setup_page_lists_every_step_and_leads_to_it() {
    let mut s = sheet(|bed| {
        *bed.platform.grants.lock() = vec![
            (Perm::Screen, Grant::Granted),
            (Perm::Camera, Grant::Denied),
            (Perm::Browser, Grant::Unknown),
        ];
        alfred_core::setup::skip(&bed.core.config, &[alfred_core::setup::Step::Folders]).unwrap();
    });
    let setup = Event::OpenSettingsPage { page: "Setup".into() };
    publish(&mut s, setup.clone());
    s.settle();
    for text in
        ["3 things are left.", "Skipped, still to do", "Still to do", "Done", "That app is closed", "Camera"]
    {
        assert!(s.sees(text), "{text}");
    }
    assert!(s.grey);
    s.press("Open: Camera");
    let row = Some(Perm::Camera);
    assert_eq!(s.bed.seen(EventKind::OpenPermissions), [Event::OpenPermissions { row }]);
    for (step, control) in [("Your folders", "Use an existing folder"), ("Your Gemini key", "Gemini API key")]
    {
        s.press(&format!("Open: {step}"));
        s.settle();
        s.rect(control);
        publish(&mut s, setup.clone());
        s.settle();
    }
    let core = s.bed.core.clone();
    core.config.set("gemini_api_key", OLD_KEY.into()).unwrap();
    core.config.update(core.guard.create_notes(core.paths.user_home()).unwrap()).unwrap();
    s.bed.platform.grants.lock()[1].1 = Grant::Granted;
    s.bed.time.advance(2.0);
    s.settle();
    s.settle();
    assert!(s.sees("Everything is set up."));
    s.press("Run the guide again");
    assert!(s.bed.seen(EventKind::OpenGuide).len() == 1 && !s.overlays[0].visible());
}
