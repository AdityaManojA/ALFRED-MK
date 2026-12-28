//! Global shortcuts as the settings write them: "ctrl+shift+space", "rcmd+down". Names only, no OS call.
use crate::config::Config;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Shortcut {
    /// Held: the microphone is open. A tap turns listening on or off.
    Talk,
    /// A small box beside the pointer to type in.
    Type,
    /// Draw around something on the screen, then ask about it.
    Screen,
    /// Shows or hides the window.
    Window,
}
impl Shortcut {
    pub const ALL: [Shortcut; 4] = [Shortcut::Talk, Shortcut::Type, Shortcut::Screen, Shortcut::Window];
    /// Where Config keeps it. A name with "key" in it would be redacted from the log as a secret.
    pub fn setting(self) -> &'static str {
        match self {
            Shortcut::Talk => "global_hotkey",
            Shortcut::Type => "type_shortcut",
            Shortcut::Screen => "screen_shortcut",
            Shortcut::Window => "window_shortcut",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Shortcut::Talk => "Talk (hold, or tap to toggle)",
            Shortcut::Type => "Type beside the pointer",
            Shortcut::Screen => "Draw on the screen and ask",
            Shortcut::Window => "Show or hide Alfred",
        }
    }
    /// The overlay for drawing and typing is macOS only.
    pub fn available(self) -> bool {
        cfg!(target_os = "macos") || matches!(self, Shortcut::Talk | Shortcut::Window)
    }
}

/// Every key a shortcut may end in, with its virtual key code on macOS.
#[rustfmt::skip]
pub const KEYS: [(&str, u16); 74] = [
    ("a", 0x00), ("s", 0x01), ("d", 0x02), ("f", 0x03), ("h", 0x04), ("g", 0x05), ("z", 0x06), ("x", 0x07),
    ("c", 0x08), ("v", 0x09), ("b", 0x0b), ("q", 0x0c), ("w", 0x0d), ("e", 0x0e), ("r", 0x0f), ("y", 0x10),
    ("t", 0x11), ("1", 0x12), ("2", 0x13), ("3", 0x14), ("4", 0x15), ("6", 0x16), ("5", 0x17), ("equal", 0x18),
    ("9", 0x19), ("7", 0x1a), ("minus", 0x1b), ("8", 0x1c), ("0", 0x1d), ("bracketright", 0x1e), ("o", 0x1f),
    ("u", 0x20), ("bracketleft", 0x21), ("i", 0x22), ("p", 0x23), ("enter", 0x24), ("l", 0x25), ("j", 0x26),
    ("quote", 0x27), ("k", 0x28), ("semicolon", 0x29), ("backslash", 0x2a), ("comma", 0x2b), ("slash", 0x2c),
    ("n", 0x2d), ("m", 0x2e), ("period", 0x2f), ("tab", 0x30), ("space", 0x31), ("backquote", 0x32),
    ("home", 0x73), ("pageup", 0x74), ("end", 0x77), ("pagedown", 0x79), ("left", 0x7b), ("right", 0x7c),
    ("down", 0x7d), ("up", 0x7e), ("f1", 0x7a), ("f2", 0x78), ("f3", 0x63), ("f4", 0x76), ("f5", 0x60),
    ("f6", 0x61), ("f7", 0x62), ("f8", 0x64), ("f9", 0x65), ("f10", 0x6d), ("f11", 0x67), ("f12", 0x6f),
    ("f13", 0x69), ("f14", 0x6b), ("f15", 0x71), ("f16", 0x6a),
];
const MODIFIERS: [&str; 5] = ["ctrl", "alt", "shift", "cmd", "rcmd"];
/// What macOS, most apps or Alfred's own window already do with these.
#[rustfmt::skip]
const TAKEN: [&str; 52] = [
    "f4", "f11", "ctrl+space", "ctrl+up", "ctrl+down", "ctrl+left", "ctrl+right", "ctrl+cmd+q", "cmd+up",
    "cmd+down", "cmd+left", "cmd+right", "cmd+space", "cmd+tab", "cmd+q", "cmd+w", "cmd+c", "cmd+v", "cmd+x",
    "cmd+z", "cmd+a", "cmd+s", "cmd+comma", "shift+cmd+3", "shift+cmd+4", "shift+cmd+5",
    "cmd+f", "cmd+g", "cmd+n", "cmd+t", "cmd+o", "cmd+p", "cmd+r", "cmd+h", "cmd+m", "cmd+b", "cmd+i", "cmd+k",
    "cmd+l", "cmd+enter", "cmd+backquote", "shift+cmd+z", "shift+cmd+t", "shift+cmd+n", "shift+cmd+up",
    "shift+cmd+down", "shift+cmd+left", "shift+cmd+right", "alt+up", "alt+down", "alt+left", "alt+right",
];
/// Plasma keeps these to itself: they never reach Alfred, although registering them succeeds.
#[rustfmt::skip]
const PLASMA: [&str; 17] = [
    "ctrl+f1", "ctrl+f2", "ctrl+f3", "ctrl+f4", "ctrl+f7", "ctrl+f9", "ctrl+f10", "cmd+f1", "cmd+f2", "cmd+f3",
    "cmd+f4", "cmd+f7", "cmd+f9", "cmd+f10", "ctrl+alt+t", "alt+f2", "alt+f3",
];
const SIGNS: [&str; 11] = [
    "equal",
    "minus",
    "bracketright",
    "bracketleft",
    "quote",
    "semicolon",
    "backslash",
    "comma",
    "slash",
    "period",
    "backquote",
];

/// The one way to write a combination: modifiers in the order above, then the key. "rcmd" is the right
/// Command key alone. None when it is not one: an unknown word, two keys, or a key that would be lost
/// for typing.
pub fn canonical(combo: &str) -> Option<String> {
    let (mut held, mut key) = ([false; MODIFIERS.len()], None);
    for part in combo.split('+') {
        let part = part.trim().to_lowercase();
        let name = match part.as_str() {
            "mod" if cfg!(target_os = "macos") => "cmd",
            "mod" | "control" => "ctrl",
            "opt" | "option" => "alt",
            "command" | "super" | "win" | "meta" => "cmd",
            "return" => "enter",
            "equals" => "equal",
            "backtick" => "backquote",
            "openbracket" => "bracketleft",
            "closebracket" => "bracketright",
            other => other.strip_prefix("arrow").unwrap_or(other),
        };
        if let Some(i) = MODIFIERS.iter().position(|m| *m == name) {
            held[i] = true;
        } else {
            let known = KEYS.iter().find(|k| k.0 == name)?.0;
            if key.replace(known).is_some() {
                return None;
            }
        }
    }
    let key = key?;
    let function = key.len() > 1 && key[1..].parse::<u8>().is_ok();
    let [ctrl, alt, _, cmd, rcmd] = held;
    // On macOS Option with a character types another one. Option + Space stays: launchers use it.
    let types = cfg!(target_os = "macos") && (key.len() == 1 || SIGNS.contains(&key));
    if !(ctrl || (alt && !types) || cmd || rcmd || function) || (cmd && rcmd) {
        return None;
    }
    let parts = MODIFIERS.iter().zip(held).filter(|m| m.1).map(|m| *m.0);
    Some(parts.chain([key]).collect::<Vec<_>>().join("+"))
}

/// As the settings show it: "Right Cmd + Down".
pub fn shown(combo: &str) -> String {
    let word = |p: &str| match p.trim() {
        "rcmd" => "Right Cmd".to_owned(),
        p => p.chars().take(1).flat_map(char::to_uppercase).chain(p.chars().skip(1)).collect(),
    };
    combo.split('+').map(word).collect::<Vec<_>>().join(" + ")
}

/// Why `which` cannot be `combo` (as canonical() writes it), when something else has it.
pub fn clash(config: &Config, which: Shortcut, combo: &str) -> Option<String> {
    // Either Command key triggers a plain "cmd", so the two overlap.
    let either = |c: &str| c.replace("rcmd", "cmd");
    let others = Shortcut::ALL.into_iter().filter(|s| *s != which);
    for other in others {
        if canonical(&config.str(other.setting())).is_some_and(|c| either(&c) == either(combo)) {
            return Some(format!("{} is already: {}.", shown(combo), other.label()));
        }
    }
    // With the right Command key alone the arrows are free: the left one keeps their usual meaning.
    let arrow = ["+up", "+down", "+left", "+right"].iter().any(|a| combo.ends_with(a));
    let taken = TAKEN.contains(&combo) || (!arrow && TAKEN.contains(&either(combo).as_str()));
    let plasma = cfg!(target_os = "linux") && PLASMA.contains(&either(combo).as_str());
    (taken || plasma || (!cfg!(target_os = "macos") && taken_off_mac(combo)))
        .then(|| format!("{} is used by the system or by most apps.", shown(combo)))
}

/// Windows and Linux programs do with Ctrl what Mac ones do with Command.
fn taken_off_mac(combo: &str) -> bool {
    ["alt+f4", "alt+tab", "alt+space"].contains(&combo)
        || canonical(&combo.replace("ctrl", "cmd")).is_some_and(|c| TAKEN.contains(&c.as_str()))
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use crate::testkit::TestBed;

    #[test]
    fn one_way_to_write_each_combination() {
        for (typed, want) in [
            ("rcmd+down", Some("rcmd+down")),
            (" Shift + Command+ArrowDown", Some("shift+cmd+down")),
            ("option+Return", Some("alt+enter")),
            ("a+ctrl", Some("ctrl+a")),
            ("f9", Some("f9")),
            ("shift+F13", Some("shift+f13")),
            ("cmd+OpenBracket", Some("cmd+bracketleft")),
            ("a", None),       // typing would lose it
            ("shift+a", None), // so would capitals
            ("ctrl+a+b", None),
            ("cmd+rcmd+a", None),
            ("ctrl", None),
            ("ctrl+", None),
            ("hyper+a", None),
            ("alt+space", Some("alt+space")),
            ("ctrl+alt+e", Some("ctrl+alt+e")),
            #[cfg(target_os = "macos")]
            ("alt+e", None), // the accent key
            #[cfg(target_os = "macos")]
            ("shift+alt+slash", None),
            ("", None),
        ] {
            assert_eq!(canonical(typed).as_deref(), want, "{typed:?}");
        }
        for taken in TAKEN {
            assert_eq!(canonical(taken).as_deref(), Some(taken));
        }
        assert_eq!(shown("rcmd+down"), "Right Cmd + Down");
        assert_eq!(shown("ctrl+shift+f5"), "Ctrl + Shift + F5");
    }

    #[test]
    fn ctrl_is_the_command_key_of_other_systems() {
        for common in ["ctrl+s", "ctrl+z", "ctrl+shift+t", "ctrl+shift+z", "alt+f4", "alt+space"] {
            assert!(taken_off_mac(common), "{common}");
        }
        for free in ["ctrl+shift+a", "ctrl+alt+s", "ctrl+f9", "f9"] {
            assert!(!taken_off_mac(free), "{free}");
        }
        let clash = clash(&TestBed::new().core.config, Shortcut::Talk, "ctrl+s");
        assert_eq!(clash.is_some(), !cfg!(target_os = "macos"));
    }

    #[test]
    fn what_plasma_keeps_is_refused_on_linux_only() {
        let bed = TestBed::new();
        for combo in PLASMA {
            assert_eq!(canonical(combo).as_deref(), Some(combo));
            let clash = clash(&bed.core.config, Shortcut::Talk, combo);
            assert!(clash.is_some() || !cfg!(target_os = "linux"), "{combo}");
        }
    }

    #[test]
    fn a_clash_names_what_has_it() {
        let bed = TestBed::new();
        let config = &bed.core.config;
        let clash = |which, combo| clash(config, which, combo);
        assert_eq!(clash(Shortcut::Screen, "rcmd+down"), None, "its own default");
        assert!(clash(Shortcut::Talk, "rcmd+down").unwrap().ends_with("Draw on the screen and ask."));
        assert!(clash(Shortcut::Screen, "cmd+down").unwrap().contains("the system"));
        assert!(clash(Shortcut::Talk, "rcmd+c").unwrap().contains("the system"));
        assert_eq!(clash(Shortcut::Talk, "rcmd+up"), None);
        assert_eq!(clash(Shortcut::Talk, "shift+rcmd+up"), None);
        for common in ["cmd+f", "cmd+t", "rcmd+t", "cmd+n", "shift+cmd+down", "shift+cmd+z", "cmd+backquote"]
        {
            assert!(clash(Shortcut::Type, common).unwrap().contains("most apps"), "{common}");
        }
        config.set("window_shortcut", "Shift+Ctrl+A".into()).unwrap();
        assert!(clash(Shortcut::Type, "ctrl+shift+a").unwrap().contains("Show or hide Alfred"));
        assert_eq!(clash(Shortcut::Window, "ctrl+shift+a"), None);
        for s in Shortcut::ALL {
            assert!(s == Shortcut::Talk || !Config::is_secret(s.setting()), "{s:?} would leave the log");
        }
    }
}
