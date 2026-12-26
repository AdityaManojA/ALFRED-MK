//! Key names as the tools say them, to Windows virtual-key codes and X keysyms.
use alfred_core::{AlfredError, Res};

#[rustfmt::skip]
const NAMED: &[(&str, u8, &str)] = &[
    ("mod", 0x11, "ctrl"), ("ctrl", 0x11, "ctrl"), ("control", 0x11, "ctrl"),
    ("shift", 0x10, "shift"), ("alt", 0x12, "alt"), ("option", 0x12, "alt"),
    ("win", 0x5B, "super"), ("cmd", 0x5B, "super"), ("command", 0x5B, "super"), ("super", 0x5B, "super"),
    ("enter", 0x0D, "Return"), ("return", 0x0D, "Return"), ("tab", 0x09, "Tab"),
    ("space", 0x20, "space"), ("esc", 0x1B, "Escape"), ("escape", 0x1B, "Escape"),
    ("backspace", 0x08, "BackSpace"), ("delete", 0x2E, "Delete"), ("del", 0x2E, "Delete"),
    ("insert", 0x2D, "Insert"), ("home", 0x24, "Home"), ("end", 0x23, "End"),
    ("pageup", 0x21, "Prior"), ("pagedown", 0x22, "Next"),
    ("left", 0x25, "Left"), ("up", 0x26, "Up"), ("right", 0x27, "Right"), ("down", 0x28, "Down"),
    // pyautogui's other spellings
    ("winleft", 0x5B, "super"), ("ctrlleft", 0x11, "ctrl"), ("shiftleft", 0x10, "shift"), ("altleft", 0x12, "alt"),
    ("pgup", 0x21, "Prior"), ("pgdn", 0x22, "Next"), ("capslock", 0x14, "Caps_Lock"), ("apps", 0x5D, "Menu"),
    ("printscreen", 0x2C, "Print"), ("prtsc", 0x2C, "Print"), ("prtscr", 0x2C, "Print"),
    ("volumemute", 0xAD, "XF86AudioMute"), ("volumedown", 0xAE, "XF86AudioLowerVolume"),
    ("volumeup", 0xAF, "XF86AudioRaiseVolume"), ("nexttrack", 0xB0, "XF86AudioNext"),
    ("prevtrack", 0xB1, "XF86AudioPrev"), ("playpause", 0xB3, "XF86AudioPlay"),
    (";", 0xBA, "semicolon"), ("=", 0xBB, "equal"), ("+", 0xBB, "plus"), (",", 0xBC, "comma"),
    ("-", 0xBD, "minus"), (".", 0xBE, "period"), ("/", 0xBF, "slash"), ("`", 0xC0, "grave"),
    ("[", 0xDB, "bracketleft"), ("\\", 0xDC, "backslash"), ("]", 0xDD, "bracketright"),
    ("'", 0xDE, "apostrophe"),
];

/// (virtual-key code, keysym)
pub fn key(name: &str) -> Res<(u8, String)> {
    let low = name.to_lowercase();
    if let Some((_, vk, sym)) = NAMED.iter().find(|(n, ..)| *n == low) {
        return Ok((*vk, (*sym).to_owned()));
    }
    if let &[c] = low.as_bytes()
        && c.is_ascii_alphanumeric()
    {
        return Ok((c.to_ascii_uppercase(), low));
    }
    match low.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()) {
        Some(n @ 1..=24) => Ok((0x6F + n, format!("F{n}"))),
        _ => Err(AlfredError::user(format!("I do not know the key {name}."))),
    }
}
