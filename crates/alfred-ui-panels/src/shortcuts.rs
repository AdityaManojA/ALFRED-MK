//! The shortcut rows of the settings: press the button, then the keys.
use std::sync::Arc;

use alfred_core::Core;
use alfred_core::bus::Event;
use alfred_core::keys::{Shortcut, canonical, clash, shown};
use alfred_core::platform::Platform;
use egui::{Button, Context, Key, Ui, vec2};

const HELP: &str = "Press one, then the keys. Backspace removes it, Esc keeps the old one.";
const WAITING: &str = "Press the keys";

pub(crate) struct Shortcuts {
    core: Arc<Core>,
    platform: Arc<dyn Platform>,
    /// As shown; "" is none.
    combos: Vec<(Shortcut, String)>,
    recording: Option<Shortcut>,
    note: String,
}
impl Shortcuts {
    pub(crate) fn new(core: &Arc<Core>, platform: &Arc<dyn Platform>) -> Self {
        let (core, platform) = (core.clone(), platform.clone());
        Self { core, platform, combos: vec![], recording: None, note: String::new() }
    }
    pub(crate) fn load(&mut self) {
        self.combos = Shortcut::ALL.map(|s| (s, self.core.config.str(s.setting()))).into();
        self.note.clear();
    }
    pub(crate) fn note(&self) -> &str {
        if self.note.is_empty() { HELP } else { &self.note }
    }
    /// Ends the recording: the global shortcuts work again.
    pub(crate) fn stop(&mut self) {
        if self.recording.take().is_some() {
            self.core.bus.publish(Event::RecordingShortcut { on: false });
        }
    }
    pub(crate) fn show(&mut self, ui: &mut Ui, which: Shortcut, width: f32) -> egui::Response {
        let combo = self.combos.iter().find(|c| c.0 == which).map_or("", |c| &c.1);
        let text = match combo {
            _ if self.recording == Some(which) => WAITING.to_owned(),
            "" => "None".to_owned(),
            combo => shown(combo),
        };
        let button = ui.add(Button::new(text).min_size(vec2(width, 0.0)).truncate());
        if button.clicked() {
            let again = self.recording == Some(which);
            self.stop();
            self.note.clear();
            if !again {
                self.recording = Some(which);
                self.core.bus.publish(Event::RecordingShortcut { on: true });
            }
        }
        button
    }
    /// Before anything else sees the keys. What to save, once a combination was pressed.
    pub(crate) fn logic(&mut self, ctx: &Context) -> Option<(Shortcut, String)> {
        let which = self.recording?;
        if !ctx.input(|i| i.focused) {
            self.stop(); // no key arrives here any more
            return None;
        }
        let mut pressed = None;
        ctx.input_mut(|i| {
            i.events.retain(|e| match e {
                egui::Event::Key { key, physical_key, pressed: down, repeat, modifiers } => {
                    if *down && !repeat {
                        pressed = Some((physical_key.unwrap_or(*key), *modifiers));
                    }
                    false
                }
                egui::Event::Text(_) => false,
                _ => true,
            });
        });
        let (key, held) = pressed?;
        let combo = match key {
            Key::Escape => {
                self.stop();
                return None;
            }
            Key::Backspace | Key::Delete if held.is_none() => String::new(),
            _ => {
                let command = if self.platform.right_command() { "rcmd+" } else { "cmd+" };
                let parts = [
                    (held.ctrl, "ctrl+"),
                    (held.alt, "alt+"),
                    (held.shift, "shift+"),
                    (held.mac_cmd, command),
                ];
                let typed: String = parts.iter().filter(|p| p.0).map(|p| p.1).chain([key.name()]).collect();
                let Some(combo) = canonical(&typed) else {
                    self.note = "Hold Ctrl, Alt or Cmd with a key, or use a function key.".into();
                    return None;
                };
                if let Some(why) = clash(&self.core.config, which, &combo) {
                    self.note = why; // still recording: another one can be tried at once
                    return None;
                }
                combo
            }
        };
        if let Some(c) = self.combos.iter_mut().find(|c| c.0 == which) {
            c.1.clone_from(&combo);
        }
        self.note.clear();
        self.stop();
        Some((which, combo))
    }
}
