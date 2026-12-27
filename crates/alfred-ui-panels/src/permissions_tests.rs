use super::*;
use crate::stage::Stage;

const NOTICE: usize = 4;
const PANEL: usize = 8;

/// A start of the app with these grants; `dismissed` is what the settings file holds.
fn start(grants: &[(Perm, Grant)], dismissed: Option<Value>) -> Stage {
    let mut s = Stage::all();
    set(&s, grants);
    if let Some(d) = dismissed {
        s.bed.core.config.set(DISMISSED, d).unwrap();
    }
    s.settle();
    s
}
fn set(s: &Stage, grants: &[(Perm, Grant)]) {
    *s.bed.platform.grants.lock() = grants.to_vec();
}
fn open(s: &mut Stage, row: Option<Perm>) {
    s.bed.core.bus.publish(Event::OpenPermissions { row });
    s.settle();
}
fn has(s: &Stage, label: &str) -> bool {
    s.nodes.iter().any(|n| n.label == label)
}

#[test]
fn each_state_has_its_words_and_buttons() {
    use Grant::*;
    for which in Perm::ALL {
        for (grant, words, buttons) in [
            (Granted, "Working.", (false, false)),
            (NotAsked, "Not asked yet.", (true, false)),
            (Unknown, "Cannot be checked while that app is closed. Ask opens it.", (true, false)),
            (NotWorking, "On, but it does not work: the picture is blank. Press Repair.", (false, true)),
            (Denied, "Off.", (matches!(which, Perm::Accessibility | Perm::Screen), true)),
        ] {
            let mut s = start(&[(which, grant)], None);
            open(&mut s, Some(which));
            assert!(s.sees(which.label()) && s.sees(without(which)), "{which:?}");
            assert!(s.drawn.iter().any(|t| t.starts_with(words)), "{which:?} {grant:?} {:?}", s.drawn);
            let shown =
                ["Ask", "Repair", "Open Settings"].map(|b| has(&s, &format!("{b}: {}", which.label())));
            assert_eq!(shown, [buttons.0, buttons.1, true], "{which:?} {grant:?}");
            assert_eq!(s.sees(REPAIR), buttons.1);
        }
    }
}

#[test]
fn buttons_act_on_their_own_row_and_say_what_comes_next() {
    let mut s = start(&Perm::ALL.map(|p| (p, Grant::Denied)), None);
    open(&mut s, None);
    s.press("Open Settings: Camera");
    s.press("Ask: Screen Recording");
    assert!(!s.sees(repaired(Perm::Screen)));
    s.press("Repair: Screen Recording");
    s.settle();
    assert!(s.sees(repaired(Perm::Screen)));
    let did = ["permission_settings Camera", "ask_permission Screen", "repair_permission Screen"];
    assert_eq!(s.bed.platform.called(), did);
    *s.bed.platform.fail.lock() = Some(alfred_core::AlfredError::user("Not here."));
    s.press("Repair: Microphone");
    s.settle();
    assert!(s.sees("Not here."));
}

#[test]
fn a_row_turns_good_while_the_panel_is_open() {
    let mut s = start(&[(Perm::Accessibility, Grant::Denied)], None);
    open(&mut s, Some(Perm::Accessibility));
    assert!(s.repaint.as_secs_f64() <= EVERY_S);
    set(&s, &[(Perm::Accessibility, Grant::Granted)]);
    s.settle();
    assert!(!s.sees("Working."), "not on every frame");
    s.bed.time.advance(EVERY_S);
    s.settle();
    assert!(s.sees("Working.") && !has(&s, "Repair: Accessibility"));
    s.escape();
    assert!(!s.overlays[PANEL].visible());
    s.settle();
    assert!(s.repaint.as_secs() > 3600, "a closed panel tests nothing");
}

#[test]
fn the_panel_opens_on_the_row_that_failed() {
    let mut s = start(&Perm::ALL.map(|p| (p, Grant::Denied)), None);
    s.size = egui::vec2(480.0, 360.0);
    open(&mut s, Some(Perm::Apps));
    s.settle();
    assert!(s.drawn.iter().any(|t| t == Perm::Apps.label()));
    let button = s.rect("Repair: Automation of other apps");
    assert!(s.area().contains_rect(button), "{button:?}");
}

#[test]
fn one_notice_until_something_changes() {
    let denied = [(Perm::Accessibility, Grant::Denied), (Perm::Camera, Grant::Denied)];
    let mut s = start(&denied, None);
    assert!(s.overlays[NOTICE].visible() && !s.overlays[NOTICE].wants_escape());
    assert!(s.sees("Not allowed yet, or not working: Accessibility."));
    s.press("Dismiss");
    assert!(!s.overlays[NOTICE].visible());
    let kept = s.bed.core.config.get(DISMISSED);
    assert_eq!(kept, serde_json::json!(["Accessibility Denied"]));

    let quiet = |grants: &[(Perm, Grant)]| !start(grants, Some(kept.clone())).overlays[NOTICE].visible();
    assert!(quiet(&denied), "the same state again");
    assert!(!quiet(&[denied[0], (Perm::Screen, Grant::NotWorking)]), "one more is missing");
    assert!(quiet(&[(Perm::Screen, Grant::NotAsked), (Perm::Browser, Grant::Unknown)]));
    // The browser is closed at one start: that is no news at the next.
    let browser = |grant| [(Perm::Browser, grant)];
    let mut s = start(&browser(Grant::Denied), None);
    s.press("Dismiss");
    let mut kept_browser = s.bed.core.config.get(DISMISSED);
    for grant in [Grant::Unknown, Grant::Denied] {
        let s = start(&browser(grant), Some(kept_browser));
        assert!(!s.overlays[NOTICE].visible(), "{grant:?}");
        kept_browser = s.bed.core.config.get(DISMISSED);
    }
    // Waving another one away keeps it.
    let mut s = start(&[denied[0], (Perm::Browser, Grant::Unknown)], Some(kept_browser));
    s.press("Dismiss");
    assert_eq!(
        s.bed.core.config.get(DISMISSED),
        serde_json::json!(["Browser Denied", "Accessibility Denied"])
    );
    // It worked in between, so losing it again is news.
    let s = start(&[(Perm::Accessibility, Grant::Granted)], Some(kept));
    assert_eq!(s.bed.core.config.get(DISMISSED), serde_json::json!([]));
}

#[test]
fn the_notice_leads_to_the_panel_and_goes_when_all_is_well() {
    let mut s = start(&[(Perm::Screen, Grant::NotWorking)], None);
    s.press("Show permissions");
    s.settle();
    assert!(s.overlays[PANEL].visible() && !s.overlays[NOTICE].visible());
    assert_eq!(s.bed.seen(EventKind::OpenPermissions), [Event::OpenPermissions { row: Some(Perm::Screen) }]);

    let mut s = start(&[(Perm::Screen, Grant::Denied)], None);
    set(&s, &[(Perm::Screen, Grant::Granted)]);
    s.settle();
    assert!(s.overlays[NOTICE].visible());
    s.leave_and_return();
    s.settle();
    assert!(!s.overlays[NOTICE].visible(), "tested again when the window became active");
}
