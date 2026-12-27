//! --notch-demo: the capsule in each of its states. It has a pointer of its own: the user's is never moved.
use std::sync::Arc;

use alfred_core::bus::{Event, EventKind, Role, State};
use alfred_core::job::JobEnd;
use alfred_core::marks::MarkOp;
use alfred_core::{Core, Res};
use egui::{Pos2, Rect, vec2};
use objc2::{DefinedClass, MainThreadMarker};
use objc2_app_kit::{
    NSEvent, NSEventModifierFlags, NSEventType, NSMainMenuWindowLevel, NSWindow, NSWindowSharingType,
};
use objc2_foundation::NSPoint;

use super::draw::Prim;
use super::mac::{bare_app, pump, unavailable, unflip};
use super::mac_notch::{Host, Notch, displays, tick, with};
use super::notch::home;

fn get<R>(f: impl FnOnce(&mut Notch) -> R) -> Option<R> {
    with(|n, _| f(n))
}
fn body() -> Rect {
    get(|n| n.body()).flatten().unwrap_or(Rect::ZERO)
}
fn words() -> String {
    let text = |p: &Prim| if let Prim::Text { text, .. } = p { Some(text.clone()) } else { None };
    let all = |n: &mut Notch| {
        let look = n.panels.first()?.face.ivars().borrow();
        Some(look.prims.iter().filter_map(text).collect::<Vec<_>>().join(" "))
    };
    get(all).flatten().unwrap_or_default()
}

pub(crate) fn demo(core: &Arc<Core>) -> Res<String> {
    let mtm = MainThreadMarker::new().ok_or_else(unavailable)?;
    let app = bare_app(mtm);
    let on = home(&displays(mtm)).ok_or_else(unavailable)?;
    let away = on.frame.center();
    let tell = |e: Event| core.bus.publish(e);
    let state = |s: State| tell(Event::StateChanged { state: s });
    let mut said = String::new();
    let mut check = |name: &str, ok: bool| said += &format!("{} {name}\n", if ok { "PASS" } else { "FAIL" });

    // As the running app makes it.
    let hidden = Host::start(core, false).ok_or_else(unavailable)?;
    pump(&app, 0.2);
    let none = |n: &mut Notch| {
        !n.panels.is_empty() && n.panels.iter().all(|p| p.panel.sharingType() == NSWindowSharingType::None)
    };
    check("screenshots leave it out", get(none) == Some(true));
    drop(hidden);
    let _host = Host::start(core, true).ok_or_else(unavailable)?;
    get(|n| n.stand_in = Some(away));

    state(State::Idle);
    pump(&app, 0.8);
    let rest = body();
    let right = match on.notch {
        Some(n) => rest.min.y == n.max.y && (rest.width() - n.width()).abs() <= 1.0,
        None => rest.min.y > on.frame.min.y + on.menu,
    };
    let kind = if on.notch.is_some() { "it hangs from the notch" } else { "it is under the menu bar" };
    check(kind, right && (rest.center().x - on.frame.center().x).abs() < 3.0);
    let over = |n: &mut Notch| {
        n.panels.iter().all(|p| p.panel.isVisible() && p.panel.level() > NSMainMenuWindowLevel)
    };
    check("it is over the menu bar", get(over) == Some(true));
    state(State::Listening);
    for i in 0..30 {
        core.meter.set_mic(0.5 + 0.5 * (i as f32 * 0.7).sin());
        pump(&app, 0.033);
    }
    check("it grows for the level meter", body().height() > rest.height() && words().is_empty());
    state(State::Thinking);
    pump(&app, 0.8);
    let reply = "The invoice is in the side panel, under Billing.";
    state(State::Speaking);
    core.meter.set_out(0.6);
    pump(&app, 0.5);
    tell(Event::Transcript { role: Role::Alfred, text: reply.into(), is_final: true });
    state(State::Idle);
    pump(&app, 0.8);
    let wide = body().width();
    check("it widens for the reply", wide > rest.width() && words() == reply);
    pump(&app, 2.8);
    check("then it is small again", body() == rest);

    let job = |step: Option<&str>, end| {
        let (name, title) = ("browser_task".into(), "Find the invoice".into());
        tell(Event::Job { id: 7, name, title, step: step.map(Into::into), end });
    };
    job(Some("Opening example.com"), None);
    get(|n| n.stand_in = Some(rest.center()));
    tick();
    pump(&app, 1.0);
    let shown = words();
    let all = ["Working", "Find the invoice", "Opening example.com", "Stop", "Mute mic", "Open ALFRED"];
    check("under the pointer it opens with the job", all.iter().all(|w| shown.contains(w)));

    let (heard, _keep) = core.bus.channel(&[EventKind::StopJob, EventKind::SetMuted, EventKind::ShowWindow]);
    let number = get(|n| n.panels.first().map(|p| p.panel.windowNumber())).flatten().unwrap_or_default();
    // Every window a click at `p` could go to: the lock screen may lie over all.
    let takes = |p: Pos2| {
        let p = unflip(Rect::from_min_size(p, vec2(0.0, 0.0)), mtm).origin;
        let below = |n: &isize| {
            let n = NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(p, *n, mtm);
            (n > 0).then_some(n)
        };
        std::iter::successors(below(&0), below).take(64).any(|n| n == number)
    };
    check("it takes clicks", takes(body().center()));
    let game = |on| {
        super::mac_game::turn(on);
        tick();
        pump(&app, 0.5);
    };
    game(true);
    let aside = body().max.x < on.frame.min.x + 0.3 * on.frame.width();
    check("in a game it is shut, in the corner, and takes no clicks", aside && !takes(body().center()));
    game(false);
    pump(&app, 0.5);
    let click = |i: usize| {
        let Some((body, key)) = get(|n| n.body().map(|b| (b, n.capsule.keys(b)[i].1.center()))).flatten()
        else {
            return;
        };
        let place = NSPoint::new((key.x - body.min.x).into(), (body.max.y - key.y).into());
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            NSEventType::LeftMouseDown, place, NSEventModifierFlags::empty(), 0.0, number, None, 0, 1, 1.0,
        );
        let panel = get(|n| n.panels.first().map(|p| p.panel.clone())).flatten();
        if let Some((panel, event)) = panel.zip(event) {
            panel.sendEvent(&event);
        }
        pump(&app, 0.4);
    };
    for key in [0, 0, 1, 2] {
        click(key);
    }
    let asked: Vec<Event> = heard.try_iter().collect();
    let wanted = [Event::StopJob { id: 7 }, Event::SetMuted { muted: true }, Event::ShowWindow];
    check("Stop (twice), Mute and Open tell the app", asked == wanted);
    job(None, Some(JobEnd::Stopped));
    get(|n| n.stand_in = Some(away));
    tick();
    pump(&app, 0.5);
    check("it says how the job ended", words() == "Stopped");
    tell(Event::Marks { op: MarkOp::Through });
    pump(&app, 0.1);
    check("a click of ALFRED's own goes through it", !takes(body().center()));
    let focus = !app.isActive() && get(|n| n.panels.iter().all(|p| !p.panel.isKeyWindow())) == Some(true);
    check("it never takes the keyboard", focus);
    Ok(said)
}

#[cfg(test)]
mod tests {
    use alfred_core::job::Part;
    use objc2::AnyThread;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSDeviceRGBColorSpace, NSGraphicsContext};
    use objc2_core_graphics::CGContext;
    use objc2_foundation::NSDictionary;

    use super::super::draw::Prim;
    use super::super::mac::{draw, text_width};
    use super::super::mac_notch::draw_look;
    use super::super::notch::{Capsule, Display, Look, gap};
    use super::*;
    use egui::{Color32, pos2};

    /// On a page that is grey left and white right, with the menu bar and the notch.
    fn png(look: &Look, notch: Option<Rect>, page: Rect) -> Vec<u8> {
        let (w, h) = (page.width() as isize * 2, page.height() as isize * 2);
        // SAFETY: null planes let AppKit allocate; the sizes match 8-bit RGBA; no properties are passed.
        unsafe {
            let rep = NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(), std::ptr::null_mut(), w, h, 8, 4, true, false,
                NSDeviceRGBColorSpace, w * 4, 32,
            ).unwrap();
            let plain = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep).unwrap().CGContext();
            CGContext::translate_ctm(Some(&plain), 0.0, h as f64);
            CGContext::scale_ctm(Some(&plain), 2.0, -2.0);
            CGContext::translate_ctm(Some(&plain), (-page.min.x).into(), (-page.min.y).into());
            NSGraphicsContext::saveGraphicsState_class();
            let flipped = NSGraphicsContext::graphicsContextWithCGContext_flipped(&plain, true);
            NSGraphicsContext::setCurrentContext(Some(&flipped));
            let half = Rect::from_min_max(page.min, pos2(page.center().x, page.max.y));
            let bar = Rect::from_min_size(page.min, vec2(page.width(), 34.0));
            for (rect, grey) in [(page, 250), (half, 40), (bar, 120)] {
                draw(&Prim::Fill { rect, colour: Color32::from_gray(grey) });
            }
            if let Some(rect) = notch {
                draw(&Prim::Fill { rect, colour: Color32::BLACK });
            }
            // The panel cuts off what is above it.
            CGContext::clip_to_rect(Some(&plain), super::super::mac::ns(look.body));
            draw_look(look);
            NSGraphicsContext::restoreGraphicsState_class();
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
                .unwrap()
                .to_vec()
        }
    }

    /// With ALFRED_MARKS_OUT set to a folder the pictures are kept there as PNG, to be looked at.
    #[test]
    fn the_capsule_draws_into_pictures() {
        let frame = Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 832.0));
        let left = Rect::from_min_size(Pos2::ZERO, vec2(547.0, 32.0));
        let right = Rect::from_min_size(pos2(733.0, 0.0), vec2(547.0, 32.0));
        let page = Rect::from_min_size(pos2(420.0, 0.0), vec2(440.0, 170.0));
        let state = |state| Event::StateChanged { state };
        let job = Event::Job {
            id: 1,
            name: "browser_task".into(),
            title: "Download last month's invoice from billing".into(),
            step: Some("Clicking Download".into()),
            end: None,
        };
        let parts =
            [("Find the prices of all three", Part::Ended(JobEnd::Done)), ("Read reviews", Part::Works)];
        let parts = Event::JobParts { id: 1, parts: parts.map(|(t, p)| (t.to_owned(), p)).to_vec() };
        let reply = Event::Transcript {
            role: Role::Alfred,
            text: "The invoice is in the side panel, under Billing. Open the last month and press Download."
                .into(),
            is_final: true,
        };
        let levels: Vec<f32> = (0..12).map(|i| 0.5 + 0.5 * (i as f32 * 0.8).sin()).collect();
        for notch in [gap(frame, 32.0, left, right), None] {
            let on = Display { frame, menu: 34.0, notch, built_in: true };
            for (name, open, events) in [
                ("idle", false, vec![state(State::Idle)]),
                ("muted", false, vec![state(State::Muted)]),
                ("listening", false, vec![state(State::Listening)]),
                ("thinking", false, vec![state(State::Thinking)]),
                ("working", false, vec![job.clone()]),
                ("reply", false, vec![state(State::Idle), reply.clone()]),
                ("open-job", true, vec![state(State::Thinking), job.clone()]),
                ("open-parts", true, vec![state(State::Idle), job.clone(), parts.clone()]),
                ("open-reply", true, vec![state(State::Speaking), reply.clone()]),
            ] {
                let mut c = Capsule::new();
                c.still = true;
                events.iter().for_each(|e| c.event(e, 0.0));
                let now = if name == "reply" { 1.0 } else { 6.0 };
                c.hover(open, Pos2::ZERO, now - 1.0);
                let (body, _) = c.step(now, &on, &text_width);
                let pointer = c.keys(body)[1].1.center();
                let look = c.paint(now, (body, notch.is_some()), pointer, &levels, &text_width);
                assert!(!look.prims.is_empty(), "{name}");
                let bytes = png(&look, notch, page);
                assert!(bytes.starts_with(b"\x89PNG"));
                if let Some(folder) = std::env::var_os("ALFRED_MARKS_OUT") {
                    let kind = if notch.is_some() { "notch" } else { "pill" };
                    std::fs::write(std::path::Path::new(&folder).join(format!("{kind}-{name}.png")), bytes)
                        .unwrap();
                }
            }
        }
    }
}
