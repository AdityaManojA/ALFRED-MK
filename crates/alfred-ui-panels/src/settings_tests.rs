#[path = "settings/extras_tests.rs"]
mod extras;

use std::collections::VecDeque;

use super::*;
use crate::stage::{NEW_KEY, OLD_KEY, Stage};
use alfred_core::audio::AudioDevices;
use alfred_core::platform::{Grant, Perm};
use alfred_core::testkit::TestBed;
use egui::{Event as Input, Key, Role};

/// Settings whose rows are shown on macOS only.
const MAC_ONLY: [&str; 5] = ["screen_marks", "pointer_orb", "notch_capsule", "game_mode", "game_apps"];
fn on_a_page(key: &str) -> bool {
    let blur = key != "ui_frosted" || cfg!(any(target_os = "macos", windows));
    blur && (cfg!(target_os = "macos") || !MAC_ONLY.contains(&key))
}

struct Devices(bool);
impl AudioDevices for Devices {
    fn list(&self, kind: DeviceKind) -> alfred_core::Res<Vec<String>> {
        if !self.0 {
            return Err(alfred_core::AlfredError::user("CoreAudio is not there."));
        }
        let kind = if kind == DeviceKind::Input { "input" } else { "output" };
        Ok(vec![format!("{kind} one"), format!("{kind} two")])
    }
}

/// The sheet alone; `folders` are the answers of the folder dialog.
fn sheet_on(bed: TestBed, core: &Arc<Core>, folders: Vec<Option<PathBuf>>) -> Stage {
    if bed.proc.ran.lock().is_empty() {
        bed.proc.on(
            &["claude", "mcp", "list"],
            "a: x - ✔ Connected\nb: KEY - ! Needs authentication\nc: x - ✘ Failed",
        );
    }
    let folders = Mutex::new(VecDeque::from(folders));
    let pick: PickFolder = std::rc::Rc::new(move |_, _, _, done| {
        let next = folders.lock().pop_front().unwrap();
        done(next)
    });
    let sheet = SettingsSheet::new(core, &bed.services, &(bed.platform.clone() as Arc<dyn Platform>), pick);
    Stage::with(bed, vec![Box::new(sheet)])
}
fn sheet(setup: impl FnOnce(&TestBed)) -> Stage {
    let bed = TestBed::new();
    setup(&bed);
    if bed.services.devices.get().is_none() {
        bed.services.devices.set(Arc::new(Devices(true)));
    }
    let core = bed.core.clone();
    sheet_on(bed, &core, vec![])
}
fn open(s: &mut Stage) {
    s.bed.core.bus.publish(Event::OpenSettings);
    s.settle();
    assert!(s.overlays[0].visible());
}
fn publish(s: &mut Stage, event: Event) {
    s.bed.core.bus.publish(event);
    s.settle();
}
/// Opens the page that has this control.
fn turn(s: &mut Stage, label: &str) {
    for (page, _) in PAGES {
        if !s.nodes.iter().any(|n| n.label == label && n.focusable) {
            s.press(page);
            s.settle();
        }
    }
}
/// Turns the wheel until the middle of the sheet shows this control of the open page.
fn scroll_to(s: &mut Stage, label: &str) {
    let middle = s.rect("Close").center() + vec2(-100.0, 200.0);
    s.frame(vec![Input::PointerMoved(middle)]);
    let delta = vec2(0.0, middle.y - s.rect(label).center().y);
    let (unit, modifiers) = (egui::MouseWheelUnit::Point, egui::Modifiers::NONE);
    let (phase, source) = (egui::TouchPhase::Move, egui::MouseWheelSource::Wheel);
    s.frame(vec![Input::MouseWheel { unit, delta, phase, source, modifiers }]);
    s.settle();
}
/// Opens a list and picks one of its lines.
fn choose(s: &mut Stage, label: &str, option: &str) {
    s.press(label);
    s.settle();
    s.press(option);
    s.settle();
}

#[test]
fn opens_with_every_control_and_closes() {
    let mut s = sheet(|_| {});
    s.settle();
    assert!(!s.overlays[0].visible());
    open(&mut s);
    assert!(s.overlays[0].wants_escape());
    let root = s.bed.core.paths.data_root().to_string_lossy().into_owned();
    let (mut found, mut root_seen) = ([0; 4], false);
    let (mut helped, mut hovered) = (std::collections::HashSet::new(), 0);
    for (page, _) in PAGES {
        s.press(page);
        s.settle();
        for (n, role) in
            found.iter_mut().zip([Role::CheckBox, Role::TextInput, Role::ComboBox, Role::PasswordInput])
        {
            *n += s.nodes.iter().filter(|node| node.role == role).count();
        }
        assert!(s.nodes.iter().filter(|n| n.focusable).all(|n| !n.label.is_empty()), "a nameless control");
        root_seen |= s.sees(&root);
        let settings =
            |n: &&crate::stage::Node| matches!(n.role, Role::CheckBox | Role::TextInput | Role::ComboBox);
        let labels: Vec<_> = s.nodes.iter().filter(settings).map(|n| n.label.clone()).collect();
        for label in labels {
            scroll_to(&mut s, &label);
            let at = s.rect(&label).center();
            s.frame(vec![Input::PointerMoved(at)]);
            (0..10).for_each(|_| s.frame(vec![])); // it comes after a moment
            helped.extend(HELP.iter().filter(|h| s.drawn.iter().any(|t| t == h.1)).map(|h| h.0));
            assert_eq!(
                helped.len(),
                {
                    hovered += 1;
                    hovered
                },
                "no help on '{label}'"
            );
            s.frame(vec![Input::PointerGone]);
            s.settle();
        }
    }
    let count = |keys: &[&str]| keys.iter().filter(|k| on_a_page(k)).count();
    let lists = 4 + count(&["pointer_orb"]) + MODELS.len() + BACKUP_MODELS.len();
    assert_eq!((found, root_seen), ([count(&TOGGLES), count(&TEXTS), lists, 2], true));
    assert_eq!(helped.len(), count(&HELP.map(|h| h.0)));
    s.press("Window");
    s.settle();
    assert_eq!(s.nodes.iter().any(|n| n.label == "Permissions"), cfg!(target_os = "macos"));
    s.escape();
    assert!(!s.overlays[0].visible());
    open(&mut s);
    s.click("Close");
    assert!(!s.overlays[0].visible());
    assert!(!s.bed.core.config.exists(), "looking at the settings writes nothing");
}

#[test]
fn each_toggle_round_trips() {
    let labels = [
        ("Think before answering", "thinking_enabled"),
        ("Ignore talk not meant for the assistant", "proactive_audio"),
        ("Wake word", "wake_word_enabled"),
        ("Push to talk", "push_to_talk_enabled"),
        ("Morning brief", "morning_brief_enabled"),
        ("Check-ins", "proactive_checkins"),
        ("System alerts", "system_alerts"),
        ("Wellbeing remarks", "wellbeing_remarks"),
        ("Frosted background", "ui_frosted"),
        ("Show what Alfred is doing on screen", "screen_marks"),
        ("Start at login", "start_at_login"),
        ("Look only: never click or type", "look_only"),
        ("Capsule at the notch", "notch_capsule"),
        ("Answer in text only, without sound", "text_only"),
        ("Let me talk over Alfred (best with headphones)", "voice_interrupt"),
        ("Lower other sound while I talk", "duck_while_listening"),
        ("Quiet sound effects", "sound_effects"),
        ("Lite mode: cheaper and faster, less thorough", "lite_mode"),
        ("Keep clear of full screen games", "game_mode"),
    ];
    assert_eq!(labels.len(), TOGGLES.len());
    let usual = |key: &str| alfred_core::config::defaults()[key].as_bool().unwrap();
    let mut s = sheet(|bed| {
        for (_, key) in labels {
            bed.core.config.set(key, (!usual(key)).into()).unwrap();
        }
    });
    open(&mut s);
    let config = s.bed.core.config.clone();
    for (label, key) in labels.into_iter().filter(|l| on_a_page(l.1)) {
        turn(&mut s, label);
        let on = |s: &Stage| s.nodes.iter().find(|n| n.label == label && n.on.is_some()).unwrap().on;
        assert_eq!(on(&s), Some(!usual(key)), "{key} is loaded from the file");
        s.press(label);
        assert_eq!((config.get(key), on(&s)), (usual(key).into(), Some(usual(key))), "{key}");
        s.press(label);
        assert_eq!(config.get(key), !usual(key), "{key}");
    }
}

#[test]
fn text_fields_save_when_left() {
    let fields = [("Assistant name", "assistant_name"), ("Your name", "user_name")];
    for (label, key) in fields {
        let mut s = sheet(|bed| bed.core.config.set(key, "before".into()).unwrap());
        open(&mut s);
        let config = s.bed.core.config.clone();
        turn(&mut s, label);
        assert_eq!(s.value(label), "before");
        s.press_focus(label);
        s.erase();
        s.frame(vec![Input::Text("  Bruce W ".into())]);
        assert_eq!(config.get(key), "before", "not while typing");
        s.key(Key::Enter);
        assert_eq!((config.str(key), s.value(label)), ("Bruce W".into(), "Bruce W".into()));
        // Closing the sheet over a half-finished edit keeps it.
        s.press_focus(label);
        s.erase();
        s.frame(vec![Input::Text("later".into())]);
        s.escape();
        assert!(!s.overlays[0].visible());
        assert_eq!(config.get(key), "later");
    }
}

#[test]
fn an_empty_assistant_name_is_not_saved() {
    let mut s = sheet(|_| {});
    open(&mut s);
    s.press_focus("Assistant name");
    s.erase();
    s.frame(vec![Input::Text("   ".into())]);
    s.key(Key::Enter);
    assert_eq!(s.value("Assistant name"), "Alfred");
    assert!(!s.bed.core.config.exists());
}

#[test]
fn voice_and_device_choices_round_trip() {
    let mut s = sheet(|bed| {
        bed.core.config.set("voice_name", "Kore".into()).unwrap();
        bed.core.config.set("output_device", "Old headset".into()).unwrap();
    });
    open(&mut s);
    let config = s.bed.core.config.clone();
    turn(&mut s, "Voice");
    assert_eq!(s.value("Voice"), "Kore, firm");
    assert_eq!(s.value("Microphone"), "System default");
    assert_eq!(s.value("Speaker"), "Old headset (not connected)");

    s.press("Voice");
    s.settle();
    for (voice, how) in VOICES {
        assert!(s.sees(&format!("{voice}, {how}")), "{voice}");
    }
    s.escape(); // closes the list, not the sheet
    s.settle();
    assert!(s.overlays[0].visible() && !s.sees("Aoede, breezy"));

    choose(&mut s, "Voice", "Aoede, breezy");
    choose(&mut s, "Microphone", "input two");
    choose(&mut s, "Speaker", "output one");
    assert_eq!(config.get("voice_name"), "Aoede");
    assert_eq!(
        (config.str("input_device"), config.str("output_device")),
        ("input two".into(), "output one".into())
    );
    choose(&mut s, "Microphone", "System default");
    assert_eq!(config.get("input_device"), "");
    s.escape();
    open(&mut s);
    turn(&mut s, "Speaker");
    assert_eq!(s.value("Speaker"), "output one");
}

#[test]
fn the_orb_has_three_sizes_and_an_off_switch() {
    if !on_a_page("pointer_orb") {
        return;
    }
    let label = "Orb beside the pointer";
    let mut s = sheet(|_| {});
    open(&mut s);
    turn(&mut s, label);
    assert_eq!(s.value(label), "Medium");
    scroll_to(&mut s, label); // a list opens only for a row that can be seen
    for (option, value) in [("Large", "large"), ("Small", "small"), ("Medium", "medium"), ("Off", "off")] {
        choose(&mut s, label, option);
        assert_eq!((s.bed.core.config.str("pointer_orb").as_str(), s.value(label).as_str()), (value, option));
        s.escape(); // a list stays open after a choice that was not made with the mouse
        s.settle();
    }
}

#[test]
fn a_sample_is_asked_for_only_by_its_button() {
    let mut s = sheet(|bed| bed.core.config.set("voice_name", "Kore".into()).unwrap());
    open(&mut s);
    turn(&mut s, "Voice");
    choose(&mut s, "Voice", "Puck, upbeat");
    assert!(s.bed.seen(EventKind::VoiceSampleRequested).is_empty());
    s.press("Play sample");
    assert_eq!(
        s.bed.seen(EventKind::VoiceSampleRequested),
        [Event::VoiceSampleRequested { voice: "Puck".into() }]
    );
}

#[test]
fn a_language_and_a_model_are_picked() {
    let mut s = sheet(|_| {});
    open(&mut s);
    let config = s.bed.core.config.clone();
    turn(&mut s, "Language");
    assert_eq!(s.value("Language"), "English");
    choose(&mut s, "Language", "Hindi");
    turn(&mut s, "Web search");
    assert_eq!(s.value("Web search"), "Usual: 3.5-flash-lite");
    choose(&mut s, "Web search", "gemini-3.5-flash");
    assert_eq!(
        (config.language(), config.model("search")),
        (Some(("Hindi", "hi")), Some("gemini-3.5-flash".into()))
    );
}

#[test]
fn the_models_page_has_backups_lite_mode_and_the_key_in_use() {
    let mut s = sheet(|bed| bed.core.config.set("gemini_api_key", OLD_KEY.into()).unwrap());
    open(&mut s);
    let config = s.bed.core.config.clone();
    turn(&mut s, "Backup 1");
    assert_eq!(s.value("Plan of a divided task"), "Usual: 3-flash-preview");
    assert!(
        s.sees("In use: the Gemini key saved in Alfred. Change it on the page Gemini key.")
            && !s.sees(OLD_KEY)
    );
    assert_eq!(s.value("Backup 2"), BACKUP_MODELS[1].1);
    choose(&mut s, "Backup 1", "None");
    choose(&mut s, "Backup 2", "gemini-3.5-flash");
    assert_eq!(config.models("fast")[..2], [LIGHTEST_MODEL, "gemini-3.5-flash"]);
    s.press("Lite mode: cheaper and faster, less thorough");
    s.settle();
    assert!(config.lite() && s.drawn.iter().any(|t| t.starts_with("On: every job")));

    let missing = alfred_core::config::Config::new(s.bed.dir.join("none.json"), None);
    assert!(pages::key_in_use(&missing).starts_with("There is no Gemini key"));
    let from_env = alfred_core::config::Config::new(s.bed.dir.join("none.json"), Some("k".into()));
    assert!(pages::key_in_use(&from_env).contains("GEMINI_API_KEY"));
}

#[test]
fn a_broken_audio_stack_leaves_the_sheet_usable() {
    let mut s = sheet(|bed| {
        bed.services.devices.set(Arc::new(Devices(false)));
        bed.core.config.set("input_device", "USB mic".into()).unwrap();
    });
    open(&mut s);
    turn(&mut s, "Microphone");
    assert_eq!(s.value("Microphone"), "USB mic (not connected)");
    turn(&mut s, "System alerts");
    s.press("System alerts");
    assert_eq!(s.bed.core.config.get("system_alerts"), true);
}

#[test]
fn scrolling_changes_no_value() {
    let mut s = sheet(|_| {});
    open(&mut s);
    s.size.y = 260.0; // the page is longer than that
    turn(&mut s, "Voice");
    let (from, voice) = (s.rect("Voice"), s.value("Voice"));
    let turn = Input::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -120.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Default::default(),
    };
    s.frame(vec![Input::PointerMoved(from.center()), turn]);
    for _ in 0..20 {
        s.frame(vec![]);
    }
    assert!(s.rect("Voice").top() < from.top() - 50.0, "the sheet scrolls");
    assert_eq!(s.value("Voice"), voice);
    assert!(!s.bed.core.config.exists());
}

#[test]
fn a_setting_that_cannot_be_written_is_reported() {
    let mut s = sheet(|bed| std::fs::create_dir_all(bed.core.config.path()).unwrap());
    open(&mut s);
    turn(&mut s, "System alerts");
    s.press("System alerts");
    s.settle();
    assert!(s.sees("I could not save that setting."));
}

#[test]
fn a_failed_save_after_closing_is_a_toast() {
    let mut s = sheet(|bed| std::fs::create_dir_all(bed.core.config.path()).unwrap());
    open(&mut s);
    s.press_focus("Your name");
    s.frame(vec![Input::Text("Bruce".into())]);
    s.escape();
    s.settle();
    assert_eq!(
        s.bed.seen(EventKind::Toast),
        [Event::Toast { text: "I could not save that setting.".into(), level: Level::Error }]
    );
}

#[test]
fn a_finished_save_leaves_a_newer_note_alone() {
    let (bed, later) = (TestBed::new(), Arc::new(Later::default()));
    let core = core_with(&bed, bed.core.bus.clone(), later.clone());
    let mut s = sheet_on(bed, &core, vec![]);
    open(&mut s);
    turn(&mut s, "System alerts");
    s.press("System alerts");
    turn(&mut s, "Save key");
    s.press("Save key"); // empty: refused at once
    let jobs = std::mem::take(&mut *later.0.lock());
    jobs.into_iter().for_each(|job| job());
    s.settle();
    assert_eq!(core.config.get("system_alerts"), true);
    assert!(s.sees("That does not look like an API key."));
    turn(&mut s, "System alerts");
    s.press("System alerts");
    assert!(!s.sees("That does not look like an API key."), "the next change clears it");
}

/// Workers that run when the test says so.
#[derive(Default)]
struct Later(Mutex<Vec<alfred_core::time::Job>>);
impl alfred_core::time::Workers for Later {
    fn spawn(&self, _name: &str, f: alfred_core::time::Job) {
        self.0.lock().push(f);
    }
}

#[test]
fn quick_changes_reach_the_file_in_order() {
    // All clicks happen before the first write.
    let (bed, later) = (TestBed::new(), Arc::new(Later::default()));
    let core = core_with(&bed, bed.core.bus.clone(), later.clone());
    let mut s = sheet_on(bed, &core, vec![]);
    open(&mut s);
    later.0.lock().clear(); // the device list
    for _ in 0..3 {
        turn(&mut s, "System alerts");
        s.press("System alerts");
    }
    let jobs = std::mem::take(&mut *later.0.lock());
    assert_eq!(jobs.len(), 1, "one writer");
    jobs.into_iter().for_each(|job| job());
    assert_eq!(s.bed.core.config.get("system_alerts"), true);
}

fn core_with(
    bed: &TestBed,
    bus: alfred_core::Bus,
    workers: Arc<dyn alfred_core::time::Workers>,
) -> Arc<Core> {
    let c = &bed.core;
    Arc::new(Core {
        paths: c.paths.clone(),
        config: c.config.clone(),
        store: c.store.clone(),
        bus,
        net: c.net.clone(),
        proc: c.proc.clone(),
        clock: c.clock.clone(),
        timers: c.timers.clone(),
        workers,
        cache: alfred_core::cache::Cache::new(c.clock.clone()),
        meter: c.meter.clone(),
        guard: c.guard.clone(),
        tunables: c.tunables.clone(),
        ask_box: Default::default(),
    })
}

#[test]
fn wake_status_and_voice_enrolment() {
    let mut s = sheet(|_| {});
    publish(&mut s, Event::WakeStatus { status: WakeState::Ready }); // before it is open
    open(&mut s);
    turn(&mut s, "Enrol voice");
    assert!(s.sees("Listening for the wake word."));
    publish(&mut s, Event::WakeStatus { status: WakeState::Unavailable });
    assert!(s.sees("Not available on this computer."));

    turn(&mut s, "Enrol voice");
    s.press("Enrol voice");
    s.settle();
    assert_eq!(s.bed.seen(EventKind::EnrolVoiceRequested).len(), 1);
    assert!(s.sees("Starting.") && s.disabled("Enrol voice"));
    let step = |step, message: &str, done, ok| Event::EnrolVoiceProgress {
        step,
        total: 3,
        message: message.into(),
        done,
        ok,
    };
    publish(&mut s, step(1, "Say the phrase.", false, false));
    assert!(s.sees("Sample 1 of 3. Say the phrase.") && s.disabled("Enrol voice"));
    publish(&mut s, step(3, "", true, true));
    assert!(s.sees("Voice enrolled.") && !s.disabled("Enrol voice"));
    publish(&mut s, step(3, "", true, false));
    assert!(s.sees("Enrolment failed."));
}

#[test]
fn a_request_nobody_hears_says_so() {
    let bed = TestBed::new();
    let core = core_with(&bed, alfred_core::Bus::new(), bed.core.workers.clone()); // no recorder on it
    let mut s = sheet_on(bed, &core, vec![]);
    core.bus.publish(Event::OpenSettings);
    s.settle();
    turn(&mut s, "Enrol voice");
    s.press("Enrol voice");
    s.settle();
    assert!(s.sees("Voice enrolment is not available right now.") && !s.disabled("Enrol voice"));
    turn(&mut s, "Pair phone");
    s.press("Pair phone");
    s.settle();
    assert!(s.sees("The phone remote is not available right now."));
}

#[test]
fn phone_pairing_shows_the_code_and_the_picture() {
    let mut s = sheet(|_| {});
    open(&mut s);
    turn(&mut s, "Pair phone");
    s.press("Pair phone");
    s.settle();
    assert_eq!(s.bed.seen(EventKind::PairPhoneRequested).len(), 1);
    assert!(s.sees("Preparing a pairing code."));
    let qr = s.bed.dir.join("qr.png");
    image::RgbImage::from_pixel(64, 64, image::Rgb([255; 3])).save(&qr).unwrap();
    let pairing = |qr_png: String| Event::PhonePairing {
        url: "http://192.168.1.9:8765".into(),
        code: "482913".into(),
        qr_png,
    };
    publish(&mut s, pairing(qr.to_string_lossy().into_owned()));
    assert!(s.sees("http://192.168.1.9:8765") && s.sees("Code: 482913"));
    assert_eq!(s.nodes.iter().filter(|n| n.role == Role::Image).count(), 1);
    publish(&mut s, Event::PhoneLinked { linked: true });
    assert!(s.sees("Phone linked."));
    publish(&mut s, pairing("/nowhere.png".into()));
    assert!(s.sees("Code: 482913") && !s.nodes.iter().any(|n| n.role == Role::Image));
}

#[test]
fn a_new_data_folder_is_remembered() {
    let bed = TestBed::new();
    let (core, target) = (bed.core.clone(), bed.dir.join("elsewhere"));
    std::fs::create_dir(&target).unwrap();
    let answers = vec![None, Some(bed.dir.join("nope")), Some(target.clone())];
    let mut s = sheet_on(bed, &core, answers);
    open(&mut s);
    let before = core.paths.data_root();
    let mut change = || {
        turn(&mut s, "Change folder");
        s.press("Change folder");
        s.settle();
        (s.sees("That folder does not exist."), s.sees("Restart to use the new data folder."))
    };
    assert_eq!(change(), (false, false)); // cancelled
    assert_eq!(change(), (true, false));
    assert_eq!(core.paths.data_root(), before);
    assert_eq!(change(), (false, true));
    assert_eq!(core.paths.data_root(), before); // until the restart
    assert!(s.sees(&target.to_string_lossy()));
    assert!(core.paths.home_root().join("root.json").is_file());
}

#[test]
fn the_notes_folder_is_picked_and_cleared() {
    let bed = TestBed::new();
    let (core, vault) = (bed.core.clone(), bed.dir.join("Vault"));
    std::fs::create_dir(&vault).unwrap();
    let home = core.paths.user_home().to_owned();
    let mut s = sheet_on(bed, &core, vec![None, Some(home), Some(vault.clone())]);
    open(&mut s);
    let mut choose = || {
        turn(&mut s, "Use an existing folder");
        s.press("Use an existing folder");
        s.settle();
        (
            core.config.str("notes_folder"),
            s.sees("Alfred cannot use that folder for notes. Choose one inside Documents, for example."),
        )
    };
    let path = vault.to_string_lossy().into_owned();
    assert_eq!(
        [choose(), choose(), choose()],
        [("".into(), false), ("".into(), true), (path.clone(), false)]
    );
    assert!(s.sees(&path));
    s.press("Clear notes folder");
    s.settle();
    assert!(core.config.str("notes_folder").is_empty() && !s.sees(&path));
    s.press("Memory");
    assert_eq!(s.bed.seen(EventKind::OpenMemory).len(), 1);
}

#[test]
fn replacing_the_key_never_shows_one() {
    let mut s = sheet(|bed| bed.core.config.set("gemini_api_key", OLD_KEY.into()).unwrap());
    open(&mut s);
    turn(&mut s, "Save key");
    assert_eq!(s.value("Gemini API key"), "");
    s.press("Save key");
    s.settle();
    assert!(s.sees("That does not look like an API key."));
    s.frame(vec![Input::Paste(NEW_KEY.into())]); // the field has the keyboard after a refusal
    s.key(Key::Enter);
    s.settle();
    assert_eq!(s.bed.core.config.get("gemini_api_key"), NEW_KEY);
    assert_eq!(s.bed.seen(EventKind::ApiKeySaved).len(), 1);
    assert!(s.sees("Key saved.") && s.value("Gemini API key").is_empty());
    assert!(!s.ever_saw(OLD_KEY) && !s.ever_saw(NEW_KEY));
}

#[test]
fn a_page_keeps_what_was_typed_when_it_goes() {
    let mut s = sheet(|_| {});
    open(&mut s);
    s.press_focus("Your name");
    s.frame(vec![Input::Text("Bruce".into())]);
    s.press("Keys");
    assert_eq!(s.bed.core.config.user_name(), "Bruce");
    publish(&mut s, Event::OpenSettingsPage { page: "What's new".into() });
    assert!(s.sees(&format!("This is version {}.", env!("CARGO_PKG_VERSION"))));
}

#[test]
fn skills_are_listed_and_shown() {
    let mut s = sheet(|bed| skills::save(&bed.core.paths, "Tea", "Making tea", "1. Boil.").unwrap());
    publish(&mut s, Event::OpenSettingsPage { page: "Skills".into() });
    assert!(s.sees("Making tea"));
    s.press("View: Tea");
    let shown = Event::ShowContent { title: "Tea".into(), text: "Making tea\n\n1. Boil.".into() };
    assert_eq!(s.bed.seen(EventKind::ShowContent), [shown]);
    assert!(!s.overlays[0].visible());
}

#[test]
fn the_folder_dialog_is_awaited_without_a_runtime() {
    let (tx, rx) = mpsc::channel::<std::task::Waker>();
    let waker = std::thread::spawn(move || rx.recv().unwrap().wake());
    let mut asked = false;
    let answer = crate::wait_for(std::future::poll_fn(move |cx| {
        if std::mem::replace(&mut asked, true) {
            return std::task::Poll::Ready(7);
        }
        tx.send(cx.waker().clone()).unwrap();
        std::task::Poll::Pending
    }));
    assert_eq!(answer, 7);
    waker.join().unwrap();
}

#[test]
fn a_shortcut_is_recorded_checked_and_removed() {
    let mut s = sheet(|bed| bed.core.config.set("window_shortcut", "ctrl+shift+w".into()).unwrap());
    open(&mut s);
    let config = s.bed.core.config.clone();
    let press = |s: &mut Stage, key, modifiers| {
        let event = |pressed| Input::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers };
        s.frame(vec![event(true)]);
        s.frame(vec![event(false)]);
        s.settle();
    };
    let ctrl_shift = egui::Modifiers { ctrl: true, shift: true, ..Default::default() };
    let recording = |s: &Stage| s.bed.seen(EventKind::RecordingShortcut).len();
    let talk = Shortcut::Talk.label();

    turn(&mut s, talk);
    s.press(talk);
    assert_eq!(s.bed.seen(EventKind::RecordingShortcut), [Event::RecordingShortcut { on: true }]);
    press(&mut s, Key::A, egui::Modifiers::NONE);
    assert!(s.sees(if cfg!(target_os = "macos") {
        "Hold Ctrl or Cmd with a key, or use a function key."
    } else {
        "Hold Ctrl or Alt with a key, or use a function key."
    }));
    press(&mut s, Key::W, ctrl_shift);
    assert!(s.sees("Ctrl + Shift + W is already: Show or hide Alfred."));
    assert_eq!((config.str("global_hotkey"), recording(&s)), (String::new(), 1));
    press(&mut s, Key::Space, ctrl_shift);
    assert_eq!((config.str("global_hotkey").as_str(), recording(&s)), ("ctrl+shift+space", 2));
    assert!(s.overlays[0].visible() && !s.sees("Press the keys"));

    s.press(talk);
    press(&mut s, Key::Escape, egui::Modifiers::NONE);
    assert_eq!((config.str("global_hotkey").as_str(), recording(&s)), ("ctrl+shift+space", 4));
    s.press(talk);
    press(&mut s, Key::Backspace, egui::Modifiers::NONE);
    assert_eq!((config.str("global_hotkey"), recording(&s)), (String::new(), 6));
    // The key labelled Y on a German keyboard lies where Z is on a US one. Windows asks the layout, US in CI.
    // Not Ctrl+Shift: off macOS Ctrl+Shift+Z is refused, most apps redo with it.
    let modifiers = egui::Modifiers { ctrl: true, alt: true, ..Default::default() };
    s.press(talk);
    let (key, physical_key) = (Key::Y, Some(Key::Z));
    s.frame(vec![Input::Key { key, physical_key, pressed: true, repeat: false, modifiers }]);
    s.settle();
    let kept = if cfg!(any(target_os = "macos", windows)) { "ctrl+alt+z" } else { "ctrl+alt+y" };
    assert_eq!((config.str("global_hotkey").as_str(), recording(&s)), (kept, 8));
    s.press(talk);
    s.click("Close");
    assert_eq!(recording(&s), 10, "closing the sheet gives the shortcuts back");
}

#[test]
fn a_right_command_shortcut_says_when_the_permission_is_missing() {
    let off = "Shortcuts with Right Cmd are off. See Accessibility in my Permissions panel.";
    for (combo, grant, told) in [
        ("rcmd+down", Grant::Denied, true),
        ("rcmd+down", Grant::Granted, false),
        ("f9", Grant::Denied, false),
    ] {
        let mut s = sheet(|bed| {
            bed.core.config.set("screen_shortcut", combo.into()).unwrap();
            *bed.platform.grants.lock() = vec![(Perm::Accessibility, grant)];
        });
        open(&mut s);
        turn(&mut s, "Push to talk");
        assert_eq!(s.sees(off), told, "{combo} {grant:?}");
    }
}

/// A setting that is only in the file is so on purpose.
#[test]
fn every_setting_is_on_a_page() {
    const FILE_ONLY: [&str; 13] = [
        "clipboard_monitor_enabled",
        "turn_tuning",
        "media_resolution",
        "camera_index",
        "debug_timestamps",
        "suppress_other_media",
        "video_play_destination",
        "city",
        "notes_folder", // the list of folders on the Data page
        "notes_raw",
        "notes_context",
        "notes_research",
        "notes_projects",
    ];
    let mut all: Vec<&str> = [&TOGGLES[..], &TEXTS[..], &FILE_ONLY[..]].concat();
    all.extend(["voice_name", "input_device", "output_device", "language", "pointer_orb"]);
    all.extend(MODELS.iter().map(|m| m.1).chain(Shortcut::ALL.map(Shortcut::setting)));
    all.extend(BACKUP_MODELS.map(|b| b.0));
    all.sort_unstable();
    let mut wanted: Vec<String> = alfred_core::config::defaults().keys().cloned().collect();
    wanted.extend(["gmail_user", "spotify_client_id"].map(String::from)); // not in the file until typed
    wanted.sort_unstable();
    assert_eq!(all, wanted, "each once, and none forgotten");
}
