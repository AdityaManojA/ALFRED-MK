//! computer_control.
use std::io::Write;

use alfred_core::marks::{self, Area, Mark, Pointing};
use alfred_core::platform::Button;
use alfred_core::services::{Ask, llm_failed};
use alfred_core::text::ratio;
use alfred_core::tool::{boolean, integer, number, string};
use alfred_core::{AlfredError, Args, Registry, Res, Tool, ToolCtx, Value, bail};

use crate::actions::normalise;
use crate::no_question_open;

const MAX_WAIT_S: f64 = 5.0;
/// OCR text similarity that counts as "found".
const MATCH_MIN: f64 = 0.80;

const DESCRIPTION: &str = "Direct keyboard and mouse control of the focused app, and finding or \
    clicking something on screen by its description.";

pub(crate) fn register(reg: &mut Registry) {
    reg.add(
        Tool::new("computer_control", DESCRIPTION, control)
            .param(
                "action",
                string("type | smart_type | click | double_click | right_click | hotkey | press | scroll | copy | paste | screenshot | wait | clear_field | focus_window | screen_find | screen_click"),
            )
            .param("text", string("Text to type or paste"))
            .param("x", integer("Screen points"))
            .param("y", integer("Screen points"))
            .param("keys", string("hotkey, e.g. 'mod+c'. mod is Cmd on macOS and Ctrl elsewhere."))
            .param("key", string("press, e.g. 'enter'"))
            .param("direction", string("up | down | left | right"))
            .param("amount", integer("Scroll amount (default 3)"))
            .param("seconds", number("wait: at most 5"))
            .param("title", string("focus_window: its title"))
            .param("description", string("The element, for screen_find and screen_click"))
            .param("type", string("Unused"))
            .param("field", string("Unused"))
            .param("clear_first", boolean("smart_type: clear the field first (default true)"))
            .param("path", string("screenshot: default the Desktop"))
            .required(&["action"])
            .repeat(10),
    );
}

/// Centre of the described element as fractions of the screen: OCR, then the model.
fn locate(ctx: &ToolCtx, description: &str) -> Res<Option<(f64, f64)>> {
    if description.is_empty() {
        bail!("Tell me what to look for on screen.");
    }
    let vision = ctx.services.vision.need()?;
    let shot = vision.screen(1)?;
    let want = description.to_lowercase();
    let mut best: Option<(f64, (f64, f64))> = None;
    // no text recognition on this system: the model still finds it
    for line in vision.ocr(&shot.jpeg).unwrap_or_default() {
        let text = line.text.trim().to_lowercase();
        let score = match () {
            _ if text.is_empty() => 0.0,
            _ if want == text => 1.0,
            _ if text.contains(&want) => 0.9,
            _ => ratio(&want, &text),
        };
        if best.is_none_or(|b| score > b.0) {
            let centre = (f64::from(line.x + line.w / 2.0), f64::from(line.y + line.h / 2.0));
            best = Some((score, centre));
        }
    }
    if let Some((score, centre)) = best
        && score >= MATCH_MIN
    {
        return Ok(Some(centre));
    }
    let Some(llm) = ctx.services.llm.get() else { return Ok(None) };
    let ask = Ask::fast(format!(
        "Locate the UI element or label: '{description}'. Reply ONLY with JSON: its centre as [y, x], both normalised to 0-1000, or null if it is not visible."
    ))
    .part(shot.jpeg, "image/jpeg")
    .timeout(10.0);
    let fraction = |v: &Value| {
        let n: f64 = v.as_f64().or_else(|| v.as_str()?.trim().parse().ok())?;
        // "nan" parses, survives clamp and would click the top left corner
        if n.is_nan() {
            return None;
        }
        Some((n / 1000.0).clamp(0.0, 1.0))
    };
    Ok(match llm.json(&ask) {
        Some(Value::Array(a)) if a.len() == 2 => fraction(&a[0]).zip(fraction(&a[1])).map(|(y, x)| (x, y)),
        None if llm.trouble().is_some() => return Err(llm_failed(&*llm, "")),
        _ => None,
    })
}

fn screenshot(ctx: &ToolCtx, path: &str) -> Res<String> {
    let shot = ctx.services.vision.need()?.screen(1)?;
    let name = format!("alfred_screenshot_{}.jpg", ctx.core.clock.now().format("%Y%m%d_%H%M%S"));
    let default = format!("desktop/{name}");
    let mut target = ctx.core.guard.check_write(if path.is_empty() { &default } else { path })?;
    if target.is_dir() {
        target.push(&name);
    }
    target.set_extension("jpg"); // the capture is a JPEG whatever name was asked
    let file = target.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let folder = target.parent().unwrap_or(&target);
    let failed = |_| AlfredError::user("I could not save the screenshot.");
    std::fs::create_dir_all(folder).map_err(failed)?;
    // create_new refuses an existing file and a link left in its place
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&target) {
        Ok(mut f) => f.write_all(&shot.jpeg).map_err(failed)?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            bail!("There is already a file called {file} there.")
        }
        Err(e) => return Err(failed(e)),
    }
    let folder = folder.file_name().unwrap_or_default().to_string_lossy();
    Ok(format!("Screenshot saved as {file} in {folder}."))
}

/// Clicks after the crosshair has shown where; the mark goes when this returns.
fn click(ctx: &ToolCtx, x: i32, y: i32, button: Button, count: u8, words: &str) -> Res<()> {
    let point = Pointing::new(ctx);
    point.show(words, Some(Mark::Target { to: Area::point(x, y) }))?;
    marks::let_through(&ctx.core);
    no_question_open(ctx)?; // one may have opened meanwhile
    ctx.platform.click(x, y, button, count)
}

/// Presses the one control of the app in front that says `what`. False: there is none or more than one, or
/// Accessibility cannot tell, so the picture of the screen has to do.
fn press_by_words(ctx: &ToolCtx, what: &str) -> Res<bool> {
    let Some(ax) = ctx.platform.ax().filter(|ax| ax.trusted()) else { return Ok(false) };
    let app = ctx.platform.frontmost().0;
    let Ok(snap) = ax.snapshot(&app) else { return Ok(false) };
    let Ok(n) = ax.named(what) else { return Ok(false) };
    let Some(spot) = ax.spot(n).filter(|s| !s.at.is_empty()) else { return Ok(false) };
    let point = Pointing::new(ctx);
    point.show(&format!("Clicking {what}"), Some(Mark::Target { to: spot.at }))?;
    no_question_open(ctx)?; // one may have opened meanwhile
    if !ax.current(snap.id) {
        return Ok(false); // a job looked at its own window meanwhile: n is a control of that one now
    }
    ax.press(n)?;
    Ok(true)
}

fn coordinate(args: &Args, key: &str) -> Res<i32> {
    Ok(args.int(key, 0)?.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32)
}

fn control(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let action = normalise(&args.str("action"));
    let p = ctx.platform.as_ref();
    let text = args.str("text");
    if matches!(
        action.as_str(),
        "type"
            | "smart_type"
            | "click"
            | "left_click"
            | "double_click"
            | "right_click"
            | "hotkey"
            | "press"
            | "paste"
            | "clear_field"
            | "screen_click"
    ) {
        no_question_open(ctx)?;
    }

    Ok(match action.as_str() {
        "type" | "smart_type" => {
            if text.is_empty() {
                return Ok("No text provided to type.".into());
            }
            if action == "smart_type" && args.bool("clear_first", true) {
                p.hotkey(&["mod", "a"])?;
            }
            p.paste_text(&text)?;
            format!("Typed {} characters.", text.chars().count())
        }
        "click" | "left_click" | "double_click" | "right_click" => {
            if !args.has("x") || !args.has("y") {
                return Ok("I need both x and y to click.".into());
            }
            let (x, y) = (coordinate(args, "x")?, coordinate(args, "y")?);
            let (w, h) = p.screen_size();
            if w > 0 && h > 0 && !((0..w).contains(&x) && (0..h).contains(&y)) {
                return Ok(format!("{x}, {y} is outside the screen, which is {w} by {h}."));
            }
            let button = if action == "right_click" { Button::Right } else { Button::Left };
            click(ctx, x, y, button, if action == "double_click" { 2 } else { 1 }, "Clicking")?;
            format!("Clicked at {x}, {y}.")
        }
        "hotkey" => {
            let keys: Vec<String> =
                args.str("keys").split('+').map(|k| k.trim().to_lowercase()).filter(|k| !k.is_empty()).collect();
            if keys.is_empty() {
                return Ok("No keys specified.".into());
            }
            let sent: Vec<&str> =
                keys.iter().map(|k| if k == "cmd" || k == "command" { "mod" } else { k }).collect();
            p.hotkey(&sent)?;
            format!("Pressed {}.", keys.join(" + "))
        }
        "press" => {
            let key = args.str_or("key", "enter").to_lowercase();
            p.press(&key)?;
            format!("Pressed {key}.")
        }
        "scroll" => {
            let direction = args.str_or("direction", "down").to_lowercase();
            if !["up", "down", "left", "right"].contains(&direction.as_str()) {
                return Ok("The scroll direction must be up, down, left or right.".into());
            }
            let amount = args.int("amount", 3)?.saturating_abs().clamp(1, 50) as i32;
            let positive = direction == "up" || direction == "left"; // the Platform contract
            marks::let_through(&ctx.core); // the wheel turns where the pointer is
            p.scroll(if positive { amount } else { -amount }, direction == "left" || direction == "right")?;
            format!("Scrolled {direction}.")
        }
        "copy" => match p.clipboard_get() {
            Ok(t) if t.trim().is_empty() => "The clipboard is empty.".into(),
            Ok(t) => t,
            Err(_) => bail!("I could not reach the clipboard."),
        },
        "paste" => {
            if text.is_empty() {
                p.hotkey(&["mod", "v"])?;
            } else {
                p.paste_text(&text)?;
            }
            "Pasted.".into()
        }
        "clear_field" => {
            p.hotkey(&["mod", "a"])?;
            p.press("backspace")?;
            "Field cleared.".into()
        }
        "screenshot" => screenshot(ctx, &args.str("path"))?,
        "wait" => {
            let seconds = args.num("seconds", 1.0)?.clamp(0.0, MAX_WAIT_S);
            ctx.wait(seconds);
            format!("Waited {seconds} seconds.")
        }
        "focus_window" => {
            let title = args.str("title");
            if title.is_empty() {
                "Tell me which window to focus.".into()
            } else if p.focus_window(&title) {
                format!("Focused {title}.")
            } else {
                format!("I could not find a window matching {title}.")
            }
        }
        "screen_find" | "screen_click" => {
            let what = args.str("description");
            let finding = action == "screen_find";
            if !finding && !what.is_empty() && press_by_words(ctx, &what)? {
                return Ok(format!("Clicked {what}."));
            }
            match locate(ctx, &what)? {
                None if finding => "NOT_FOUND".into(),
                None => format!("I could not find {what} on screen."),
                Some((x, y)) if finding => format!("{x:.4},{y:.4}"),
                Some((x, y)) => {
                    let (w, h) = p.screen_size();
                    if w == 0 || h == 0 {
                        bail!("I could not read the screen size.");
                    }
                    // a fraction of 1.0 is the last point, not one past it
                    let at = |f: f64, size: i32| ((f * f64::from(size)).round() as i32).min(size - 1);
                    click(ctx, at(x, w), at(y, h), Button::Left, 1, &format!("Clicking {what}"))?;
                    format!("Clicked {what}.")
                }
            }
        }
        "random_data" | "user_data" => "Filling in generated or remembered personal data is no longer supported. Give me the exact text to type instead.".into(),
        "move" | "drag" => "Moving the pointer without clicking is no longer supported.".into(),
        _ => format!("Unknown computer_control action '{action}'."),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use alfred_core::json;
    use alfred_core::services::{Capture, OcrLine, Vision};
    use alfred_core::testkit::TestBed;

    struct Eyes(Vec<OcrLine>);
    impl Vision for Eyes {
        fn screen(&self, _: u32) -> Res<Capture> {
            Ok(Capture { jpeg: b"JPEG".to_vec(), ..Default::default() })
        }
        fn camera(&self) -> Res<Capture> {
            Err(AlfredError::unsupported())
        }
        fn close_camera(&self) -> String {
            String::new()
        }
        fn ocr(&self, _: &[u8]) -> Res<Vec<OcrLine>> {
            Ok(self.0.clone())
        }
    }
    fn line(text: &str, x: f32, y: f32) -> OcrLine {
        OcrLine { text: text.into(), x, y, w: 0.2, h: 0.2 }
    }
    fn say(bed: &TestBed, args: Value) -> String {
        bed.call("computer_control", args)
    }

    #[test]
    fn typing_clicks_keys_and_scroll() {
        let bed = TestBed::with(register);
        assert_eq!(say(&bed, json!({"action": "type", "text": "naïve"})), "Typed 5 characters.");
        say(&bed, json!({"action": "smart_type", "text": "x"}));
        assert_eq!(say(&bed, json!({"action": "type"})), "No text provided to type.");
        for action in ["click", "double_click", "right_click"] {
            say(&bed, json!({"action": action, "x": 5, "y": 6}));
        }
        assert_eq!(say(&bed, json!({"action": "click", "x": 5})), "I need both x and y to click.");
        assert!(say(&bed, json!({"action": "click", "x": 1440, "y": 6})).contains("outside the screen"));
        say(&bed, json!({"action": "hotkey", "keys": "Cmd + Shift+t"}));
        say(&bed, json!({"action": "press", "key": "Tab"}));
        say(&bed, json!({"action": "scroll", "direction": "up", "amount": 4}));
        say(&bed, json!({"action": "scroll", "direction": "left"}));
        say(&bed, json!({"action": "clear_field"}));
        assert_eq!(
            bed.platform.called(),
            [
                "paste_text naïve",
                "hotkey mod+a",
                "paste_text x",
                "click 5 6 Left 1",
                "click 5 6 Left 2",
                "click 5 6 Right 1",
                "hotkey mod+shift+t",
                "press tab",
                "scroll 4 false",
                "scroll 3 true",
                "hotkey mod+a",
                "press backspace",
            ]
        );
    }

    #[test]
    fn a_click_is_shown_first_and_cleared_after() {
        use alfred_core::bus::{Event, EventKind};
        use alfred_core::marks::MarkOp;
        let bed = TestBed::with(crate::register);
        let click = json!({"action": "click", "x": 5, "y": 6});
        say(&bed, click.clone());
        let ops = bed.seen(EventKind::Marks);
        assert_eq!(ops.len(), 4);
        let target = Mark::Target { to: Area::point(5, 6) };
        assert!(matches!(&ops[1], Event::Marks { op: MarkOp::Put { mark, .. } } if *mark == target));
        assert_eq!(ops[2], Event::Marks { op: MarkOp::Through }, "a card over it lets the click through");
        assert_eq!(ops[3], Event::Marks { op: MarkOp::Clear { group: "task/".into() } });

        // cancelled while the crosshair is on its way: no click
        let ctx = bed.ctx();
        ctx.cancel.set();
        bed.registry.call("computer_control", click.clone(), &ctx, 4_000);
        assert_eq!(bed.platform.called().len(), 1);
        bed.core.config.set("screen_marks", false.into()).unwrap();
        let through = [Event::Marks { op: MarkOp::Through }];
        let scroll = json!({"action": "scroll"});
        for own in [&click, &scroll] {
            bed.events.lock().clear();
            say(&bed, own.clone());
            assert_eq!(
                bed.seen(EventKind::Marks),
                through,
                "the capsule takes clicks without the marks: {own}"
            );
        }
        bed.events.lock().clear();
        bed.call("computer_settings", json!({"action": "scroll_down"}));
        assert_eq!(bed.seen(EventKind::Marks), through);
        bed.core.config.set("notch_capsule", false.into()).unwrap();
        bed.events.lock().clear();
        say(&bed, click);
        assert_eq!((bed.seen(EventKind::Marks).len(), bed.platform.called().len()), (0, 5));
    }

    #[test]
    fn an_open_confirmation_blocks_clicks_and_keys() {
        let bed = TestBed::with(register);
        bed.services.vision.set(Arc::new(Eyes(vec![line("Yes, do it", 0.4, 0.6)])));
        let yes = json!({"action": "screen_click", "description": "Yes, do it"});
        bed.ctx().confirm("send", "Send the email", "", || Ok("Sent.".into()));
        assert!(say(&bed, yes.clone()).contains("answer that one first"));
        for action in ["click", "left_click", "double_click", "right_click"] {
            let out = say(&bed, json!({"action": action, "x": 5, "y": 6}));
            assert!(out.contains("answer that one first"), "{action}: {out}");
        }
        for action in ["type", "smart_type", "paste", "hotkey", "press", "clear_field"] {
            let out = say(&bed, json!({"action": action, "text": "x", "keys": "shift+tab", "key": "enter"}));
            assert!(out.contains("answer that one first"), "{action}: {out}");
        }
        assert!(bed.platform.called().is_empty());
        assert!(bed.gate.pending_title().is_some());
        bed.answer(false);
        assert_eq!(say(&bed, yes), "Clicked Yes, do it.");
    }

    #[test]
    fn the_box_to_type_in_gets_no_key_and_no_click() {
        let bed = TestBed::with(crate::register);
        bed.core.ask_box.set(true);
        for action in ["type", "smart_type", "paste", "hotkey", "press", "clear_field", "click", "scroll"] {
            let args =
                json!({"action": action, "text": "x", "keys": "cmd+a", "key": "enter", "x": 5, "y": 6});
            assert!(say(&bed, args).contains("question box"), "{action}");
        }
        for args in [json!({"action": "press_key", "value": "enter"}), json!({"action": "scroll_down"})] {
            assert!(bed.call("computer_settings", args).contains("question box"));
        }
        assert!(bed.platform.called().is_empty());
        bed.core.ask_box.set(false);
        assert_eq!(say(&bed, json!({"action": "press", "key": "enter"})), "Pressed enter.");
    }

    #[test]
    fn a_confirmation_opened_during_the_search_blocks_the_click() {
        struct Slow(ToolCtx);
        impl Vision for Slow {
            fn screen(&self, _: u32) -> Res<Capture> {
                self.0.confirm("send", "Send the email", "", || Ok("Sent.".into()));
                Ok(Capture::default())
            }
            fn camera(&self) -> Res<Capture> {
                Err(AlfredError::unsupported())
            }
            fn close_camera(&self) -> String {
                String::new()
            }
            fn ocr(&self, _: &[u8]) -> Res<Vec<OcrLine>> {
                Ok(vec![line("Yes, do it", 0.4, 0.6)])
            }
        }
        let bed = TestBed::with(register);
        bed.services.vision.set(Arc::new(Slow(bed.ctx())));
        let out = say(&bed, json!({"action": "screen_click", "description": "Yes, do it"}));
        assert!(out.contains("answer that one first"), "{out}");
        assert!(bed.platform.called().is_empty());
    }

    #[test]
    fn look_only_blocks_clicks_and_keys_but_not_looking() {
        let bed = TestBed::with(register);
        bed.services.vision.set(Arc::new(Eyes(vec![line("Save", 0.4, 0.6)])));
        bed.core.config.set("look_only", true.into()).unwrap();
        for action in ["click", "type", "paste", "hotkey", "press", "clear_field", "screen_click"] {
            let args = json!({"action": action, "text": "x", "keys": "cmd+s", "key": "enter", "x": 1, "y": 1, "description": "save"});
            assert!(say(&bed, args).contains("Look only is on"), "{action}");
        }
        assert!(bed.platform.called().is_empty());
        assert_eq!(say(&bed, json!({"action": "screen_find", "description": "save"})), "0.5000,0.7000");
    }

    /// "Save" is element 3, when there is one; every press is noted. `2`: a job looks at its window meanwhile.
    struct Named(bool, std::sync::Mutex<Vec<usize>>, bool);
    impl alfred_core::platform::AxDriver for Named {
        fn trusted(&self) -> bool {
            true
        }
        fn permission_hint(&self) -> &'static str {
            ""
        }
        fn open_app(&self, name: &str) -> Res<String> {
            Ok(name.into())
        }
        fn snapshot(&self, _: &str) -> Res<alfred_core::platform::AxSnap> {
            Ok(Default::default())
        }
        fn press(&self, n: usize) -> Res<String> {
            self.1.lock().unwrap().push(n);
            Ok("pressed".into())
        }
        fn named(&self, _: &str) -> Res<usize> {
            if self.0 { Ok(3) } else { Err(AlfredError::unsupported()) }
        }
        fn current(&self, _: u64) -> bool {
            !self.2
        }
        fn spot(&self, _: usize) -> Option<alfred_core::marks::Spot> {
            Some(alfred_core::marks::Spot { at: Area::point(5, 6), ..Default::default() })
        }
        fn set_text(&self, _: usize, _: &str, _: bool) -> Res<String> {
            Err(AlfredError::unsupported())
        }
        fn key(&self, _: &str) -> Res<String> {
            Err(AlfredError::unsupported())
        }
        fn menu(&self, _: &str, _: &str) -> Res<String> {
            Err(AlfredError::unsupported())
        }
        fn list_windows(&self) -> Res<Vec<alfred_core::platform::WindowInfo>> {
            Ok(vec![])
        }
        fn move_window(&self, _: &str, _: i32, _: i32, _: i32, _: i32) -> Res<()> {
            Ok(())
        }
        fn set_window_state(&self, _: &str, _: alfred_core::platform::WinState) -> Res<()> {
            Ok(())
        }
    }

    #[test]
    fn a_control_with_these_very_words_is_pressed_without_looking_at_the_picture() {
        let bed = TestBed::with(register);
        bed.services.vision.set(Arc::new(Eyes(vec![line("Save", 0.4, 0.6)])));
        for (named, jobs, presses, clicks) in
            [(true, false, vec![3], 0), (false, false, vec![], 1), (true, true, vec![], 2)]
        {
            let ax = Arc::new(Named(named, Default::default(), jobs));
            *bed.platform.ax.lock() = Some(ax.clone());
            assert_eq!(say(&bed, json!({"action": "screen_click", "description": "save"})), "Clicked save.");
            assert_eq!(
                (ax.1.lock().unwrap().clone(), bed.platform.called().len()),
                (presses, clicks),
                "{named} {jobs}"
            );
        }
    }

    #[test]
    fn clipboard_refusals_wait_and_focus() {
        let bed = TestBed::with(register);
        assert_eq!(say(&bed, json!({"action": "copy"})), "The clipboard is empty.");
        *bed.platform.clipboard.lock() = "copied".into();
        assert_eq!(say(&bed, json!({"action": "copy"})), "copied");
        say(&bed, json!({"action": "paste", "text": "abc"}));
        say(&bed, json!({"action": "paste"}));
        for action in ["random_data", "user_data", "move", "drag"] {
            assert!(say(&bed, json!({"action": action})).contains("no longer supported"));
        }
        assert!(say(&bed, json!({"action": "levitate"})).contains("Unknown"));
        assert_eq!(say(&bed, json!({"action": "wait", "seconds": 600})), "Waited 5 seconds.");
        assert_eq!(say(&bed, json!({"action": "focus_window", "title": "Safari"})), "Focused Safari.");
        assert_eq!(bed.platform.called(), ["paste_text abc", "hotkey mod+v", "focus_window Safari"]);
        *bed.platform.fail.lock() = Some(AlfredError::user("I could not reach the clipboard."));
        assert!(say(&bed, json!({"action": "focus_window", "title": "Nope"})).contains("could not find"));
        assert_eq!(say(&bed, json!({"action": "type", "text": "x"})), "I could not reach the clipboard.");
    }

    #[test]
    fn screenshot_goes_to_the_desktop_or_a_guarded_path() {
        let bed = TestBed::with(register);
        assert_eq!(say(&bed, json!({"action": "screenshot"})), "Vision is not available right now.");
        bed.services.vision.set(Arc::new(Eyes(vec![])));
        let desktop = bed.core.paths.user_home().join("Desktop");
        let out = say(&bed, json!({"action": "screenshot"}));
        assert!(
            out.starts_with("Screenshot saved as alfred_screenshot_") && out.ends_with(".jpg in Desktop."),
            "{out}"
        );
        let again = json!({"action": "screenshot", "path": "desktop/shots/one.png"});
        say(&bed, again.clone());
        assert_eq!(std::fs::read(desktop.join("shots/one.jpg")).unwrap(), b"JPEG");
        assert!(say(&bed, again).contains("already a file"));
        let inside = bed.core.paths.code_root().join("x.jpg");
        let blocked = say(&bed, json!({"action": "screenshot", "path": inside.to_string_lossy()}));
        assert_eq!(blocked, "I am not allowed to write there.");
    }

    #[test]
    fn screen_find_and_click_by_ocr_then_model() {
        let bed = TestBed::with(register);
        bed.services.vision.set(Arc::new(Eyes(vec![line("Cancel", 0.1, 0.1), line("Save", 0.4, 0.6)])));
        assert_eq!(say(&bed, json!({"action": "screen_find", "description": "save"})), "0.5000,0.7000");
        assert_eq!(say(&bed, json!({"action": "screen_click", "description": "save"})), "Clicked save.");
        bed.llm.reply(json!([250, 500]));
        let gear = json!({"action": "screen_find", "description": "gear icon"});
        assert_eq!(say(&bed, gear.clone()), "0.5000,0.2500");
        assert_eq!(say(&bed, gear), "NOT_FOUND");
        assert!(
            say(&bed, json!({"action": "screen_click", "description": "gear icon"}))
                .contains("could not find")
        );
        bed.llm.reply(json!(["nan", 500]));
        assert!(
            say(&bed, json!({"action": "screen_click", "description": "gear icon"}))
                .contains("could not find")
        );
        assert_eq!(bed.platform.called(), ["click 720 630 Left 1"]);
    }

    #[test]
    fn without_text_recognition_the_model_is_asked() {
        struct NoOcr;
        impl Vision for NoOcr {
            fn screen(&self, _: u32) -> Res<Capture> {
                Ok(Capture { jpeg: b"JPEG".to_vec(), ..Default::default() })
            }
            fn camera(&self) -> Res<Capture> {
                Err(AlfredError::unsupported())
            }
            fn close_camera(&self) -> String {
                String::new()
            }
            fn ocr(&self, _: &[u8]) -> Res<Vec<OcrLine>> {
                Err(AlfredError::unsupported())
            }
        }
        let bed = TestBed::with(register);
        bed.services.vision.set(Arc::new(NoOcr));
        bed.llm.reply(json!([700, 500]));
        assert_eq!(say(&bed, json!({"action": "screen_click", "description": "save"})), "Clicked save.");
        assert_eq!(bed.platform.called(), ["click 720 630 Left 1"]);
    }
}
