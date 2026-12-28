//! The global shortcuts and the in-window push-to-talk chord.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use alfred_core::bus::{Bus, Event, EventKind, Level, State, Subscription};
use alfred_core::config::Config;
use alfred_core::keys::{Shortcut, shown};
use alfred_core::platform::Perm;
use alfred_core::time::Clock;
use alfred_core::{Core, Res, bail, user};
use egui::Key;
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use parking_lot::Mutex;

/// The mic stays open this long after the chord was last seen down.
pub(crate) const LATCH_S: f64 = 0.42;
/// A talk key let go sooner than this was tapped, not held.
const TAP_S: f64 = 0.3;

/// A combination as it is registered. `right`: only with the right Command key.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Combo {
    pub(crate) key: HotKey,
    pub(crate) right: bool,
}
impl Combo {
    pub(crate) fn id(&self) -> u32 {
        self.key.id() ^ (u32::from(self.right) << 31)
    }
}

/// "ctrl+alt+a". None for an empty combination.
pub(crate) fn parse(combo: &str) -> Res<Option<Combo>> {
    let mut right = false;
    let part = |p: &str| {
        // Names the settings file may hold that the crate does not know.
        Some(match p.trim().to_lowercase().as_str() {
            "" => return None,
            "mod" if !cfg!(target_os = "macos") => "ctrl".to_owned(),
            "mod" | "win" => "super".to_owned(),
            "rcmd" if cfg!(target_os = "macos") => {
                right = true;
                "super".to_owned()
            }
            "opt" => "alt".to_owned(),
            "return" => "enter".to_owned(),
            other => other.to_owned(),
        })
    };
    let parts: Vec<String> = combo.split('+').filter_map(part).collect();
    if parts.is_empty() {
        return Ok(None);
    }
    let key = parts.join("+").parse().map_err(|_| user!("I do not know the hotkey {combo}."))?;
    Ok(Some(Combo { key, right }))
}

/// Registers with the OS. A trait so that the tests need no event loop.
pub(crate) trait Registrar {
    fn register(&self, combo: Combo) -> Res<()>;
    fn unregister(&self, combo: Combo);
    /// Makes what may have died with a permission anew. False: it is not allowed any more.
    fn refresh(&self) -> bool {
        true
    }
}
/// The usual way needs no permission, but cannot tell the right Command key from the left one.
struct System {
    manager: GlobalHotKeyManager,
    #[cfg(target_os = "macos")]
    right: crate::tap::RightKeys,
}
impl Registrar for System {
    fn register(&self, combo: Combo) -> Res<()> {
        #[cfg(target_os = "macos")]
        if combo.right {
            return self.right.register(combo);
        }
        self.manager.register(combo.key).map_err(|e| user!("{e}"))
    }
    fn unregister(&self, combo: Combo) {
        #[cfg(target_os = "macos")]
        if combo.right {
            return self.right.unregister(combo);
        }
        if let Err(e) = self.manager.unregister(combo.key) {
            log::warn!("could not unregister a global shortcut: {e}");
        }
    }
    #[cfg(target_os = "macos")]
    fn refresh(&self) -> bool {
        self.right.refresh()
    }
}
/// Main thread, with the event loop running. None is logged.
pub(crate) fn system(core: &Core, shared: &Arc<Shared>) -> Option<Box<dyn Registrar>> {
    // Without an X server the crate would say yes to everything and never hear a key.
    #[cfg(target_os = "linux")]
    if !crate::x11::reachable() {
        return None;
    }
    let manager = GlobalHotKeyManager::new().map_err(|e| log::warn!("no global hotkeys: {e}")).ok()?;
    let own = shared.clone();
    GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
        own.event(e.id, e.state == HotKeyState::Pressed)
    }));
    #[cfg(not(target_os = "macos"))]
    let _ = core;
    Some(Box::new(System {
        manager,
        #[cfg(target_os = "macos")]
        right: crate::tap::RightKeys::new(core.workers.clone(), shared.clone()),
    }))
}

#[derive(Default)]
struct Talk {
    /// It holds the microphone open.
    open: bool,
    /// So does Ctrl+Space in the window. The microphone is let go when neither does.
    chord: bool,
    /// Down since then, and whether that woke him.
    since: Option<(f64, bool)>,
}
/// What the OS callbacks need. They publish at once instead of waiting for a pass: a hidden
/// window gets only ten a second.
pub(crate) struct Shared {
    bus: Bus,
    clock: Arc<dyn Clock>,
    ids: Mutex<Vec<(u32, Shortcut)>>,
    ptt: AtomicBool,
    asleep: AtomicBool,
    talk: Mutex<Talk>,
}
impl Shared {
    /// Any thread.
    pub(crate) fn event(&self, id: u32, down: bool) {
        let which = self.ids.lock().iter().find(|k| k.0 == id).map(|k| k.1);
        match which {
            Some(Shortcut::Talk) => self.talk(down),
            Some(which) if down => self.bus.publish(Event::ShortcutPressed { which }),
            _ => {}
        }
    }
    /// Held, it is a microphone button. A tap turns listening on, the next one off: with push to talk
    /// that is the open microphone, without it being awake.
    fn talk(&self, down: bool) {
        let mut then = vec![];
        {
            let mut t = self.talk.lock();
            if down && !t.open {
                t.open = true;
                t.since = Some((self.clock.mono(), self.asleep.load(Relaxed)));
                then.push(Event::PttHeld { down: true });
            } else if down && t.since.is_none() {
                t.open = false; // the second tap
                then.extend((!t.chord).then_some(Event::PttHeld { down: false }));
            } else if !down && let Some((at, woke)) = t.since.take() {
                let tapped = self.clock.mono() - at < TAP_S;
                t.open = tapped && self.ptt.load(Relaxed);
                if !t.open {
                    then.extend((!t.chord).then_some(Event::PttHeld { down: false }));
                    if tapped && !woke {
                        then.push(Event::ToggleAwake);
                    }
                }
            }
        }
        then.into_iter().for_each(|e| self.bus.publish(e));
    }
    fn chord(&self, down: bool) {
        let open = {
            let mut t = self.talk.lock();
            t.chord = down;
            t.open
        };
        if down || !open {
            self.bus.publish(Event::PttHeld { down });
        }
    }
    /// Lets go of a microphone that a tap left open. `held`: also of one whose key is down.
    fn let_go(&self, held: bool) {
        let shut = {
            let mut t = self.talk.lock();
            let shut = t.open && (held || t.since.is_none());
            if shut {
                (t.open, t.since) = (false, None);
            }
            shut && !t.chord
        };
        if shut {
            self.bus.publish(Event::PttHeld { down: false });
        }
    }
}

/// The shortcuts of the settings, registered with the OS. In the window, Ctrl+Space is push to talk.
pub(crate) struct Hotkeys {
    pub(crate) shared: Arc<Shared>,
    registrar: Option<Box<dyn Registrar>>,
    current: Vec<Combo>,
    /// One could not be registered: macOS may allow it later.
    missing: bool,
    chord_down: bool,
    held_until: Option<f64>,
    _state: Subscription,
}
impl Hotkeys {
    pub(crate) fn new(core: &Core) -> Self {
        let shared = Arc::new(Shared {
            bus: core.bus.clone(),
            clock: core.clock.clone(),
            ids: Mutex::default(),
            ptt: false.into(),
            asleep: false.into(),
            talk: Mutex::default(),
        });
        let own = shared.clone();
        let state = move |e: &Event| {
            if let Event::StateChanged { state } = e {
                own.asleep.store(*state == State::Sleeping, Relaxed);
                if *state == State::Sleeping {
                    own.let_go(false); // the next tap is to wake him, not to end this one
                }
            }
        };
        let _state = core.bus.subscribe(&[EventKind::StateChanged], Arc::new(state));
        Self {
            shared,
            registrar: None,
            current: vec![],
            missing: false,
            chord_down: false,
            held_until: None,
            _state,
        }
    }
    pub(crate) fn start(&mut self, registrar: Option<Box<dyn Registrar>>, config: &Config) {
        self.registrar = registrar;
        self.apply(config, false);
    }
    pub(crate) fn config_changed(&mut self, keys: &[String], config: &Config) {
        let ours = |k: &String| {
            k == "push_to_talk_enabled" || Shortcut::ALL.iter().any(|s| s.setting() == k.as_str())
        };
        if keys.iter().any(ours) {
            self.apply(config, true);
        }
    }
    /// The settings record a new one, which a registered one would swallow.
    pub(crate) fn recording(&mut self, on: bool, config: &Config) {
        if on { self.release() } else { self.apply(config, false) }
    }
    /// The window came to the front, perhaps from System Settings.
    pub(crate) fn retry(&mut self, config: &Config) {
        if !self.registrar.as_ref().is_none_or(|r| r.refresh()) {
            self.apply(config, false);
        } else if self.missing && self.registrar.is_some() {
            self.add(config, false);
        }
    }
    /// Registers what the settings say. Anything held is released first.
    fn apply(&mut self, config: &Config, changed: bool) {
        self.release();
        self.shared.ptt.store(config.flag("push_to_talk_enabled"), Relaxed);
        self.add(config, changed);
    }
    /// Registers what is not registered yet. `changed`: the user is there and hears about a missing
    /// permission; at the start the permission notice says it.
    fn add(&mut self, config: &Config, changed: bool) {
        self.missing = false;
        for which in Shortcut::ALL.into_iter().filter(|s| s.available()) {
            if self.shared.ids.lock().iter().any(|k| k.1 == which) {
                continue;
            }
            let combo = config.str(which.setting());
            let Err(e) = self.register(which, &combo) else { continue };
            log::warn!("global shortcut {which:?} not registered: {e}");
            self.missing = true;
            let refused = Perm::refused_in(&e.say).is_some();
            if refused && changed {
                self.shared.bus.toast(e.say, Level::Warn);
            } else if !refused {
                let text = format!("The global hotkey {} could not be set.", shown(&combo));
                self.shared.bus.toast(text, Level::Warn);
            }
        }
    }
    fn register(&mut self, which: Shortcut, combo: &str) -> Res<()> {
        let Some(combo) = parse(combo)? else { return Ok(()) };
        let Some(registrar) = &self.registrar else { bail!("Global hotkeys are not available.") };
        if self.current.contains(&combo) {
            bail!("Another shortcut has it.");
        }
        registrar.register(combo)?;
        self.shared.ids.lock().push((combo.id(), which));
        self.current.push(combo);
        Ok(())
    }
    /// Unregisters, and closes a microphone that is held open.
    pub(crate) fn release(&mut self) {
        self.shared.ids.lock().clear();
        for combo in self.current.drain(..) {
            if let Some(registrar) = &self.registrar {
                registrar.unregister(combo);
            }
        }
        self.shared.let_go(true);
        self.release_chord();
    }
    pub(crate) fn release_chord(&mut self) {
        self.chord_down = false;
        if self.held_until.take().is_some() {
            self.shared.chord(false);
        }
    }

    /// Watches the chord in the raw input and takes it out, so that no text field gets a space.
    pub(crate) fn filter(&mut self, events: &mut Vec<egui::Event>, focused: bool) {
        if !focused {
            self.chord_down = false;
        }
        if !self.shared.ptt.load(Relaxed) {
            return;
        }
        events.retain(|e| match e {
            egui::Event::Key { key: Key::Space, pressed: true, modifiers, .. } if modifiers.ctrl => {
                self.chord_down = true;
                false
            }
            egui::Event::Key { key: Key::Space, pressed: false, .. } => {
                !std::mem::replace(&mut self.chord_down, false)
            }
            egui::Event::Text(t) => !(self.chord_down && t == " "),
            _ => true,
        });
    }
    /// Every pass: opens the mic when the chord goes down, closes it when it was not seen down
    /// for LATCH_S. Seconds until the next check are due.
    pub(crate) fn tick(&mut self, now: f64) -> Option<f64> {
        if self.chord_down && self.held_until.replace(now + LATCH_S).is_none() {
            self.shared.chord(true);
        }
        let left = self.held_until? - now;
        if left > 0.0 {
            return Some(left);
        }
        self.release_chord();
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::testkit::TestBed;
    use egui::Modifiers;
    use serde_json::json;

    type Log = Arc<Mutex<Vec<String>>>;
    struct Fake(Log, bool);
    impl Registrar for Fake {
        fn register(&self, combo: Combo) -> Res<()> {
            if self.1 {
                bail!("taken");
            }
            self.0.lock().push(format!("+{}", combo.key));
            Ok(())
        }
        fn unregister(&self, combo: Combo) {
            self.0.lock().push(format!("-{}", combo.key));
        }
    }
    fn hotkeys(bed: &TestBed, combo: &str, ptt: bool, taken: bool) -> (Hotkeys, Log) {
        bed.core.config.set("global_hotkey", json!(combo)).unwrap();
        bed.core.config.set("screen_shortcut", json!("")).unwrap();
        bed.core.config.set("push_to_talk_enabled", json!(ptt)).unwrap();
        let (mut h, log) = (Hotkeys::new(&bed.core), Log::default());
        h.start(Some(Box::new(Fake(log.clone(), taken))), &bed.core.config);
        (h, log)
    }
    fn press(h: &Hotkeys, down: bool) {
        let id = h.shared.ids.lock().first().map_or(0, |k| k.0);
        h.shared.event(id, down);
    }
    fn held(bed: &TestBed) -> Vec<bool> {
        let down = |e| matches!(e, Event::PttHeld { down: true });
        bed.seen(EventKind::PttHeld).into_iter().map(down).collect()
    }
    fn space(pressed: bool, modifiers: Modifiers) -> egui::Event {
        egui::Event::Key { key: Key::Space, physical_key: None, pressed, repeat: false, modifiers }
    }

    #[test]
    fn combinations_parse_like_the_settings_write_them() {
        let same = |a: &str, b: &str| {
            assert_eq!(parse(a).unwrap().map(|c| (c.key, c.right)), Some((b.parse().unwrap(), false)), "{a}")
        };
        same("ctrl+alt+a", "ctrl+alt+a");
        same(" Cmd + Shift + Space ", "super+shift+space");
        same("opt+return", "alt+enter");
        same("mod+f9", if cfg!(target_os = "macos") { "super+f9" } else { "ctrl+f9" });
        same("win+f9", "super+f9");
        same("f9", "f9");
        assert_eq!(parse("  ").unwrap(), None);
        for bad in ["ctrl+", "hyper+a", "ctrl+a+b", "nonsense"] {
            assert_eq!(parse(bad).unwrap_err().say, format!("I do not know the hotkey {bad}."));
        }
    }

    #[test]
    fn a_tap_toggles_awake_and_a_hold_only_wakes() {
        let bed = TestBed::new();
        let (h, _) = hotkeys(&bed, "ctrl+alt+a", false, false);
        let toggles = || bed.seen(EventKind::ToggleAwake).len();
        h.shared.event(1, true); // somebody else's hotkey
        assert!(held(&bed).is_empty());
        press(&h, true);
        press(&h, true); // the key repeats
        press(&h, false);
        assert_eq!((toggles(), held(&bed)), (1, vec![true, false]));
        bed.core.bus.publish(Event::StateChanged { state: State::Sleeping });
        press(&h, true); // this wakes him, so the tap is done
        press(&h, false);
        assert_eq!((toggles(), held(&bed).len()), (1, 4));
        bed.core.bus.publish(Event::StateChanged { state: State::Idle });
        press(&h, true);
        bed.time.advance(1.0);
        press(&h, false);
        assert_eq!((toggles(), held(&bed).len()), (1, 6), "held: he stays awake");
    }

    #[test]
    fn the_other_shortcuts_say_what_they_are_for() {
        let bed = TestBed::new();
        bed.core.config.set("type_shortcut", json!("ctrl+alt+t")).unwrap();
        bed.core.config.set("window_shortcut", json!("ctrl+alt+t")).unwrap(); // edited by hand
        let (h, log) = hotkeys(&bed, "", false, false);
        let mac = cfg!(target_os = "macos");
        let ids = h.shared.ids.lock().clone();
        assert_eq!(ids.len(), 1);
        assert_eq!((log.lock().len(), bed.seen(EventKind::Toast).len()), (1, usize::from(mac)));
        press(&h, true);
        press(&h, false);
        let which = if mac { Shortcut::Type } else { Shortcut::Window };
        assert_eq!(bed.seen(EventKind::ShortcutPressed), [Event::ShortcutPressed { which }]);
    }

    #[test]
    fn every_key_of_the_recorder_can_be_registered() {
        for (name, code) in alfred_core::keys::KEYS {
            let combo = parse(&format!("ctrl+{name}")).unwrap().unwrap();
            #[cfg(target_os = "macos")]
            assert_eq!(crate::tap::code(&combo), Some(code), "{name}");
            let _ = (combo, code);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn recording_lets_go_and_a_missing_permission_is_told_once_the_user_is_there() {
        struct Refuses(Log);
        impl Registrar for Refuses {
            fn register(&self, combo: Combo) -> Res<()> {
                self.0.lock().push(format!("{}", combo.right));
                bail!("No. {}", Perm::Accessibility.fix())
            }
            fn unregister(&self, _: Combo) {}
        }
        let (bed, log) = (TestBed::new(), Log::default());
        let mut h = Hotkeys::new(&bed.core);
        h.start(Some(Box::new(Refuses(log.clone()))), &bed.core.config);
        assert_eq!((log.lock().join(" "), bed.seen(EventKind::Toast).len()), ("true".into(), 0));
        h.retry(&bed.core.config);
        h.config_changed(&["screen_shortcut".into()], &bed.core.config);
        assert_eq!((log.lock().len(), bed.seen(EventKind::Toast).len()), (3, 1));

        let (mut h, log) = hotkeys(&bed, "f9", false, false);
        h.recording(true, &bed.core.config);
        h.recording(false, &bed.core.config);
        h.retry(&bed.core.config); // nothing is missing
        assert_eq!(log.lock().iter().map(|l| &l[..1]).collect::<String>(), "+-+");
    }

    #[test]
    fn is_push_to_talk_when_enabled() {
        let bed = TestBed::new();
        let (h, _) = hotkeys(&bed, "f9", true, false);
        press(&h, true);
        bed.time.advance(1.0);
        press(&h, false);
        assert_eq!(held(&bed), [true, false]);
        press(&h, true); // a tap leaves the microphone open
        press(&h, false);
        assert_eq!(held(&bed), [true, false, true]);
        press(&h, true); // until the next one
        press(&h, false);
        assert_eq!(held(&bed), [true, false, true, false]);
        assert!(bed.seen(EventKind::ToggleAwake).is_empty());
    }

    #[test]
    fn a_microphone_left_open_is_let_go_when_he_falls_asleep() {
        let bed = TestBed::new();
        let (h, _) = hotkeys(&bed, "f9", true, false);
        press(&h, true);
        press(&h, false);
        bed.core.bus.publish(Event::StateChanged { state: State::Sleeping });
        assert_eq!(held(&bed), [true, false]);
        press(&h, true); // opens it at once, not as a second tap
        bed.core.bus.publish(Event::StateChanged { state: State::Sleeping }); // the key is still down
        assert_eq!(held(&bed), [true, false, true]);
        bed.time.advance(1.0);
        press(&h, false);
        assert_eq!(held(&bed), [true, false, true, false]);
    }

    #[test]
    fn the_talk_key_and_the_chord_do_not_let_go_for_each_other() {
        let bed = TestBed::new();
        let (mut h, _) = hotkeys(&bed, "f9", true, false);
        press(&h, true);
        press(&h, false); // open
        h.filter(&mut vec![space(true, Modifiers::CTRL), space(false, Modifiers::NONE)], true);
        h.chord_down = true;
        h.tick(0.0);
        h.release_chord();
        assert_eq!(held(&bed), [true, true], "the tap keeps it open");
        h.chord_down = true;
        h.tick(1.0);
        press(&h, true);
        press(&h, false);
        assert_eq!(held(&bed), [true, true, true], "the chord keeps it open");
        h.release_chord();
        assert_eq!(held(&bed), [true, true, true, false]);
    }

    #[test]
    fn coming_back_makes_anew_what_a_lost_permission_broke() {
        struct Breaks(Log, Arc<AtomicBool>);
        impl Registrar for Breaks {
            fn register(&self, combo: Combo) -> Res<()> {
                self.0.lock().push(format!("+{}", combo.key));
                if self.1.load(Relaxed) { Ok(()) } else { bail!("No. {}", Perm::Accessibility.fix()) }
            }
            fn unregister(&self, combo: Combo) {
                self.0.lock().push(format!("-{}", combo.key));
            }
            fn refresh(&self) -> bool {
                self.1.load(Relaxed)
            }
        }
        let (bed, log, allowed) = (TestBed::new(), Log::default(), Arc::new(AtomicBool::new(true)));
        bed.core.config.set("screen_shortcut", json!("")).unwrap();
        bed.core.config.set("window_shortcut", json!("f9")).unwrap();
        let config = &bed.core.config;
        let mut h = Hotkeys::new(&bed.core);
        h.start(Some(Box::new(Breaks(log.clone(), allowed.clone()))), config);
        h.retry(config);
        assert_eq!((log.lock().len(), h.missing), (1, false), "nothing was broken");
        allowed.store(false, Relaxed);
        h.retry(config);
        assert_eq!((log.lock().len(), h.missing), (3, true));
        allowed.store(true, Relaxed);
        h.retry(config);
        assert_eq!((log.lock().join(" "), h.missing), ("+F9 -F9 +F9 +F9".into(), false));
    }

    #[test]
    fn registers_again_when_the_settings_change_and_lets_go_at_the_end() {
        let bed = TestBed::new();
        let (mut h, log) = hotkeys(&bed, "f9", false, false);
        h.config_changed(&["voice_name".into()], &bed.core.config);
        assert_eq!(log.lock().len(), 1);
        bed.core.config.set("global_hotkey", json!("f10")).unwrap();
        bed.core.config.set("push_to_talk_enabled", json!(true)).unwrap();
        h.config_changed(&["global_hotkey".into(), "push_to_talk_enabled".into()], &bed.core.config);
        assert_eq!(log.lock().iter().map(|l| &l[..1]).collect::<String>(), "+-+");
        press(&h, true);
        h.release();
        assert_eq!(held(&bed), [true, false]); // released, not left open
        assert_eq!(log.lock().len(), 4);
        press(&h, true);
        h.release();
        assert_eq!(log.lock().len(), 4);
    }

    #[test]
    fn a_failure_is_a_toast() {
        for (combo, taken) in [("f9", true), ("hyper+q", false)] {
            let bed = TestBed::new();
            let (h, _) = hotkeys(&bed, combo, false, taken);
            let text = format!("The global hotkey {} could not be set.", shown(combo));
            assert_eq!(bed.seen(EventKind::Toast), [Event::Toast { text, level: Level::Warn }]);
            assert!(h.current.is_empty());
        }
        let bed = TestBed::new();
        let (mut h, _) = hotkeys(&bed, "", false, true);
        assert!(bed.seen(EventKind::Toast).is_empty());
        bed.core.config.set("global_hotkey", json!("f9")).unwrap();
        h.start(None, &bed.core.config);
        h.retry(&bed.core.config); // nothing to try again with: told once
        assert_eq!(bed.seen(EventKind::Toast).len(), 1);
    }

    #[test]
    fn the_chord_latches_for_420_ms() {
        let bed = TestBed::new();
        let (mut h, _) = hotkeys(&bed, "", true, false);
        let mut events = vec![space(true, Modifiers::CTRL), egui::Event::Text(" ".into())];
        h.filter(&mut events, true);
        assert!(events.is_empty()); // the text field never sees it
        assert_eq!(h.tick(0.0), Some(LATCH_S));
        assert!(h.tick(0.6).is_some()); // still down: extended, no second event
        assert_eq!(held(&bed), [true]);
        h.filter(&mut vec![space(false, Modifiers::NONE)], true);
        assert!(h.tick(0.9).is_some()); // released, the latch runs out
        assert_eq!(h.tick(1.03), None);
        assert_eq!(held(&bed), [true, false]);
        assert_eq!(h.tick(2.0), None);

        h.filter(&mut vec![space(true, Modifiers::CTRL)], true);
        h.tick(3.0);
        h.filter(&mut vec![], false); // the window lost the keyboard: no key-up will come
        assert_eq!(h.tick(3.5), None);
        h.filter(&mut vec![space(true, Modifiers::CTRL)], true);
        h.tick(4.0);
        h.release();
        assert_eq!(held(&bed), [true, false, true, false, true, false]);
    }

    #[test]
    fn the_chord_is_off_without_push_to_talk() {
        let bed = TestBed::new();
        let (mut h, _) = hotkeys(&bed, "", false, false);
        let mut events = vec![space(true, Modifiers::CTRL)];
        h.filter(&mut events, true);
        assert_eq!((events.len(), h.tick(0.0)), (1, None));
        let (mut h, _) = hotkeys(&bed, "", true, false);
        let mut events = vec![space(true, Modifiers::NONE), egui::Event::Text(" ".into())];
        h.filter(&mut events, true); // plain typing
        assert_eq!((events.len(), h.tick(0.0)), (2, None));
        assert!(held(&bed).is_empty());
    }
}
