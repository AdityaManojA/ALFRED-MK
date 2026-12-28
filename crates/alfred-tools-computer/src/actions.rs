//! The action table, its aliases and the model-free matching of free text to an action.
use std::sync::LazyLock;

use alfred_core::platform::{Power, Toggle};
use alfred_core::text::close_matches;
use regex::Regex;

/// Percent per volume_up / brightness_up.
pub(crate) const STEP: i32 = 10;

/// One platform call.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Act {
    Hot(&'static [&'static str]),
    Press(&'static str),
    Open(&'static str),
    Mute(bool),
    Bright(i32),
    Power(Power),
    Toggle(Toggle),
    /// One of KWin's own shortcuts by name, for the window in front; needs no key press.
    Kwin(&'static str),
}
use Act::{Bright, Hot, Kwin, Mute, Open, Press};

/// (action, macOS call, call elsewhere). None means that system has no such shortcut.
pub(crate) type Row = (&'static str, Option<Act>, Option<Act>);

const fn both(name: &'static str, a: Act) -> Row {
    (name, Some(a), Some(a))
}
const fn pair(name: &'static str, mac: Act, other: Act) -> Row {
    (name, Some(mac), Some(other))
}

pub(crate) const TABLE: &[Row] = &[
    both("mute", Mute(true)),
    both("unmute", Mute(false)),
    both("brightness_up", Bright(STEP)),
    both("brightness_down", Bright(-STEP)),
    both("sleep_display", Act::Power(Power::SleepDisplay)),
    both("screen_off", Act::Power(Power::SleepDisplay)),
    both("lock_screen", Act::Power(Power::Lock)),
    both("restart", Act::Power(Power::Restart)),
    both("shutdown", Act::Power(Power::Shutdown)),
    both("toggle_wifi", Act::Toggle(Toggle::Wifi)),
    both("dark_mode", Act::Toggle(Toggle::DarkMode)),
    both("pause_video", Press("space")),
    both("play_pause", Press("space")),
    pair("close_app", Hot(&["mod", "q"]), Hot(&["alt", "f4"])),
    both("close_window", Hot(&["mod", "w"])),
    pair("full_screen", Hot(&["ctrl", "command", "f"]), Press("f11")),
    pair("fullscreen", Hot(&["ctrl", "command", "f"]), Press("f11")),
    pair("minimize", Hot(&["mod", "m"]), Hot(&["win", "down"])),
    pair("maximize", Hot(&["ctrl", "command", "f"]), Hot(&["win", "up"])),
    ("snap_left", None, Some(Hot(&["win", "left"]))),
    ("snap_right", None, Some(Hot(&["win", "right"]))),
    pair("switch_window", Hot(&["mod", "tab"]), Hot(&["alt", "tab"])),
    pair("show_desktop", Hot(&["fn", "f11"]), Hot(&["win", "d"])),
    pair("task_manager", Open("Activity Monitor"), Hot(&["ctrl", "shift", "esc"])),
    both("focus_search", Hot(&["mod", "l"])),
    both("refresh_page", Hot(&["mod", "r"])),
    both("reload", Hot(&["mod", "r"])),
    both("close_tab", Hot(&["mod", "w"])),
    both("new_tab", Hot(&["mod", "t"])),
    both("reopen_tab", Hot(&["mod", "shift", "t"])),
    both("reopen_closed_tab", Hot(&["mod", "shift", "t"])),
    both("next_tab", Hot(&["ctrl", "tab"])),
    both("prev_tab", Hot(&["ctrl", "shift", "tab"])),
    // cmd+[ and cmd+]: cmd+arrow would move the caret inside a text field
    pair("go_back", Hot(&["mod", "["]), Hot(&["alt", "left"])),
    pair("go_forward", Hot(&["mod", "]"]), Hot(&["alt", "right"])),
    both("zoom_in", Hot(&["mod", "="])),
    both("zoom_out", Hot(&["mod", "-"])),
    both("zoom_reset", Hot(&["mod", "0"])),
    both("find_on_page", Hot(&["mod", "f"])),
    pair("scroll_top", Hot(&["mod", "up"]), Hot(&["ctrl", "home"])),
    pair("scroll_bottom", Hot(&["mod", "down"]), Hot(&["ctrl", "end"])),
    both("page_up", Press("pageup")),
    both("page_down", Press("pagedown")),
    both("copy", Hot(&["mod", "c"])),
    both("paste", Hot(&["mod", "v"])),
    both("cut", Hot(&["mod", "x"])),
    both("undo", Hot(&["mod", "z"])),
    pair("redo", Hot(&["mod", "shift", "z"]), Hot(&["ctrl", "y"])),
    both("select_all", Hot(&["mod", "a"])),
    both("save", Hot(&["mod", "s"])),
    both("enter", Press("enter")),
    both("escape", Press("escape")),
    pair("screenshot", Hot(&["mod", "shift", "3"]), Hot(&["win", "printscreen"])),
    pair("open_settings", Open("System Settings"), Hot(&["win", "i"])),
    pair("open_run", Hot(&["mod", "space"]), Hot(&["win", "r"])),
];

/// What differs on Plasma, where the Windows keys do something else.
pub(crate) const PLASMA: &[(&str, Act)] = &[
    ("close_app", Kwin("Window Close")),
    ("close_window", Kwin("Window Close")),
    ("full_screen", Kwin("Window Fullscreen")),
    ("fullscreen", Kwin("Window Fullscreen")),
    ("minimize", Kwin("Window Minimize")),
    ("maximize", Kwin("Window Maximize")),
    ("snap_left", Kwin("Window Quick Tile Left")),
    ("snap_right", Kwin("Window Quick Tile Right")),
    ("switch_window", Kwin("Walk Through Windows")),
    ("show_desktop", Kwin("Show Desktop")),
    ("task_manager", Open("plasma-systemmonitor")),
    ("redo", Hot(&["ctrl", "shift", "z"])),
    ("open_settings", Open("systemsettings")),
    ("open_run", Open("krunner")),
];

/// Mic actions: Some(muted), or None to toggle.
pub(crate) const MIC: &[(&str, Option<bool>)] = &[
    ("mute_mic", Some(true)),
    ("mute_microphone", Some(true)),
    ("mute_me", Some(true)),
    ("unmute_mic", Some(false)),
    ("toggle_mic", None),
];

const HANDLED: &[&str] = &[
    "lite_mode",
    "volume_up",
    "volume_down",
    "volume_set",
    "scroll_up",
    "scroll_down",
    "press_key",
    "type_text",
    "file_explorer",
];

/// Every action name, sorted.
static KNOWN: LazyLock<Vec<&str>> = LazyLock::new(|| {
    let mut all: Vec<&str> =
        TABLE.iter().map(|r| r.0).chain(MIC.iter().map(|m| m.0)).chain(HANDLED.iter().copied()).collect();
    all.sort_unstable();
    all
});

/// Order matters: the first action with a matching phrase wins.
const ALIASES: &[(&str, &[&str])] = &[
    ("reopen_tab", &["reopen tab", "reopen closed tab", "undo close tab"]),
    ("close_tab", &["close tab", "close this tab", "shut this tab", "kill tab", "close active tab"]),
    ("new_tab", &["open a tab", "open new tab"]),
    ("volume_up", &["louder", "raise volume", "turn it up", "increase volume"]),
    ("volume_down", &["quieter", "lower volume", "turn it down", "decrease volume"]),
    (
        "mute_mic",
        &[
            "mute my mic",
            "mute mic",
            "mute microphone",
            "mute myself",
            "mute me",
            "silence mic",
            "stop listening",
        ],
    ),
    (
        "unmute_mic",
        &[
            "unmute my mic",
            "unmute mic",
            "unmute microphone",
            "unmute myself",
            "unmute me",
            "start listening",
        ],
    ),
    ("toggle_mic", &["toggle mic", "toggle microphone"]),
    // after the mic entries, or "silence mic" would mute the speakers
    ("mute", &["silence", "sound off", "no sound"]),
    ("unmute", &["sound on", "sound back on"]),
    ("brightness_up", &["brighter", "raise brightness", "increase brightness"]),
    ("brightness_down", &["dimmer", "dim", "lower brightness", "decrease brightness"]),
    ("close_window", &["close this", "close it"]),
    ("full_screen", &["fullscreen", "maximise screen"]),
    ("show_desktop", &["minimise everything", "go to desktop"]),
    ("lock_screen", &["lock", "lock the pc", "lock computer"]),
    ("sleep_display", &["screen off", "turn off the screen", "display off"]),
    ("dark_mode", &["night mode", "light mode", "toggle theme"]),
    ("toggle_wifi", &["wifi", "wi-fi", "internet off", "internet on"]),
    ("task_manager", &["processes", "task list"]),
    ("screenshot", &["capture screen", "take a screenshot", "snip"]),
    ("refresh_page", &["refresh", "reload page"]),
    ("shutdown", &["power off", "turn off the computer", "switch off the pc"]),
    ("restart", &["reboot", "restart the pc"]),
];

static VOLUME_WORD: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\b(volume|sound|sesi?|lautst\w+|громкость)\b").ok());
static NUMBER: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new("[0-9]{1,3}").ok());
const FOCUS_WORDS: &[&str] = &["tab", "on this", "stay on", "keep me in", "this app", "on app"];

pub(crate) fn normalise(text: &str) -> String {
    text.trim().to_lowercase().replace(['-', ' '], "_")
}

/// `phrase` in `text` with no word character on either side.
fn has_phrase(text: &str, phrase: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(phrase).any(|(i, _)| {
        !text[..i].chars().next_back().is_some_and(word)
            && !text[i + phrase.len()..].chars().next().is_some_and(word)
    })
}

/// Resolves free text to an action without a model call: (name or "", value for volume_set).
pub(crate) fn detect(description: &str) -> (&'static str, Option<u32>) {
    let norm = normalise(description);
    let none = ("", None);
    if norm.is_empty() {
        return none;
    }
    if let Some(k) = KNOWN.iter().find(|k| **k == norm) {
        return (k, None);
    }
    let low = norm.replace('_', " ");
    if VOLUME_WORD.as_ref().is_some_and(|r| r.is_match(&low))
        && let Some(n) =
            NUMBER.as_ref().and_then(|r| r.find(&low)).and_then(|m| m.as_str().parse::<u32>().ok())
    {
        return ("volume_set", Some(n.min(100)));
    }
    // "lock on this tab" is a focus-mode request; it must never lock the screen
    if FOCUS_WORDS.iter().any(|w| low.contains(w)) && ["lock", "stay", "keep"].iter().any(|w| low.contains(w))
    {
        return none;
    }
    for (action, phrases) in ALIASES {
        if *action == "close_window" && low.contains("tab") {
            continue;
        }
        if phrases.iter().any(|p| has_phrase(&low, &normalise(p).replace('_', " "))) {
            return (action, None);
        }
    }
    if let Some(m) = close_matches(&norm, &KNOWN, 1, 0.72).first() {
        return (m, None);
    }
    let mut longest = KNOWN.clone();
    longest.sort_by_key(|a| std::cmp::Reverse(a.len()));
    let long = norm.chars().count() > 4;
    match longest.into_iter().find(|a| long && a.len() > 4 && (norm.contains(a) || a.contains(&norm))) {
        Some(a) => (a, None),
        None => none,
    }
}

pub(crate) fn suggest(description: &str) -> String {
    let mut near = close_matches(&normalise(description), &KNOWN, 5, 0.3);
    if near.is_empty() {
        near = KNOWN.iter().take(12).copied().collect();
    }
    format!(
        "I could not match '{description}' to a computer action. Call computer_settings again with an exact action from: {}.",
        near.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collisions_and_phrases() {
        let name = |s| detect(s).0;
        assert_ne!(name("close 2 processes"), "volume_set");
        assert_eq!(detect("sesi 30 yap"), ("volume_set", Some(30)));
        for p in ["close tab", "close this tab", "shut this tab", "kill tab", "close active tab"] {
            assert_eq!(name(p), "close_tab", "{p}");
        }
        assert_eq!(name("unmute my mic"), "unmute_mic");
        assert!(["fullscreen", "full_screen"].contains(&name("fullscren")));
        assert_eq!(name("toggle wi-fi"), "toggle_wifi");
        assert_eq!(name("lock"), "lock_screen");
        assert_eq!(name("lock the pc"), "lock_screen");
        assert_eq!(name(""), "");
        for p in [
            "lock on this tab",
            "lock this tab",
            "keep me in this tab",
            "this is the tab",
            "stay on this tab",
            "lock this app",
            "okay I'm gonna need you to keep me in this tab",
        ] {
            assert_ne!(name(p), "lock_screen", "{p}");
        }
    }

    #[test]
    fn every_alias_resolves_to_a_known_action() {
        for (action, phrases) in ALIASES {
            assert!(KNOWN.contains(action), "{action}");
            for p in *phrases {
                // some phrases are action names themselves, with the same platform call
                let got = detect(p).0;
                let same = || {
                    let act = |n: &str| {
                        let row = TABLE.iter().find(|r| r.0 == n).map(|r| format!("{:?}", (r.1, r.2)));
                        row.or_else(|| MIC.iter().find(|m| m.0 == n).map(|m| format!("{:?}", m.1)))
                    };
                    act(got).is_some() && act(got) == act(action)
                };
                assert!(got == *action || same(), "{p}: {got}");
            }
        }
    }
}
