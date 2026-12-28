//! window_manager.
use std::collections::BTreeSet;

use alfred_core::platform::{WinState, WindowInfo};
use alfred_core::tool::{integer, string};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, bail};

use crate::actions::normalise;

const DESCRIPTION: &str = "Snap, resize, maximise, minimise, restore, centre or tile open windows. \
    With no window given it acts on the focused window.";
const NO_WINDOWS: &str = "Moving windows is not available on this system.";

pub(crate) fn register(reg: &mut Registry) {
    reg.add(
        Tool::new("window_manager", DESCRIPTION, manage)
            .param(
                "action",
                string("list | snap_left | snap_right | snap_top | snap_bottom | top_left | top_right | bottom_left | bottom_right | fullscreen | minimise | restore | tile | centre | resize"),
            )
            .param("window", string("Partial window title or app name. Omit to act on the focused window."))
            .param("second_window", string("Second window title for the tile action."))
            .param("width", integer("Target width in pixels, for resize or centre."))
            .param("height", integer("Target height in pixels, for resize or centre."))
            .required(&["action"])
            .repeat(5),
    );
}

fn spoken_place(place: &str) -> Option<&'static str> {
    Some(match place {
        "left" => "the left half",
        "right" => "the right half",
        "top" => "the top half",
        "bottom" => "the bottom half",
        "top_left" => "the top left quarter",
        "top_right" => "the top right quarter",
        "bottom_left" => "the bottom left quarter",
        "bottom_right" => "the bottom right quarter",
        _ => return None,
    })
}

fn state(action: &str) -> Option<(WinState, &'static str)> {
    Some(match action {
        "maximize" | "maximise" | "fullscreen" => (WinState::Maximize, "maximized"),
        "minimize" | "minimise" => (WinState::Minimize, "minimized"),
        "restore" | "unmaximize" | "unmaximise" => (WinState::Restore, "restored"),
        _ => return None,
    })
}

/// x, y, w, h of a half or quarter of a screen of sw by sh.
fn frame(place: &str, sw: i32, sh: i32) -> (i32, i32, i32, i32) {
    let (hw, hh) = (sw / 2, sh / 2);
    let (right, bottom) = (place.contains("right"), place.contains("bottom"));
    let w = if place == "top" || place == "bottom" {
        sw
    } else if right {
        sw - hw
    } else {
        hw
    };
    let h = if place == "left" || place == "right" {
        sh
    } else if bottom {
        sh - hh
    } else {
        hh
    };
    (if right { hw } else { 0 }, if bottom { hh } else { 0 }, w, h)
}

fn screen(ctx: &ToolCtx) -> Res<(i32, i32)> {
    // shortcut: full screen size, so the menu bar, or a panel on Linux, is not subtracted;
    // upgrade when Platform exposes the work area.
    let (sw, sh) = ctx.platform.screen_size();
    if sw == 0 || sh == 0 {
        bail!("I could not read the screen size.");
    }
    Ok((sw, sh))
}

fn window(ctx: &ToolCtx, name: &str) -> Res<WindowInfo> {
    let mut wins = ctx.platform.windows();
    if !name.is_empty() {
        let want = name.to_lowercase();
        let hit = wins.into_iter().find(|w| format!("{} {}", w.title, w.app).to_lowercase().contains(&want));
        let Some(hit) = hit else { bail!("I could not find a window matching {name}.") };
        return Ok(hit);
    }
    let (app, title) = ctx.platform.frontmost();
    wins.retain(|w| !app.is_empty() && w.app == app);
    let at = wins.iter().position(|w| w.title == title).unwrap_or(0);
    if wins.is_empty() {
        bail!("I could not tell which window is focused.");
    }
    Ok(wins.swap_remove(at))
}

/// Applies a place, a state, resize or centre to the named or focused window.
pub(crate) fn place(ctx: &ToolCtx, action: &str, name: &str, width: i32, height: i32) -> Res<String> {
    let win = window(ctx, name)?;
    let label = [&win.title, &win.app].into_iter().find(|s| !s.is_empty()).map_or("the window", |s| s);
    if let Some((to, said)) = state(action) {
        ctx.platform.window_state(&win.id, to)?;
        return Ok(format!("{label}: {said}."));
    }
    if let Some(said) = spoken_place(action) {
        let (sw, sh) = screen(ctx)?;
        let (x, y, w, h) = frame(action, sw, sh);
        ctx.platform.move_window(&win.id, x, y, w, h)?;
        return Ok(format!("Moved {label} to {said}."));
    }
    let w = if width == 0 { win.w } else { width };
    let h = if height == 0 { win.h } else { height };
    if action == "resize" {
        ctx.platform.move_window(&win.id, win.x, win.y, w, h)?;
        return Ok(format!("Resized {label} to {w} by {h}."));
    }
    let (sw, sh) = screen(ctx)?;
    ctx.platform.move_window(&win.id, ((sw - w) / 2).max(0), ((sh - h) / 2).max(0), w, h)?;
    Ok(format!("Centred {label}."))
}

fn manage(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let mut action = normalise(&args.str("action"));
    if let Some(rest) = action.strip_prefix("snap_") {
        action = rest.to_owned();
    }
    if action == "center" {
        action = "centre".into();
    }
    if !ctx.platform.can_move_windows() {
        return Ok(NO_WINDOWS.into());
    }
    let name = args.str("window");
    if action == "list" {
        let names: BTreeSet<String> = ctx
            .platform
            .windows()
            .iter()
            .map(|w| format!("{}: {}", w.app, w.title).trim_matches([':', ' ']).to_owned())
            .filter(|n| !n.is_empty())
            .collect();
        let names: Vec<String> = names.into_iter().take(30).collect();
        return Ok(if names.is_empty() {
            "No open windows found.".into()
        } else {
            format!("Open windows: {}.", names.join("; "))
        });
    }
    if action == "tile" {
        let second = args.str("second_window");
        if second.is_empty() {
            return Ok("Tiling needs a second window. Tell me which one.".into());
        }
        place(ctx, "left", &name, 0, 0)?;
        place(ctx, "right", &second, 0, 0)?;
        return Ok("Tiled the two windows side by side.".into());
    }
    if spoken_place(&action).is_none() && state(&action).is_none() && action != "centre" && action != "resize"
    {
        return Ok(format!(
            "Unknown window action '{action}'. Use list, left, right, top, bottom, a corner, fullscreen, minimise, restore, centre, resize or tile."
        ));
    }
    let size = |key| args.int(key, 0).map(|v| v.clamp(0, 100_000) as i32);
    place(ctx, &action, &name, size("width")?, size("height")?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::testkit::TestBed;
    use alfred_core::{AlfredError, Value, json};

    fn win(id: &str, app: &str, title: &str, at: (i32, i32, i32, i32)) -> WindowInfo {
        WindowInfo { id: id.into(), app: app.into(), title: title.into(), x: at.0, y: at.1, w: at.2, h: at.3 }
    }
    fn say(bed: &TestBed, args: Value) -> String {
        bed.call("window_manager", args)
    }

    #[test]
    fn snap_geometry() {
        for (place, want) in [
            ("left", (0, 0, 720, 900)),
            ("right", (720, 0, 720, 900)),
            ("top", (0, 0, 1440, 450)),
            ("bottom", (0, 450, 1440, 450)),
            ("top_left", (0, 0, 720, 450)),
            ("top_right", (720, 0, 720, 450)),
            ("bottom_left", (0, 450, 720, 450)),
            ("bottom_right", (720, 450, 720, 450)),
        ] {
            assert_eq!(frame(place, 1440, 900), want, "{place}");
        }
        assert_eq!(frame("right", 1441, 901), (720, 0, 721, 901));
    }

    #[test]
    fn window_actions() {
        let bed = TestBed::with(register);
        *bed.platform.windows.lock() = vec![
            win("9:0", "Safari", "Apple", (0, 0, 500, 400)),
            win("7:0", "Finder", "Desktop", (10, 20, 800, 600)),
        ];
        assert_eq!(say(&bed, json!({"action": "snap_left"})), "Moved Desktop to the left half.");
        say(&bed, json!({"action": "bottom_right", "window": "appl"}));
        say(&bed, json!({"action": "center", "window": "safari"}));
        say(&bed, json!({"action": "resize", "width": 300, "height": 200}));
        assert_eq!(say(&bed, json!({"action": "fullscreen"})), "Desktop: maximized.");
        say(&bed, json!({"action": "minimise", "window": "Apple"}));
        say(&bed, json!({"action": "restore"}));
        assert_eq!(say(&bed, json!({"action": "list"})), "Open windows: Finder: Desktop; Safari: Apple.");
        say(&bed, json!({"action": "tile", "window": "Desktop", "second_window": "Apple"}));
        assert_eq!(
            bed.platform.called(),
            [
                "move_window 7:0 0 0 720 900",
                "move_window 9:0 720 450 720 450",
                "move_window 9:0 470 250 500 400",
                "move_window 7:0 10 20 300 200",
                "window_state 7:0 Maximize",
                "window_state 9:0 Minimize",
                "window_state 7:0 Restore",
                "move_window 7:0 0 0 720 900",
                "move_window 9:0 720 0 720 900",
            ]
        );
    }

    #[test]
    fn failures_are_sentences() {
        let bed = TestBed::with(register);
        assert_eq!(say(&bed, json!({"action": "left"})), "I could not tell which window is focused.");
        assert_eq!(
            say(&bed, json!({"action": "left", "window": "zzz"})),
            "I could not find a window matching zzz."
        );
        assert!(say(&bed, json!({"action": "explode"})).contains("Unknown window action"));
        bed.platform.windows.lock().push(win("7:0", "Finder", "Desktop", (0, 0, 1, 1)));
        *bed.platform.fail.lock() = Some(AlfredError::user("That window is no longer open."));
        assert_eq!(say(&bed, json!({"action": "left"})), "That window is no longer open.");
    }
}
