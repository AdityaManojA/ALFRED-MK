//! computer_settings.
use std::sync::Arc;

use alfred_core::bus::{Event, State};
use alfred_core::platform::Platform;
use alfred_core::proc::Cmd;
use alfred_core::tool::string;
use alfred_core::{AlfredError, Args, Registry, Res, Tool, ToolCtx, bail};

use crate::actions::{Act, MIC, PLASMA, STEP, TABLE, detect, suggest};
use crate::{control, no_question_open, windows};

const DESCRIPTION: &str = "One computer control command. 'Mute', 'mute me' = mute_mic; 'mute the sound' = \
    mute. restart, shutdown and toggle_wifi only put a confirmation on screen. Volume, brightness and dark \
    mode can be reversed with undo.";
const ACTION: &str = "volume_up | volume_down | volume_set | mute | unmute | mute_mic | unmute_mic | toggle_mic | \
    brightness_up | brightness_down | sleep_display | pause_video | close_app | close_window | full_screen | \
    minimize | maximize | snap_left | snap_right | switch_window | show_desktop | task_manager | \
    focus_search | refresh_page | close_tab | new_tab | next_tab | prev_tab | go_back | go_forward \
    | zoom_in | zoom_out | zoom_reset | find_on_page | scroll_up | scroll_down | scroll_top | \
    scroll_bottom | page_up | page_down | copy | paste | cut | undo | redo | select_all | save | \
    enter | escape | press_key | type_text | screenshot | lock_screen | open_settings | \
    file_explorer | open_run | dark_mode | toggle_wifi | restart | shutdown | \
    lite_mode (your own saving mode: fewer and lighter model calls; value on or off)";

pub(crate) fn register(reg: &mut Registry) {
    reg.add(
        Tool::new("computer_settings", DESCRIPTION, |args: &Args, ctx: &ToolCtx| {
            let plasma = || std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.contains("KDE"));
            let keys = match ctx.platform.name() {
                "mac" | "fake" => Keys::Mac, // the fake platform behaves like a Mac
                "linux" if plasma() => Keys::Plasma,
                _ => Keys::Other,
            };
            run(args, ctx, keys)
        })
        .param("action", string(ACTION))
        .param("description", string("Only when no action name above fits."))
        .param("value", string("Volume level 0-100, text to type, key name or scroll steps."))
        .repeat(5),
    );
}

/// Which column of the action table holds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Keys {
    Mac,
    Plasma,
    Other,
}

fn table_act(action: &str, keys: Keys) -> Option<Act> {
    if keys == Keys::Plasma
        && let Some((_, act)) = PLASMA.iter().find(|r| r.0 == action)
    {
        return Some(*act);
    }
    TABLE.iter().find(|r| r.0 == action).and_then(|r| if keys == Keys::Mac { r.1 } else { r.2 })
}

fn kwin(ctx: &ToolCtx, shortcut: &str) -> Res<()> {
    let argv = [
        "dbus-send",
        "--session",
        "--print-reply",
        "--dest=org.kde.kglobalaccel",
        "/component/kwin",
        "org.kde.kglobalaccel.Component.invokeShortcut",
        &format!("string:{shortcut}"),
    ];
    if !ctx.core.proc.run(&Cmd::new(argv).timeout(5.0)).ok() {
        bail!("The desktop did not take that command.");
    }
    Ok(())
}

/// Makes the platform call of one table entry. Some(new state) for a toggle.
fn call(ctx: &ToolCtx, action: &str, keys: Keys) -> Res<Option<bool>> {
    let p = ctx.platform.as_ref();
    let Some(act) = table_act(action, keys) else {
        return Err(AlfredError::unsupported());
    };
    match act {
        Act::Hot(keys) => p.hotkey(keys),
        Act::Press(key) => p.press(key),
        Act::Open(app) => p.open_app(app).map(drop),
        Act::Mute(m) => p.set_output_muted(m),
        Act::Bright(d) => p.brightness(d),
        Act::Power(a) => p.power(a),
        Act::Kwin(shortcut) => kwin(ctx, shortcut),
        Act::Toggle(t) => return p.toggle(t).map(Some),
    }
    .map(|()| None)
}

/// On or off, when the words say one of them and not the other.
fn switch(text: &str) -> Option<bool> {
    const ON: &[&str] = &["on", "true", "yes", "1", "enable", "enabled", "activate", "start"];
    const OFF: &[&str] = &[
        "off",
        "false",
        "no",
        "0",
        "disable",
        "disabled",
        "deactivate",
        "stop",
        "exit",
        "end",
        "not",
        "don",
    ];
    let text = text.to_lowercase();
    let has = |list: &[&str]| text.split(|c: char| !c.is_alphanumeric()).any(|w| list.contains(&w));
    let (on, off) = (has(ON), has(OFF));
    (on != off).then_some(on)
}

/// An undo entry: runs `back`, says `said`, or says why it failed.
fn push_undo(
    ctx: &ToolCtx,
    label: String,
    said: String,
    back: impl FnOnce(&dyn Platform) -> Res<()> + Send + 'static,
) {
    let p: Arc<dyn Platform> = ctx.platform.clone();
    ctx.core.store.push_undo(&label, Box::new(move || back(p.as_ref()).map_or_else(|e| e.say, |()| said)));
}

fn set_volume(ctx: &ToolCtx, target: i64) -> Res<String> {
    let target = target.clamp(0, 100) as u8;
    let before = ctx.platform.get_volume();
    ctx.platform.set_volume(target)?;
    if let Some(before) = before.filter(|b| *b != target) {
        push_undo(
            ctx,
            format!("volume {before}% to {target}%"),
            format!("Volume back to {before}%."),
            move |p| p.set_volume(before),
        );
    }
    Ok(format!("Volume set to {target}%."))
}

fn mic(ctx: &ToolCtx, want: Option<bool>) -> String {
    let muted = want.unwrap_or_else(|| ctx.services.session.get().is_none_or(|s| s.state() != State::Muted));
    ctx.core.bus.publish(Event::SetMuted { muted });
    if muted { "Microphone muted.".into() } else { "Microphone unmuted.".into() }
}

/// (title, detail, extra detail on Windows, done sentence)
fn gated(action: &str) -> Option<(&'static str, &'static str, &'static str, &'static str)> {
    const LOST: &str = "Anything unsaved will be lost.";
    match action {
        "restart" => Some((
            "Restart this computer",
            LOST,
            " The computer restarts in 10 seconds.",
            "Restarting the computer.",
        )),
        "shutdown" => Some((
            "Shut this computer down",
            LOST,
            " The computer powers off in 10 seconds.",
            "Shutting the computer down.",
        )),
        "toggle_wifi" => Some((
            "Switch WiFi off or on",
            "If this switches WiFi off, Alfred loses its connection and cannot switch it back on by voice.",
            "",
            "",
        )),
        _ => None,
    }
}

pub(crate) fn run(args: &Args, ctx: &ToolCtx, keys: Keys) -> Res<String> {
    let (asked_action, asked_text) = (args.str("action"), args.str("description"));
    let asked = if asked_action.is_empty() { &asked_text } else { &asked_action };
    let mut found = detect(&asked_action);
    if found.0.is_empty() {
        found = detect(&asked_text);
    }
    let (action, number) = found;
    if action.is_empty() {
        return Ok(if asked.is_empty() {
            "Tell me which computer action you want.".into()
        } else {
            suggest(asked)
        });
    }
    let mut args = args.clone();
    if let Some(n) = number.filter(|_| args.str("value").is_empty()) {
        args.0.insert("value".into(), n.into());
    }
    let p = ctx.platform.as_ref();
    let value = args.str("value");

    if let Some((title, detail, on_windows, done)) = gated(action) {
        let extra = if p.name() == "windows" { on_windows } else { "" };
        let later = ctx.clone();
        return Ok(ctx.confirm(action, title, &format!("{detail}{extra}"), move || {
            let state = call(&later, action, keys)?;
            Ok(match state {
                Some(on) if done.is_empty() => format!("WiFi is now {}.", on_off(on)),
                _ => done.into(),
            })
        }));
    }
    if let Some((_, want)) = MIC.iter().find(|m| m.0 == action) {
        return Ok(mic(ctx, *want));
    }
    match action {
        "lite_mode" => {
            // the action may say it too ("lite_mode_off"); the description only when nothing else does
            let said = switch(&format!("{value} {asked_action}")).or_else(|| switch(&asked_text));
            let Some(on) = said else {
                return Ok("Nothing changed. Should lite mode be on or off? Say it in value.".into());
            };
            ctx.core.config.set("lite_mode", on.into())?;
            return Ok(format!("Lite mode is {}. It is also in Settings, Models.", on_off(on)));
        }
        "volume_set" => {
            if value.is_empty() {
                return Ok("Tell me the volume level, from 0 to 100.".into());
            }
            return set_volume(ctx, args.int("value", 0)?);
        }
        "volume_up" | "volume_down" => {
            let Some(now) = p.get_volume() else { bail!("I could not read the current volume.") };
            let step = match args.int("value", i64::from(STEP))?.saturating_abs().min(100) {
                0 => i64::from(STEP),
                s => s,
            };
            let step = if action == "volume_up" { step } else { -step };
            return set_volume(ctx, i64::from(now) + step);
        }
        "scroll_up" | "scroll_down" => {
            let steps = args.int("value", 5)?.saturating_abs().clamp(1, 50) as i32;
            let up = action == "scroll_up";
            alfred_core::marks::let_through(&ctx.core); // the wheel turns where the pointer is
            p.scroll(if up { steps } else { -steps }, false)?;
            return Ok(if up { "Scrolled up.".into() } else { "Scrolled down.".into() });
        }
        "press_key" => {
            let key = if value.is_empty() { args.str("key") } else { value };
            if key.is_empty() {
                return Ok("No key specified.".into());
            }
            no_question_open(ctx)?;
            p.press(&key.to_lowercase())?;
            return Ok(format!("Pressed {key}."));
        }
        "type_text" => {
            let text = if value.is_empty() { args.str("text") } else { value };
            if text.is_empty() {
                return Ok("No text provided to type.".into());
            }
            no_question_open(ctx)?;
            p.paste_text(&text)?;
            if args.bool("press_enter", false) {
                no_question_open(ctx)?; // one may have opened while pasting
                p.press("enter")?;
            }
            return Ok(format!("Typed {} characters.", text.chars().count()));
        }
        "file_explorer" => {
            p.open_path(&ctx.core.paths.user_home().to_string_lossy())?;
            return Ok("Opened the home folder.".into());
        }
        "screenshot" if keys == Keys::Plasma => return control::screenshot(ctx, ""),
        _ => {}
    }
    let place = match action {
        "snap_left" => "left",
        "snap_right" => "right",
        "minimize" | "maximize" => action,
        _ => "",
    };
    // KWin snaps beside the panel itself, but its maximize shortcut would restore a maximized window
    let own = keys == Keys::Plasma && action.starts_with("snap_");
    if !place.is_empty() && !own && p.can_move_windows() {
        return windows::place(ctx, place, "", 0, 0);
    }

    if matches!(table_act(action, keys), Some(Act::Hot(_) | Act::Press(_) | Act::Kwin(_))) {
        no_question_open(ctx)?;
    }
    let state = call(ctx, action, keys)?;
    match action {
        "mute" | "unmute" => {
            let back = action == "unmute";
            let said = if back { "Sound muted again." } else { "Sound back on." };
            push_undo(ctx, format!("sound {action}d"), said.into(), move |p| p.set_output_muted(back));
        }
        "brightness_up" | "brightness_down" => {
            // the platform cannot read brightness, so undo steps back by the same amount
            let delta = if action == "brightness_up" { -STEP } else { STEP };
            push_undo(ctx, format!("brightness ({action})"), "Brightness stepped back.".into(), move |p| {
                p.brightness(delta)
            });
        }
        "dark_mode" => {
            let now = on_off(state == Some(true));
            push_undo(ctx, format!("dark mode {now}"), "Theme switched back.".into(), |p| {
                p.toggle(alfred_core::platform::Toggle::DarkMode).map(drop)
            });
            return Ok(format!("Dark mode is now {now}."));
        }
        _ => {}
    }
    Ok(format!("Done: {}.", action.replace('_', " ")))
}

fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::bus::EventKind;
    use alfred_core::json;
    use alfred_core::platform::WindowInfo;
    use alfred_core::testkit::TestBed;

    fn bed() -> TestBed {
        TestBed::with(register)
    }
    fn say(bed: &TestBed, args: alfred_core::Value) -> String {
        bed.call("computer_settings", args)
    }

    #[test]
    fn every_declared_action_reaches_the_platform_in_both_columns() {
        for action in ACTION.split('|').map(str::trim) {
            if action.starts_with("lite_mode") {
                continue; // a setting, with a test of its own
            }
            if gated(action).is_some() || MIC.iter().any(|m| m.0 == action) {
                continue;
            }
            for keys in [Keys::Mac, Keys::Other, Keys::Plasma] {
                if keys == Keys::Plasma && action == "screenshot" {
                    continue; // Vision takes it
                }
                let bed = bed();
                bed.proc.on(&["dbus-send"], "");
                bed.platform.windows.lock().push(WindowInfo {
                    id: "7:0".into(),
                    app: "Finder".into(),
                    title: "Desktop".into(),
                    ..Default::default()
                });
                let value = match action {
                    "volume_set" => "30",
                    "press_key" => "f5",
                    "type_text" => "hello",
                    _ => "",
                };
                let out = run(&Args::from_value(json!({"action": action, "value": value})), &bed.ctx(), keys);
                assert!(out.is_ok(), "{action} {keys:?}: {out:?}");
                let did = bed.platform.called().len() + bed.proc.argvs().len();
                assert!(did > 0, "{action} {keys:?}");
            }
        }
    }

    #[test]
    fn columns_differ() {
        for (keys, want) in [(Keys::Mac, "hotkey mod+["), (Keys::Other, "hotkey alt+left")] {
            let bed = bed();
            run(&Args::from_value(json!({"action": "go_back"})), &bed.ctx(), keys).unwrap();
            assert_eq!(bed.platform.called(), [want]);
        }
        let bed = bed();
        say(&bed, json!({"action": "reopen_closed_tab"}));
        assert_eq!(bed.platform.called(), ["hotkey mod+shift+t"]);
    }

    #[test]
    fn plasma_moves_windows_by_name_without_a_key() {
        let bed = bed();
        let ask = |action: &str| run(&Args::from_value(json!({"action": action})), &bed.ctx(), Keys::Plasma);
        bed.proc.on(&["dbus-send"], "");
        assert_eq!(ask("snap_right").unwrap(), "Done: snap right.");
        let argv = bed.proc.argvs().pop().unwrap();
        assert_eq!(argv.last().unwrap(), "string:Window Quick Tile Right");
        ask("open_settings").unwrap();
        ask("redo").unwrap();
        assert_eq!(bed.platform.called(), ["open_app systemsettings", "hotkey ctrl+shift+z"]);
        bed.proc.on_result(&["dbus-send"], 1, "", "ServiceUnknown");
        assert!(ask("snap_left").is_err());
        bed.core.config.set("look_only", true.into()).unwrap();
        assert!(ask("close_window").is_err());
        assert_eq!(bed.proc.argvs().len(), 2);
    }

    #[test]
    fn plasma_maximizes_without_the_shortcut_that_toggles() {
        let bed = bed();
        let (app, title) = bed.platform.front.lock().clone();
        bed.platform.windows.lock().push(WindowInfo { id: "7:0".into(), app, title, x: 0, y: 0, w: 9, h: 9 });
        run(&Args::from_value(json!({"action": "maximize"})), &bed.ctx(), Keys::Plasma).unwrap();
        assert_eq!(bed.platform.called(), ["window_state 7:0 Maximize"]);
        assert!(bed.proc.argvs().is_empty());
    }

    #[test]
    fn gated_actions_wait_for_the_click() {
        for (action, call, said) in [
            ("restart", "power Restart", "Restarting the computer."),
            ("shutdown", "power Shutdown", "Shutting the computer down."),
            ("toggle_wifi", "toggle Wifi", "WiFi is now on."),
        ] {
            let bed = bed();
            assert!(say(&bed, json!({"action": action})).starts_with("[CONFIRMATION_PENDING]"));
            assert!(bed.platform.called().is_empty());
            assert_eq!(bed.answer(true), said);
            assert_eq!(bed.platform.called(), [call]);
            assert!(!format!("{:?}", bed.seen(EventKind::ConfirmRequested)).contains("10 seconds"));
        }
        let bed = bed();
        say(&bed, json!({"action": "shutdown"}));
        bed.answer(false);
        assert!(bed.platform.called().is_empty());
    }

    #[test]
    fn an_open_confirmation_blocks_keys_but_not_volume() {
        let bed = bed();
        say(&bed, json!({"action": "shutdown"}));
        for action in ["press_key", "type_text", "enter", "pause_video", "next_tab", "paste"] {
            let out = say(&bed, json!({"action": action, "value": "space", "press_enter": true}));
            assert!(out.contains("answer that one first"), "{action}: {out}");
        }
        assert!(bed.platform.called().is_empty());
        say(&bed, json!({"action": "volume_set", "value": "30"}));
        assert_eq!(bed.platform.called(), ["set_volume 30"]);
        bed.answer(false);
        assert_eq!(say(&bed, json!({"action": "enter"})), "Done: enter.");
    }

    #[test]
    fn mute_and_unmute_differ_and_undo() {
        let bed = bed();
        say(&bed, json!({"action": "mute"}));
        say(&bed, json!({"action": "unmute"}));
        assert_eq!(bed.core.store.undo(), "Sound muted again.");
        assert_eq!(
            bed.platform.called(),
            ["set_output_muted true", "set_output_muted false", "set_output_muted true"]
        );
    }

    #[test]
    fn mic_mute_goes_through_the_app() {
        let bed = bed();
        assert_eq!(say(&bed, json!({"action": "mute_mic"})), "Microphone muted.");
        assert_eq!(say(&bed, json!({"description": "unmute my mic"})), "Microphone unmuted.");
        assert_eq!(say(&bed, json!({"action": "toggle_mic"})), "Microphone muted.");
        let seen: Vec<bool> = bed
            .seen(EventKind::SetMuted)
            .into_iter()
            .filter_map(|e| if let Event::SetMuted { muted } = e { Some(muted) } else { None })
            .collect();
        assert_eq!(seen, [true, false, true]);
        assert!(bed.platform.called().is_empty());
    }

    #[test]
    fn volume_is_absolute_stepped_clamped_and_undoable() {
        let bed = bed();
        assert_eq!(say(&bed, json!({"action": "volume_set", "value": "30"})), "Volume set to 30%.");
        assert_eq!(bed.core.store.undo(), "Volume back to 50%.");
        *bed.platform.volume.lock() = Some(95);
        assert_eq!(say(&bed, json!({"action": "volume_up"})), "Volume set to 100%.");
        say(&bed, json!({"action": "volume_down"}));
        say(&bed, json!({"description": "set volume to 30"}));
        assert_eq!(
            bed.platform.called(),
            ["set_volume 30", "set_volume 50", "set_volume 100", "set_volume 90", "set_volume 30"]
        );
    }

    #[test]
    fn brightness_and_dark_mode_push_undo() {
        let bed = bed();
        say(&bed, json!({"action": "brightness_up"}));
        assert_eq!(bed.core.store.undo(), "Brightness stepped back.");
        assert_eq!(say(&bed, json!({"action": "dark_mode"})), "Dark mode is now on.");
        assert_eq!(bed.core.store.undo(), "Theme switched back.");
        assert_eq!(
            bed.platform.called(),
            ["brightness 10", "brightness -10", "toggle DarkMode", "toggle DarkMode"]
        );
    }

    #[test]
    fn lite_mode_is_a_setting_of_alfreds_own() {
        let bed = bed();
        for (args, want) in [
            (json!({"action": "lite_mode", "value": "On"}), Some(true)),
            (json!({"action": "lite_mode", "value": true}), Some(true)),
            (json!({"action": "lite_mode_on"}), Some(true)),
            (json!({"description": "turn on lite mode"}), Some(true)),
            (json!({"action": "lite_mode", "value": "Off"}), Some(false)),
            (json!({"action": "lite_mode", "value": false}), Some(false)),
            (json!({"action": "lite_mode", "value": "disable"}), Some(false)),
            (json!({"action": "lite_mode", "value": "turn off"}), Some(false)),
            (json!({"action": "lite_mode_off"}), Some(false)),
            (json!({"action": "turn_off_lite_mode"}), Some(false)),
            (json!({"action": "lite_mode", "description": "turn off lite mode"}), Some(false)),
            (json!({"description": "turn off lite mode"}), Some(false)),
            (json!({"description": "disable lite mode"}), Some(false)),
            (json!({"action": "lite_mode"}), None),
            (json!({"action": "lite_mode", "value": "maybe"}), None),
            (json!({"description": "don't turn on lite mode"}), None),
        ] {
            for before in [true, false] {
                bed.core.config.set("lite_mode", before.into()).unwrap();
                let said = say(&bed, args.clone());
                assert_eq!(bed.core.config.lite(), want.unwrap_or(before), "{args}: {said}");
                assert_eq!(said.starts_with("Nothing changed"), want.is_none(), "{args}: {said}");
            }
        }
        assert!(bed.platform.called().is_empty());
        say(&bed, json!({"description": "light mode"}));
        assert_eq!(bed.platform.called(), ["toggle DarkMode"]);
    }

    #[test]
    fn near_miss_nothing_asked_and_typing() {
        let bed = bed();
        let out = say(&bed, json!({"action": "zoomify"}));
        assert_eq!(out, suggest("zoomify"));
        assert!(out.contains("zoom_in"));
        assert_eq!(say(&bed, json!({})), "Tell me which computer action you want.");
        assert!(bed.platform.called().is_empty());
        let typed = say(&bed, json!({"action": "type_text", "value": "héllo ✓", "press_enter": "true"}));
        assert_eq!(typed, "Typed 7 characters.");
        assert_eq!(bed.platform.called(), ["paste_text héllo ✓", "press enter"]);
    }

    #[test]
    fn platform_errors_are_spoken_as_they_are() {
        let bed = bed();
        *bed.platform.fail.lock() = Some(AlfredError::unsupported());
        let out = say(&bed, json!({"action": "volume_set", "value": "20"}));
        assert_eq!(out, "That is not supported on this system.");
        assert_eq!(bed.core.store.undo(), "Nothing to undo.");
        let out = run(&Args::from_value(json!({"action": "snap_left"})), &bed.ctx(), Keys::Mac);
        assert!(out.is_err());
    }
}
