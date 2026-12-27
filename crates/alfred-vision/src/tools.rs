//! screen_process, close_camera, screen_find.
use std::sync::Arc;

use alfred_core::services::{Ask, OcrLine};
use alfred_core::text::ratio;
use alfred_core::tool::{plain, string};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, ToolResult, Value, bail};
use parking_lot::Mutex;

/// A second look inside this window is the model repeating itself.
const COOLDOWN_S: f64 = 4.0;
const MATCH_MIN: f64 = 0.80;

pub fn register(reg: &mut Registry) {
    let last = Arc::new(Mutex::new(f64::NEG_INFINITY));
    reg.add(
        Tool::new(
            "screen_process",
            "Captures the screen or the webcam so you can see it. Call this whenever the user asks \
             what is on screen, what you see, or to look at the camera; you cannot see anything \
             without it. The image arrives right after the result.",
            move |args, ctx| look(&last, args, ctx),
        )
        .param("angle", string("screen | camera. Default: screen"))
        .param("text", string("The question or instruction about the captured image"))
        .required(&["text"]),
    );
    reg.add(Tool::new(
        "close_camera",
        "Turns the camera off. Call when the user says, in any language, close the camera, stop \
         the camera or turn the camera off.",
        |_, ctx| Ok(ctx.services.vision.need()?.close_camera()),
    ));
    reg.add(
        Tool::new(
            "screen_find",
            "Finds a button, menu, label or icon on the screen and returns its centre as 'x,y' \
             fractions of the screen (0 to 1), or NOT_FOUND. Use before clicking something by name.",
            find,
        )
        .param("target", string("Name or text of the element to locate, e.g. 'Save', 'Settings'"))
        .required(&["target"]),
    );
}

fn look(last: &Mutex<f64>, args: &Args, ctx: &ToolCtx) -> Res<ToolResult> {
    let camera = matches!(args.str("angle").to_lowercase().as_str(), "camera" | "webcam" | "cam");
    let mut question = args.str("text");
    if question.is_empty() {
        question = "What do you see?".into();
    }
    let vision = ctx.services.vision.need()?;
    let now = ctx.core.clock.mono();
    {
        let mut last = last.lock();
        if now - *last < COOLDOWN_S {
            return Ok("The image from a moment ago is already attached. \
                       Answer from that one; no new capture was taken."
                .into());
        }
        *last = now;
    }
    let shot = if camera { vision.camera() } else { vision.screen(1) };
    let shot = shot.inspect_err(|_| *last.lock() = f64::NEG_INFINITY)?; // a failed look must not block the retry
    let source = if camera { "Camera" } else { "Screen" };
    let note: Vec<String> =
        [shot.context, shot.note, question].into_iter().filter(|p| !p.is_empty()).collect();
    Ok(ToolResult {
        text: format!(
            "[VISION_ACTIVE] {source} captured and attached to this same exchange. Do not \
             acknowledge and do not answer yet: the image is arriving with this result. Reply \
             once, from what you actually see in it."
        ),
        image: Some(shot.jpeg),
        image_note: note.join("\n\n"),
        ..Default::default()
    })
}

fn similarity(query: &str, candidate: &str) -> f64 {
    let (q, c) = (query.trim().to_lowercase(), candidate.trim().to_lowercase());
    if q.is_empty() || c.is_empty() {
        return 0.0;
    }
    if q == c {
        return 1.0;
    }
    if c.split(|ch: char| !ch.is_alphanumeric() && ch != '_').any(|word| word == q) {
        return 0.98;
    }
    let (q_len, c_len) = (q.chars().count(), c.chars().count());
    if q_len >= 3 && c.contains(&q) {
        return (0.92 * q_len as f64 / c_len as f64).max(0.85); // 'ok' inside 'book' is not the OK button
    }
    ratio(&q, &c)
}

/// The centre of the line most like `target`; the first of equals.
fn best_match(target: &str, lines: &[OcrLine]) -> Option<String> {
    let mut best = (0.0, None);
    for line in lines {
        let score = similarity(target, &line.text);
        if score > best.0 {
            best = (score, Some(line));
        }
    }
    let line = best.1.filter(|_| best.0 >= MATCH_MIN)?;
    Some(format!("{:.4},{:.4}", line.x + line.w / 2.0, line.y + line.h / 2.0))
}

/// "x,y" from the model's [y, x] on a 0-1000 grid.
fn grid_point(answer: &Value) -> Option<String> {
    let [y, x] = answer.as_array()?.as_slice() else { return None };
    let part = |v| plain(v).parse::<f64>().ok().filter(|f| f.is_finite());
    let (y, x) = (part(y)? / 1000.0, part(x)? / 1000.0);
    Some(format!("{:.4},{:.4}", x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)))
}

fn find(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let target = args.str("target");
    if target.is_empty() {
        bail!("Tell me what to look for on screen.");
    }
    let vision = ctx.services.vision.need()?;
    let shot = vision.screen(1)?;
    // Without text recognition the model still can look.
    let lines = vision.ocr(&shot.jpeg).unwrap_or_default();
    if let Some(point) = best_match(&target, &lines) {
        return Ok(point);
    }
    // A 0-1000 grid, not pixels: asked for pixels of a large capture the model answers far off.
    let ask = Ask::fast(format!(
        "Locate the UI element or label: '{target}'. Reply ONLY with JSON: its centre as [y, x], \
         both normalised to 0-1000, or null if it is not visible."
    ))
    .part(shot.jpeg, "image/jpeg")
    .timeout(10.0);
    let llm = ctx.services.llm.get();
    let answer = llm.as_ref().and_then(|llm| llm.json(&ask));
    if answer.is_none()
        && let Some(why) = llm.and_then(|llm| llm.trouble())
    {
        bail!("{why}");
    }
    Ok(answer.as_ref().and_then(grid_point).unwrap_or_else(|| "NOT_FOUND".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::services::{Capture, Vision};
    use alfred_core::testkit::TestBed;
    use alfred_core::{AlfredError, json};

    #[derive(Default)]
    struct FakeVision {
        hits: Mutex<Vec<OcrLine>>,
        calls: Mutex<Vec<&'static str>>,
        error: Mutex<Option<AlfredError>>,
    }
    impl Vision for FakeVision {
        fn screen(&self, _: u32) -> Res<Capture> {
            self.calls.lock().push("screen");
            self.error.lock().clone().map_or(Ok(()), Err)?;
            Ok(Capture {
                jpeg: b"\xff\xd8jpeg".into(),
                note: "[IMAGE SOURCE: SCREEN CAPTURE]".into(),
                context: "[WINDOW_CONTEXT] App: Finder".into(),
            })
        }
        fn camera(&self) -> Res<Capture> {
            self.calls.lock().push("camera");
            let note = "[IMAGE SOURCE: WEBCAM]".into();
            Ok(Capture { jpeg: b"\xff\xd8jpeg".into(), note, context: String::new() })
        }
        fn close_camera(&self) -> String {
            "The camera is off.".into()
        }
        fn ocr(&self, _: &[u8]) -> Res<Vec<OcrLine>> {
            Ok(self.hits.lock().clone())
        }
    }
    fn bed() -> (TestBed, Arc<FakeVision>) {
        let (bed, vision) = (TestBed::with(register), Arc::new(FakeVision::default()));
        bed.services.vision.set(vision.clone());
        (bed, vision)
    }
    fn hit(text: &str, x: f32, y: f32, w: f32, h: f32) -> OcrLine {
        OcrLine { text: text.into(), x, y, w, h }
    }

    #[test]
    fn screen_process_attaches_the_capture() {
        let (bed, _) = bed();
        let r = bed.run("screen_process", json!({"text": "What is this?"}));
        assert!(r.text.starts_with("[VISION_ACTIVE] Screen captured"));
        assert_eq!(r.image.unwrap(), b"\xff\xd8jpeg");
        let note = "[WINDOW_CONTEXT] App: Finder\n\n[IMAGE SOURCE: SCREEN CAPTURE]\n\nWhat is this?";
        assert_eq!(r.image_note, note);
    }

    #[test]
    fn camera_angle_has_several_names() {
        for angle in ["Camera", "webcam", "cam"] {
            let (bed, vision) = bed();
            let r = bed.run("screen_process", json!({"angle": angle, "text": "Who is it?"}));
            assert!(r.text.starts_with("[VISION_ACTIVE] Camera captured"));
            assert_eq!(r.image_note, "[IMAGE SOURCE: WEBCAM]\n\nWho is it?");
            assert_eq!(*vision.calls.lock(), ["camera"]);
        }
    }

    #[test]
    fn a_repeated_look_is_answered_from_the_first() {
        let (bed, vision) = bed();
        bed.call("screen_process", json!({"text": "look"}));
        bed.time.advance(3.9);
        let again = bed.run("screen_process", json!({"text": "look"}));
        assert!(again.text.contains("already attached") && again.image.is_none());
        bed.time.advance(4.1);
        assert!(bed.run("screen_process", json!({"text": "look"})).image.is_some());
        assert_eq!(vision.calls.lock().len(), 2);
    }

    #[test]
    fn a_failed_look_is_spoken_and_does_not_block_a_retry() {
        let (bed, vision) = bed();
        *vision.error.lock() = Some(AlfredError::user("I could not capture the screen."));
        assert_eq!(bed.call("screen_process", json!({"text": "look"})), "I could not capture the screen.");
        *vision.error.lock() = None;
        assert!(bed.call("screen_process", json!({"text": "look"})).starts_with("[VISION_ACTIVE]"));
    }

    #[test]
    fn without_the_service() {
        let bed = TestBed::with(register);
        for (tool, args) in [("screen_process", json!({"text": "look"})), ("close_camera", json!({}))] {
            assert_eq!(bed.call(tool, args), "Vision is not available right now.");
        }
    }

    #[test]
    fn screen_find_answers_from_the_text_on_screen() {
        let (bed, vision) = bed();
        *vision.hits.lock() = vec![hit("Cancel", 0.5, 0.5, 0.1, 0.1), hit("Save As", 0.1, 0.2, 0.2, 0.1)];
        assert_eq!(bed.call("screen_find", json!({"target": "save"})), "0.2000,0.2500");
        assert!(bed.llm.asked.lock().is_empty());
    }

    #[test]
    fn screen_find_falls_back_to_the_model_grid() {
        let (bed, _) = bed();
        bed.llm.reply(json!([250, 750]));
        assert_eq!(bed.call("screen_find", json!({"target": "gear icon"})), "0.7500,0.2500");
        assert!(bed.llm.asked.lock()[0].contains("gear icon"));
        for miss in [json!(null), json!("NOT_FOUND"), json!([1]), json!(["a", "b"]), json!(["nan", 1])] {
            bed.llm.reply(miss);
            assert_eq!(bed.call("screen_find", json!({"target": "gear icon"})), "NOT_FOUND");
        }
    }

    #[test]
    fn a_blank_target_captures_nothing() {
        let (bed, vision) = bed();
        assert_eq!(bed.call("screen_find", json!({"target": "  "})), "Tell me what to look for on screen.");
        assert!(vision.calls.lock().is_empty() && bed.llm.asked.lock().is_empty());
    }

    #[test]
    fn short_text_needs_a_whole_word() {
        let mut lines = vec![hit("Bookmarks", 0.1, 0.1, 0.2, 0.1)];
        assert_eq!(best_match("ok", &lines), None);
        assert!(best_match("mark", &lines).is_some());
        lines.push(hit("OK", 0.4, 0.4, 0.2, 0.2));
        lines.push(hit("ok", 0.8, 0.8, 0.1, 0.1));
        assert_eq!(best_match("ok", &lines).unwrap(), "0.5000,0.5000"); // the first of equals
        assert!(best_match("setings", &[hit("Settings", 0.0, 0.0, 0.1, 0.1)]).is_some());
    }
}
