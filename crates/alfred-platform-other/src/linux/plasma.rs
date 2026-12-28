//! What KDE Plasma does by its own means: windows through small KWin scripts, colours, picture, light, screen.

use alfred_core::platform::{FrontFn, Guarded, WinState, WindowInfo};
use alfred_core::store::JsonExt;
use alfred_core::tool::Cancel;
use alfred_core::{AlfredError, Res, Value, json};

use super::bus::Bus;
use super::{Act, Linux, apps};

/// ME (Alfred's address on the bus) and ID (this question) are put in front by Bus.
const TELL: &str = "const tell = r => callDBus(ME, '/alfred', 'io.github.alfred.Answer', 'answer', ID, \
    JSON.stringify(r));\nconst about = w => ({app: String(w.desktopFileName || w.resourceClass || ''), \
    title: String(w.caption)});\n";
const FRONT: &str = "const w = workspace.activeWindow; return w ? about(w) : null;";
const FRONT_CHANGED: &str = "workspace.windowActivated.connect(w => { if (w) tell({ok: about(w)}); });";
/// The window in front comes first.
const LIST: &str = "return Array.from(workspace.stackingOrder || workspace.windowList())\
    .filter(w => w.normalWindow && !w.deleted).reverse().map(w => { const g = w.frameGeometry; \
    return Object.assign(about(w), {id: String(w.internalId), x: Math.round(g.x), y: Math.round(g.y), \
    w: Math.round(g.width), h: Math.round(g.height)}); });";
const POINTER: &str = "const p = workspace.cursorPos; return {x: p.x, y: p.y};";
const MOVE: &str = "w.minimized = false; w.fullScreen = false; w.setMaximize(false, false); \
    if (w.tile) w.tile = null; w.frameGeometry = {x: A.x, y: A.y, width: A.w, height: A.h};";
const FOCUS: &str = "w.minimized = false; workspace.activeWindow = w;";

const LIGHT: [&str; 6] = [
    "busctl",
    "--user",
    "call",
    "org.kde.Solid.PowerManagement",
    "/org/kde/Solid/PowerManagement/Actions/BrightnessControl",
    "org.kde.Solid.PowerManagement.Actions.BrightnessControl",
];

/// A script that tells what `body` returns. `args` is its A: values never become part of the code.
fn script(body: &str, args: &Value) -> String {
    let args = args.to_string().replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029");
    format!(
        "{TELL}const A = {args};\nlet r;\ntry {{ r = {{ok: (() => {{ {body} }})()}}; }} \
         catch (e) {{ r = {{err: String(e)}}; }}\ntell(r);\n"
    )
}
/// The same for one window; false when it is gone.
fn on_window(act: &str) -> String {
    format!(
        "const w = Array.from(workspace.windowList()).find(w => String(w.internalId) === A.id); \
         if (!w) return false; {act} return true;"
    )
}
fn answer(text: &str) -> Res<Value> {
    let mut v: Value = serde_json::from_str(text).unwrap_or_default();
    if v.get("err").is_some() || !v.is_object() {
        log::warn!("KWin script: {text}");
        return Err(AlfredError::user("Plasma could not do that."));
    }
    Ok(v["ok"].take())
}
/// Place in the layout of all screens, width and height, in points, of the first screen in the answer of
/// `kscreen-doctor -j`.
fn main_screen(text: &str) -> Option<[i32; 4]> {
    let v: Value = serde_json::from_str(text.get(text.find('{')?..)?).ok()?;
    let screens = v.get("outputs")?.as_array()?;
    let on = screens.iter().filter(|o| o.b("enabled") && o.n("scale") > 0.0);
    let first = on.min_by_key(|o| match o.n("priority") as i64 {
        0 => i64::MAX, // not in the order
        n => n,
    })?;
    let mode = first.get("modes")?.as_array()?.iter().find(|m| m["id"] == first["currentModeId"])?;
    let points = |side: &str| (mode["size"].n(side) / first.n("scale")).round() as i32;
    let (w, h) = (points("width"), points("height"));
    let (x, y) = (first["pos"].n("x") as i32, first["pos"].n("y") as i32);
    // 2, 8, 32 and 128 are the quarter turns of KScreen
    Some(if [2, 8, 32, 128].contains(&(first.n("rotation") as i64)) { [x, y, h, w] } else { [x, y, w, h] })
}

impl Linux {
    fn kwin(&self, body: &str, args: Value) -> Res<Value> {
        if !self.desk.kde {
            return Err(AlfredError::unsupported());
        }
        answer(&self.bus.script(&script(body, &args))?)
    }
    pub(super) fn kwin_front(&self) -> Res<(String, String)> {
        let w = self.kwin(FRONT, json!({}))?;
        Ok(self.front_of(&w))
    }
    fn front_of(&self, w: &Value) -> (String, String) {
        (apps::label(&self.desk.data_dirs, w.s("app")), w.s("title").to_owned())
    }
    pub(super) fn kwin_front_changed(&self, f: FrontFn) -> Guarded {
        if !self.desk.kde {
            return Guarded { undo: None };
        }
        let me = self.clone();
        let tell = move |text: String| {
            if let Ok(w) = answer(&text) {
                let (app, title) = me.front_of(&w);
                f(&app, &title)
            }
        };
        Bus::watch(&self.bus, &format!("{TELL}{FRONT_CHANGED}\n"), Box::new(tell))
    }
    pub(super) fn kwin_windows(&self) -> Res<Vec<WindowInfo>> {
        let list = self.kwin(LIST, json!({}))?;
        let (left, top) = self.main_corner();
        let window = |w: &Value| WindowInfo {
            id: w.s("id").to_owned(),
            app: apps::label(&self.desk.data_dirs, w.s("app")),
            title: w.s("title").to_owned(),
            x: w.n("x") as i32 - left,
            y: w.n("y") as i32 - top,
            w: w.n("w") as i32,
            h: w.n("h") as i32,
        };
        Ok(list.as_array().into_iter().flatten().map(window).collect())
    }
    fn kwin_window(&self, act: &str, args: Value) -> Res<()> {
        match self.kwin(&on_window(act), args)? {
            Value::Bool(true) => Ok(()),
            _ => Err(AlfredError::user("I could not find that window.")),
        }
    }
    pub(super) fn kwin_move(&self, id: &str, x: i32, y: i32, w: i32, h: i32) -> Res<()> {
        let (left, top) = self.main_corner();
        self.kwin_window(MOVE, json!({"id": id, "x": x + left, "y": y + top, "w": w, "h": h}))
    }
    pub(super) fn kwin_state(&self, id: &str, state: WinState) -> Res<()> {
        let act = match state {
            WinState::Minimize => "w.minimized = true;",
            WinState::Maximize => "w.minimized = false; w.setMaximize(true, true);",
            WinState::Restore => "w.minimized = false; w.fullScreen = false; w.setMaximize(false, false);",
            WinState::Fullscreen => "w.minimized = false; w.fullScreen = true;",
            WinState::Close => "w.closeWindow();",
        };
        self.kwin_window(act, json!({"id": id}))
    }
    /// By the name of the app, else by a part of the title.
    pub(super) fn kwin_focus(&self, title: &str) -> Res<bool> {
        let (list, want) = (self.kwin_windows()?, title.trim().to_lowercase());
        let app = list.iter().find(|w| w.app.to_lowercase() == want);
        let hit = app.or_else(|| {
            list.iter().find(|w| format!("{} {}", w.title, w.app).to_lowercase().contains(&want))
        });
        let Some(w) = hit else { return Ok(false) };
        self.kwin_window(FOCUS, json!({"id": w.id})).map(|()| true)
    }
    /// The portal moves the pointer only by a distance, so the place is read before and after.
    pub(super) fn point_to(&self, x: i32, y: i32) -> Res<()> {
        let corner = self.main_corner();
        let (x, y) = (x + corner.0, y + corner.1);
        let left =
            || self.kwin(POINTER, json!({})).map(|p| (f64::from(x) - p.n("x"), f64::from(y) - p.n("y")));
        let there = |(dx, dy): (f64, f64)| dx.abs() < 2.0 && dy.abs() < 2.0;
        let way = left()?;
        if there(way) {
            return Ok(());
        }
        self.bus.send(&[Act::Move(way.0, way.1)])?;
        for _ in 0..5 {
            self.core.clock.wait(0.05, &Cancel::default());
            if there(left()?) {
                return Ok(());
            }
        }
        Err(AlfredError::user("I could not put the pointer in the right place, so I did not click."))
    }

    pub(super) fn plasma_screen(&self) -> Option<[i32; 4]> {
        main_screen(&self.ask(&["kscreen-doctor", "-j"]))
    }
    /// Platform counts from the corner of the main screen, KWin from that of the whole layout.
    fn main_corner(&self) -> (i32, i32) {
        self.plasma_screen().map_or((0, 0), |[x, y, ..]| (x, y))
    }
    pub(super) fn plasma_dark(&self) -> Res<bool> {
        let key = ["kreadconfig6", "--file", "kdeglobals", "--group", "General", "--key", "ColorScheme"];
        let on = !self.act(&key, "")?.contains("Dark");
        // shortcut: a colour scheme of the user's own is not remembered, save its name when somebody misses it
        let scheme = if on { "BreezeDark" } else { "BreezeLight" };
        self.act(&["plasma-apply-colorscheme", scheme], "I could not change the theme.")?;
        Ok(on)
    }
    /// PowerDevil. None: it does not control a screen here.
    pub(super) fn plasma_brightness(&self, delta: i32) -> Option<Res<()>> {
        let get = |what| {
            let argv: Vec<_> = LIGHT.into_iter().chain([what]).collect();
            self.ask(&argv).strip_prefix("i ")?.trim().parse::<i64>().ok()
        };
        let max = get("brightnessMax").filter(|m| *m > 0)?;
        let least = get("knownSafeBrightnessMin").unwrap_or(max / 100).max(1);
        let new = (get("brightness")? + max * i64::from(delta) / 100).max(least).min(max).to_string();
        let argv: Vec<_> = LIGHT.into_iter().chain(["setBrightness", "i", &new]).collect();
        Some(self.act(&argv, "I could not change the brightness.").map(drop))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_stay_values_in_a_script() {
        let hostile = "a'\"b`${x}\\\u{2028}\n</script>";
        let text = script("return A.id;", &json!({"id": hostile}));
        assert!(text.contains(r#"const A = {"id":"a'\"b`${x}\\\u2028\n</script>"};"#), "{text}");
        assert_eq!(answer(r#"{"ok":{"id":"1"}}"#), Ok(json!({"id": "1"})));
        assert_eq!(answer("{}"), Ok(Value::Null));
        assert!(answer(r#"{"err":"TypeError"}"#).is_err() && answer("").is_err());
    }

    #[test]
    fn the_main_screen_in_points() {
        let screen = |on: bool, priority: u32, scale: f64, turn: u32| {
            json!({"enabled": on, "priority": priority, "scale": scale, "rotation": turn, "currentModeId": "2",
                "pos": {"x": 1920 * (2 - priority), "y": 40},
                "modes": [{"id": "1", "size": {"width": 640, "height": 480}},
                    {"id": "2", "size": {"width": 2880, "height": 1800}}]})
        };
        let size = |all: Value| main_screen(&json!({"outputs": all}).to_string());
        assert_eq!(
            size(json!([screen(true, 2, 1.0, 1), screen(true, 1, 1.5, 1)])),
            Some([1920, 40, 1920, 1200])
        );
        assert_eq!(
            size(json!([screen(false, 1, 1.0, 1), screen(true, 2, 2.0, 8)])),
            Some([0, 40, 900, 1440])
        );
        assert_eq!((size(json!([])), main_screen(""), main_screen("x {")), (None, None, None));
    }
}
