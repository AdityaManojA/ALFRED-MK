//! The part of --overlay-demo for the orb, its bubble, the pills and the job panel. It has a pointer of
//! its own: the user's is never moved.
use std::sync::Arc;

use alfred_core::Core;
use alfred_core::bus::{Event, EventKind, Role, State};
use alfred_core::job::JobEnd;
use alfred_core::marks::MarkOp;
use egui::{Pos2, Rect, pos2, vec2};
use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType, NSWindowSharingType};
use objc2_foundation::NSPoint;

use super::mac::{Glass, glazing, pump, tick, with};
use super::orb::radius;

fn get<R>(f: impl FnOnce(&mut Glass) -> R) -> Option<R> {
    with(|g, _| f(g))
}
fn point(app: &NSApplication, at: Pos2) {
    get(|g| g.stand_in = Some(at));
    tick();
    pump(app, 0.8);
}
/// Where the panel of the orb is, in AppKit's points.
fn frame() -> Option<objc2_foundation::NSRect> {
    get(|g| g.orb_panel.as_ref().map(|p| p.panel.frame())).flatten()
}

pub(super) fn demo_orb(
    core: &Arc<Core>,
    app: &NSApplication,
    under: &dyn Fn(Pos2) -> Vec<isize>,
    check: &mut dyn FnMut(&str, bool),
) {
    let tell = |e: Event| core.bus.publish(e);
    let state = |s: State| tell(Event::StateChanged { state: s });
    let said = |role, text: &str, is_final| tell(Event::Transcript { role, text: text.into(), is_final });
    let job = |id, name: &str, step: Option<&str>, end| {
        let title = "Find the invoice".into();
        tell(Event::Job { id, name: name.into(), title, step: step.map(Into::into), end });
    };
    let screen = crate::mac::screens().first().copied().unwrap_or(Rect::ZERO);
    get(|g| {
        g.on = true;
        g.orb.radius = radius("medium");
        g.orb.clear();
    });

    point(app, screen.center());
    pump(app, 0.5);
    check("no orb while nothing goes on", frame().is_none());
    state(State::Listening);
    for words in ["Where", "Where do I", "Where do I find the invoice"] {
        said(Role::User, words, false);
        core.meter.set_mic(0.6);
        pump(app, 0.3);
    }
    let up = || get(|g| g.orb_panel.as_ref().is_some_and(|p| p.panel.isVisible())) == Some(true);
    check(
        "the orb is beside the pointer",
        up() && { get(|g| g.orb.at.distance(screen.center()) < 45.0) == Some(true) },
    );
    let shown = || get(|g| g.orb_panel.as_ref().map(|p| p.canvas.words())).flatten().unwrap_or_default();
    check("the user's words are in its bubble", shown().contains("Where do I find the invoice"));
    let number = get(|g| g.orb_panel.as_ref().map(|p| p.panel.windowNumber())).flatten();
    let bubble = get(|g| g.orb.bubble_box()).flatten();
    check(
        "clicks go through the bubble",
        number.zip(bubble).is_some_and(|(n, b)| !under(b.center()).contains(&n)),
    );
    let first = frame();
    point(app, screen.center() + vec2(-200.0, -120.0));
    check("the orb follows the pointer", first.is_some() && first != frame());
    point(app, pos2(screen.max.x - 10.0, screen.center().y));
    check("at the right edge it changes sides", get(|g| g.orb.left) == Some(true));
    point(app, pos2(screen.center().x, screen.max.y - 10.0));
    check("at the bottom the bubble goes up", get(|g| g.orb.up) == Some(true));
    point(app, screen.center());

    core.meter.set_mic(0.0);
    said(Role::User, "Where do I find the invoice?", true);
    state(State::Thinking);
    pump(app, 0.8);
    let small = get(|g| g.orb.bubble_box()).flatten().is_some_and(|r| r.width() < 60.0);
    check("three dots while he thinks", small && shown().is_empty());
    state(State::Speaking);
    let reply = "It is in the side panel, under Billing. Open the last month and press Download.";
    said(Role::Alfred, reply, false);
    core.meter.set_out(0.5);
    pump(app, 1.0);
    let half = shown().len();
    said(Role::Alfred, reply, true);
    core.meter.set_out(0.0);
    state(State::Idle);
    pump(app, 1.2);
    check("the reply is typed", half > 5 && half < shown().len() && shown().contains("Download"));
    state(State::Speaking);
    said(Role::Alfred, &reply.repeat(4), false);
    pump(app, 0.5);
    tell(Event::Interrupt);
    state(State::Idle);
    pump(app, 0.5);
    check("Stop ends the reply", get(|g| g.orb.bubble_box()) == Some(None));

    job(1, "web_search", None, None);
    pump(app, 1.0);
    let spinning = get(|g| g.orb_panel.as_ref().map(|p| p.canvas.picture())).flatten();
    check("a pill spins while a tool runs", shown().contains("Searching the web") && spinning.is_some());
    job(1, "web_search", None, Some(JobEnd::Done));
    pump(app, 0.5);
    let ended = get(|g| g.orb_panel.as_ref().map(|p| p.canvas.picture())).flatten();
    pump(app, 0.3);
    let rests = get(|g| g.orb_panel.as_ref().map(|p| p.canvas.words())).flatten();
    check("then it has a tick", ended.is_some() && ended != spinning && rests == Some(shown()));

    let (heard, _keep) = core.bus.channel(&[EventKind::StopJob]);
    job(2, "browser_task", Some("Opening example.com"), None);
    pump(app, 1.2);
    let panel = |g: &mut Glass| Some((g.jobs_panel.as_ref()?.panel.clone(), g.scene.panel?));
    let found = get(panel).flatten();
    let there = |r: Rect| r.min.x > screen.center().x && r.min.y < screen.min.y + 60.0;
    check(
        "a job has a panel at the top right",
        found.as_ref().is_some_and(|f| f.0.isVisible() && there(f.1)),
    );
    let words = || get(|g| g.jobs_panel.as_ref().map(|p| p.canvas.words())).flatten().unwrap_or_default();
    check(
        "it shows the step and the time",
        words().contains("Opening example.com") && words().contains("0:01"),
    );
    if let Some((panel, at)) = &found {
        let n = panel.windowNumber();
        check("the job panel takes clicks", under(at.center()).contains(&n));
        tell(Event::Marks { op: MarkOp::Through });
        pump(app, 0.12);
        check("a click of ALFRED's own goes through it", !under(at.center()).contains(&n));
        pump(app, 1.2);
        for _ in 0..2 {
            let Some(p) = get(|g| g.jobs.button(*at, g.core.clock.mono())).flatten() else { break };
            let place = NSPoint::new((p.x - at.min.x).into(), (at.max.y - p.y).into());
            let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                NSEventType::LeftMouseDown, place, NSEventModifierFlags::empty(), 0.0, n, None, 0, 1, 1.0,
            );
            if let Some(event) = event {
                panel.sendEvent(&event);
            }
            pump(app, 0.5);
        }
    }
    let asked: Vec<Event> = heard.try_iter().collect();
    check("Stop, pressed twice, asks for the end of that job", asked == [Event::StopJob { id: 2 }]);
    job(2, "browser_task", None, Some(JobEnd::Stopped));
    pump(app, 0.4);
    check("and the panel says so", words().contains("Stopped"));
    pump(app, 4.2);
    let gone = |g: &mut Glass| g.orb_panel.is_none() && g.jobs_panel.is_none();
    check("orb, pill and panel are gone when all is done", get(gone) == Some(true));
    // The demo itself can be photographed, so this looks at a panel as the running app makes it.
    let hidden = with(|_, mtm| {
        let at = objc2_foundation::NSRect::new(NSPoint::ZERO, objc2_foundation::NSSize::new(9.0, 9.0));
        let panel = glazing(mtm, at, false, false);
        let none = panel.sharingType() == NSWindowSharingType::None;
        panel.close();
        none
    });
    check("screenshots leave such panels out", hidden == Some(true));
}

#[cfg(test)]
mod tests {
    use super::super::draw::Prim;
    use super::super::jobs::Jobs;
    use super::super::mac::text_width;
    use super::super::mac_cards::png;
    use super::super::orb::{Companion, Look};
    use super::*;
    use alfred_core::job::Part;
    use alfred_ui_kit::theme;
    use egui::Color32;

    /// With ALFRED_MARKS_OUT set to a folder the pictures are kept there as PNG, to be looked at.
    fn keep(name: &str, prims: &[Prim], rect: Rect) {
        let half = Rect::from_min_max(rect.min, pos2(rect.center().x, rect.max.y));
        let page = [(rect, Color32::from_gray(40)), (half, theme::WHITE)];
        let page = page.map(|(rect, colour)| Prim::Fill { rect, colour });
        let bytes = png(&[&page[..], prims].concat(), rect).unwrap();
        assert!(bytes.starts_with(b"\x89PNG"));
        if let Some(folder) = std::env::var_os("ALFRED_MARKS_OUT") {
            std::fs::write(std::path::Path::new(&folder).join(format!("orb-{name}.png")), bytes).unwrap();
        }
    }

    #[test]
    fn the_orb_and_the_jobs_draw_into_pictures() {
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1710.0, 1112.0));
        let say = |role, text: &str| Event::Transcript { role, text: text.into(), is_final: false };
        let state = |state| Event::StateChanged { state };
        let work = |step: Option<&str>, end| Event::Job {
            id: 1,
            name: if step.is_some() { "browser_task" } else { "web_search" }.into(),
            title: "Download last month's invoice from the billing page".into(),
            step: step.map(Into::into),
            end,
        };
        let long = "The invoice is in the side panel, under Billing. ".repeat(9);
        let levels: Vec<f32> = (0..24).map(|i| 0.5 + 0.5 * (i as f32 * 0.8).sin()).collect();
        for (name, size, events) in [
            (
                "words",
                "medium",
                vec![state(State::Listening), say(Role::User, "Where do I find the invoice")],
            ),
            ("dots", "large", vec![state(State::Thinking)]),
            ("reply", "medium", vec![state(State::Speaking), say(Role::Alfred, "It is under Billing.")]),
            ("long", "small", vec![state(State::Speaking), say(Role::Alfred, long.trim())]),
            ("spins", "medium", vec![work(None, None)]),
            ("tick", "medium", vec![work(None, None), work(None, Some(JobEnd::Done))]),
        ] {
            let mut c = Companion::default();
            c.radius = radius(size);
            for (i, e) in events.iter().enumerate() {
                c.event(e, 11.0 + 0.9 * i as f64, &text_width);
                c.step(11.0 + 0.9 * i as f64, screen.center(), &[screen], true);
            }
            for i in 0..=30 {
                c.step(
                    12.0 + f64::from(i) * if name == "long" { 0.8 } else { 0.03 },
                    screen.center(),
                    &[screen],
                    true,
                );
            }
            let now = if name == "long" { 36.0 } else { 12.9 };
            let look = Look {
                levels: &levels,
                voice: 0.6,
                hint: "ctrl+space ends this",
                away: false,
                measure: &text_width,
            };
            let (prims, rect) = c.paint(now, &look);
            assert!(!prims.is_empty(), "{name}");
            keep(name, &prims, rect);
        }
        let mut jobs = Jobs::default();
        jobs.event(&work(Some("Clicking Download the invoice for the last month"), None), 0.0);
        let second = |step: &str, end| Event::Job {
            id: 2,
            name: "app_task".into(),
            title: "Make a note of the total".into(),
            step: Some(step.into()),
            end,
        };
        jobs.event(&second("Starting", None), 0.0);
        jobs.event(&second("The note Invoice is in Notes.", Some(JobEnd::Done)), 60.0);
        let at = jobs.place(screen, &[]).unwrap();
        keep("jobs", &jobs.paint(61.0, at, &text_width), at);
        let mut jobs = Jobs::default();
        let step = Some("2 of 4: Compare the three laptops".into());
        let title = "Compare three laptops, pick one and write me a note".into();
        jobs.event(&Event::Job { id: 3, name: "delegate_task".into(), title, step, end: None }, 0.0);
        let parts = [
            ("Find the prices of all three", Part::Ended(JobEnd::Done)),
            ("Read what reviews say of each of them", Part::Works),
            ("Look up the battery life", Part::Ended(JobEnd::Failed)),
            ("Weigh them against each other", Part::Waits),
        ];
        jobs.event(&Event::JobParts { id: 3, parts: parts.map(|(t, p)| (t.to_owned(), p)).to_vec() }, 0.0);
        jobs.event(&Event::JobModel { id: 3, model: "gemini-3.5-flash-lite".into() }, 0.0);
        let at = jobs.place(screen, &[]).unwrap();
        keep("parts", &jobs.paint(61.0, at, &text_width), at);
    }
}
