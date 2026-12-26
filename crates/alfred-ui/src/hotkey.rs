//! The global hotkey and the in-window push-to-talk chord.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

use alfred_core::bus::{Bus, Event, Level};
use alfred_core::config::Config;
use alfred_core::{Res, bail, user};
use egui::Key;
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

/// The mic stays open this long after the chord was last seen down.
pub(crate) const LATCH_S: f64 = 0.42;
const KEYS: [&str; 2] = ["global_hotkey", "push_to_talk_enabled"];

/// "ctrl+alt+a". None for an empty combination.
pub(crate) fn parse(combo: &str) -> Res<Option<HotKey>> {
    let part = |p: &str| {
        // Names the settings file may hold that the crate does not know.
        Some(match p.trim().to_lowercase().as_str() {
            "" => return None,
            "mod" if !cfg!(target_os = "macos") => "ctrl".to_owned(),
            "mod" | "win" => "super".to_owned(),
            "opt" => "alt".to_owned(),
            "return" => "enter".to_owned(),
            other => other.to_owned(),
        })
    };
    let parts: Vec<String> = combo.split('+').filter_map(part).collect();
    if parts.is_empty() {
        return Ok(None);
    }
    parts.join("+").parse().map(Some).map_err(|_| user!("I do not know the hotkey {combo}."))
}

/// Registers with the OS. A trait so that the tests need no event loop.
pub(crate) trait Registrar {
    fn register(&self, key: HotKey) -> Res<()>;
    fn unregister(&self, key: HotKey);
}
impl Registrar for GlobalHotKeyManager {
    fn register(&self, key: HotKey) -> Res<()> {
        GlobalHotKeyManager::register(self, key).map_err(|e| user!("{e}"))
    }
    fn unregister(&self, key: HotKey) {
        if let Err(e) = GlobalHotKeyManager::unregister(self, key) {
            log::warn!("could not unregister the global hotkey: {e}");
        }
    }
}
/// Main thread, with the event loop running. None is logged.
pub(crate) fn system(shared: &Arc<Shared>) -> Option<Box<dyn Registrar>> {
    let manager = GlobalHotKeyManager::new().map_err(|e| log::warn!("no global hotkeys: {e}")).ok()?;
    let shared = shared.clone();
    GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
        shared.event(e.id, e.state == HotKeyState::Pressed)
    }));
    Some(Box::new(manager))
}

/// What the OS callback needs. It publishes at once instead of waiting for a pass: a hidden
/// window gets only ten a second.
pub(crate) struct Shared {
    bus: Bus,
    id: AtomicU32,
    ptt: AtomicBool,
    down: AtomicBool,
}
impl Shared {
    fn event(&self, id: u32, down: bool) {
        if id != self.id.load(Relaxed) {
            return;
        }
        if self.ptt.load(Relaxed) {
            self.down.store(down, Relaxed);
            self.bus.publish(Event::PttHeld { down });
        } else if down {
            self.bus.publish(Event::ToggleAwake);
        }
    }
}

/// With push_to_talk_enabled the global hotkey holds the mic open while it is down, otherwise a
/// press toggles awake. In the window, Ctrl+Space is push to talk.
pub(crate) struct Hotkeys {
    pub(crate) shared: Arc<Shared>,
    registrar: Option<Box<dyn Registrar>>,
    current: Option<HotKey>,
    chord_down: bool,
    held_until: Option<f64>,
}
impl Hotkeys {
    pub(crate) fn new(bus: Bus) -> Self {
        let shared = Shared { bus, id: 0.into(), ptt: false.into(), down: false.into() };
        Self { shared: Arc::new(shared), registrar: None, current: None, chord_down: false, held_until: None }
    }
    pub(crate) fn start(&mut self, registrar: Option<Box<dyn Registrar>>, config: &Config) {
        self.registrar = registrar;
        self.apply(config);
    }
    pub(crate) fn config_changed(&mut self, keys: &[String], config: &Config) {
        if keys.iter().any(|k| KEYS.contains(&k.as_str())) {
            self.apply(config);
        }
    }
    /// Registers what the settings say. Anything held is released first.
    fn apply(&mut self, config: &Config) {
        self.release();
        self.shared.ptt.store(config.flag("push_to_talk_enabled"), Relaxed);
        let combo = config.str("global_hotkey");
        if let Err(e) = self.register(&combo) {
            log::warn!("global hotkey {combo:?} not registered: {e}");
            self.shared.bus.toast(format!("The global hotkey {combo} could not be set."), Level::Warn);
        }
    }
    fn register(&mut self, combo: &str) -> Res<()> {
        let Some(key) = parse(combo)? else { return Ok(()) };
        let Some(registrar) = &self.registrar else { bail!("Global hotkeys are not available.") };
        registrar.register(key)?;
        self.shared.id.store(key.id(), Relaxed);
        self.current = Some(key);
        Ok(())
    }
    /// Unregisters, and closes a microphone that is held open.
    pub(crate) fn release(&mut self) {
        if let (Some(key), Some(registrar)) = (self.current.take(), &self.registrar) {
            self.shared.id.store(0, Relaxed);
            registrar.unregister(key);
        }
        if self.shared.down.swap(false, Relaxed) && self.held_until.is_none() {
            self.shared.bus.publish(Event::PttHeld { down: false });
        }
        self.release_chord();
    }
    pub(crate) fn release_chord(&mut self) {
        self.chord_down = false;
        if self.held_until.take().is_some() {
            self.shared.bus.publish(Event::PttHeld { down: false });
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
            self.shared.bus.publish(Event::PttHeld { down: true });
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
    use alfred_core::bus::EventKind;
    use alfred_core::testkit::TestBed;
    use egui::Modifiers;
    use parking_lot::Mutex;
    use serde_json::json;

    type Log = Arc<Mutex<Vec<String>>>;
    struct Fake(Log, bool);
    impl Registrar for Fake {
        fn register(&self, key: HotKey) -> Res<()> {
            if self.1 {
                bail!("taken");
            }
            self.0.lock().push(format!("+{key}"));
            Ok(())
        }
        fn unregister(&self, key: HotKey) {
            self.0.lock().push(format!("-{key}"));
        }
    }
    fn hotkeys(bed: &TestBed, combo: &str, ptt: bool, taken: bool) -> (Hotkeys, Log) {
        bed.core.config.set("global_hotkey", json!(combo)).unwrap();
        bed.core.config.set("push_to_talk_enabled", json!(ptt)).unwrap();
        let (mut h, log) = (Hotkeys::new(bed.core.bus.clone()), Log::default());
        h.start(Some(Box::new(Fake(log.clone(), taken))), &bed.core.config);
        (h, log)
    }
    fn press(h: &Hotkeys, down: bool) {
        h.shared.event(h.shared.id.load(Relaxed), down);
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
        let same = |a: &str, b: &str| assert_eq!(parse(a).unwrap(), Some(b.parse().unwrap()), "{a}");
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
    fn toggles_awake_on_press_only() {
        let bed = TestBed::new();
        let (h, _) = hotkeys(&bed, "ctrl+alt+a", false, false);
        press(&h, true);
        press(&h, false);
        h.shared.event(1, true); // somebody else's hotkey
        assert_eq!(bed.seen(EventKind::ToggleAwake).len(), 1);
        assert!(held(&bed).is_empty());
    }

    #[test]
    fn is_push_to_talk_when_enabled() {
        let bed = TestBed::new();
        let (h, _) = hotkeys(&bed, "f9", true, false);
        press(&h, true);
        press(&h, false);
        assert_eq!(held(&bed), [true, false]);
        assert!(bed.seen(EventKind::ToggleAwake).is_empty());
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
            let text = format!("The global hotkey {combo} could not be set.");
            assert_eq!(bed.seen(EventKind::Toast), [Event::Toast { text, level: Level::Warn }]);
            assert!(h.current.is_none());
        }
        let bed = TestBed::new();
        hotkeys(&bed, "", false, true);
        assert!(bed.seen(EventKind::Toast).is_empty());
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
