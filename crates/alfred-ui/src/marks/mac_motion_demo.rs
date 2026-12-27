//! The part of --overlay-demo for what moves on and around the cards, and for game mode. The game is
//! pretended: no app is started, and the user's pointer is never moved.
use std::sync::Arc;

use alfred_core::Core;
use alfred_core::bus::{Event, State};
use alfred_core::job::JobEnd;
use alfred_core::marks::{Area, Mark, MarkOp};
use egui::{Pos2, Rect, pos2, vec2};
use objc2_app_kit::NSApplication;

use super::draw::{LIT, Prim};
use super::game::sides;
use super::mac::{Glass, pump, text_width, tick, with};
use super::mac_demo::samples;
use super::orb::radius;

const CARD: &str = "card/flow";

fn get<R>(f: impl FnOnce(&mut Glass, f64) -> R) -> Option<R> {
    with(|g, _| {
        let now = g.core.clock.mono();
        f(g, now)
    })
}
fn card() -> Option<Rect> {
    get(|g, now| g.scene.frames(now, &text_width).into_iter().find(|f| f.id == CARD).map(|f| f.rect))
        .flatten()
}
fn picture() -> String {
    get(|g, now| {
        format!("{:?}", g.scene.frames(now, &text_width).into_iter().map(|f| f.prims).collect::<Vec<_>>())
    })
    .unwrap_or_default()
}
fn cross() -> Option<Pos2> {
    get(|g, now| g.scene.cursor_at(now)).flatten()
}
fn near(a: Option<Pos2>, b: Pos2) -> bool {
    a.is_some_and(|a| a.distance(b) < 12.0)
}

pub(super) fn demo_motion(
    core: &Arc<Core>,
    app: &NSApplication,
    under: &dyn Fn(Pos2) -> Vec<isize>,
    check: &mut dyn FnMut(&str, bool),
) {
    let tell = |e: Event| core.bus.publish(e);
    let send = |op: MarkOp| tell(Event::Marks { op });
    let state = |state| tell(Event::StateChanged { state });
    let screen = crate::mac::screens().first().copied().unwrap_or(Rect::ZERO);
    let pointer = screen.center() + vec2(0.0, 200.0);
    let still = get(|g, _| {
        (g.on, g.stand_in, g.orb.radius) = (true, Some(pointer), radius("medium"));
        g.orb.clear();
        g.scene.still
    });
    let still = still == Some(true);
    state(State::Idle);
    pump(app, 0.1);

    let Some((_, title, body)) = samples().into_iter().find(|s| s.0 == CARD) else { return };
    let mark = Mark::Board { title: title.into(), body, beside: None };
    send(MarkOp::Put { id: CARD.into(), mark, secs: 60.0 });
    let mut seen = vec![];
    for _ in 0..45 {
        pump(app, 0.02);
        seen.push((cross(), card()));
    }
    let full = card().unwrap_or(Rect::ZERO);
    let sizes: Vec<Rect> = seen.iter().filter_map(|s| s.1).collect();
    if still {
        check(
            "Reduce motion: a card is there at once",
            sizes.iter().all(|r| *r == full) && cross().is_none(),
        );
    } else {
        let came = seen.iter().any(|s| near(s.0, full.min)) && seen.iter().any(|s| near(s.0, full.max));
        let grew = sizes.first().is_some_and(|r| r.width() < full.width())
            && sizes.windows(2).all(|r| r[0].min == full.min && r[1].contains_rect(r[0]));
        check("the crosshair pulls a card open from its corner", came && grew);
    }

    pump(app, 1.0);
    let mut pictures = std::collections::HashSet::new();
    for _ in 0..80 {
        pump(app, 0.05);
        pictures.insert(picture());
    }
    let rests = picture();
    pump(app, 0.5);
    let sleeps = get(|g, now| g.scene.next(now).is_some_and(|wait| wait > 5.0)) == Some(true);
    let ran = if still { pictures.len() == 1 } else { pictures.len() > 20 };
    let name = if still {
        "Reduce motion: no dots run along the arrows"
    } else {
        "dots run along the arrows, then the card rests"
    };
    check(name, ran && sleeps && rests == picture());

    let job = |step: Option<&str>, end| {
        let (name, title) = ("browser_task".into(), "Find the invoice".into());
        tell(Event::Job { id: 90, name, title, step: step.map(Into::into), end });
    };
    let place = pos2(screen.min.x + 120.0, screen.max.y - 200.0);
    let ring = |x: f32| {
        let at = Area { x: place.x + x, y: place.y, w: 90.0, h: 30.0 };
        send(MarkOp::Put { id: "task/ring".into(), mark: Mark::Ring { at, tag: String::new() }, secs: 3.0 });
    };
    let there = |x: f32| cross().is_some_and(|c| c.distance(place + vec2(x + 45.0, 15.0)) < 90.0);
    let waits = || get(|g, _| g.scene.waits()).flatten().is_some();
    // The middle of the orb is lit; its bubble and pills lie beside it.
    let orb = || {
        let lit = |p: &Prim| matches!(p, Prim::Cells { at, size: LIT, .. } if at.contains(&(0, 0)));
        get(|g, _| g.orb_panel.as_ref().is_some_and(|o| o.canvas.picture().iter().any(lit))) == Some(true)
    };
    job(Some("Opening example.com"), None);
    ring(0.0);
    pump(app, 1.3);
    let first = waits() && there(0.0);
    // A step that points at nothing, as Pointing::show sends it.
    send(MarkOp::Clear { group: "task/ring".into() });
    pump(app, 0.5);
    let first = first && waits() && there(0.0);
    let back = orb();
    ring(240.0);
    pump(app, 0.2);
    let moves = !waits();
    let left = !orb();
    pump(app, 1.2);
    let second = waits() && there(240.0);
    send(MarkOp::Clear { group: "task/".into() });
    pump(app, 0.4);
    let gone = cross().is_none();
    state(State::Thinking);
    send(MarkOp::Step { id: CARD.into(), nodes: vec![1] });
    pump(app, 0.7);
    let walks = waits() && cross().is_some_and(|c| full.expand(36.0).contains(c));
    state(State::Listening);
    if still {
        check("Reduce motion: no thinking dots", !first && !second && !walks);
    } else {
        check("thinking dots wait at the crosshair between two steps", first && moves && second && gone);
        check("and at the box of a walkthrough", walks);
        check("the orb is back at the pointer while they wait", back && left);
    }

    pump(app, 0.8);
    let before = card();
    let follows = |g: &mut Glass, _: f64| g.orb.at.distance(g.stand_in.unwrap_or_default()) < 45.0;
    let game = |on: Option<Rect>| {
        get(|g, _| (g.pretend, g.game_at) = (on, f64::NEG_INFINITY));
        tick();
        pump(app, 0.8);
    };
    let near_before = get(follows) == Some(true);
    game(Some(screen));
    let parked = get(|g, _| g.orb.at).unwrap_or_default();
    get(|g, _| g.stand_in = Some(screen.center()));
    tick();
    pump(app, 0.5);
    let edge = parked.x < screen.min.x + 45.0 && screen.contains(parked);
    check("in a game the orb parks at the edge", near_before && edge && get(|g, _| g.orb.at) == Some(parked));
    let panel = get(|g, _| g.scene.panel).flatten();
    let aside = |r: Rect| sides(screen).iter().any(|s| s.expand(3.0).contains_rect(r));
    check(
        "cards and the job panel keep out of the middle",
        card().is_some_and(aside) && panel.is_some_and(aside),
    );
    let ours = || {
        let small = |g: &Glass| {
            g.orb_panel.iter().chain(&g.jobs_panel).map(|p| p.panel.windowNumber()).collect::<Vec<_>>()
        };
        get(|g, _| g.cards.iter().map(|c| c.panel.windowNumber()).chain(small(g)).collect::<Vec<_>>())
            .unwrap_or_default()
    };
    let clicks = |r: Option<Rect>| r.is_some_and(|r| under(r.center()).iter().any(|n| ours().contains(n)));
    check("and nothing takes a click", ours().len() == 3 && !clicks(card()) && !clicks(panel));
    game(None);
    let back = card() == before && clicks(card()) && clicks(panel) && get(follows) == Some(true);
    check("after the game all is as before", back);

    job(None, Some(JobEnd::Stopped));
    send(MarkOp::Clear { group: String::new() });
    state(State::Idle);
    get(|g, _| g.orb.clear());
    pump(app, 4.0);
    let gone = |g: &mut Glass, _: f64| g.cards.is_empty() && g.orb_panel.is_none() && g.jobs_panel.is_none();
    check("and all of it goes", get(gone) == Some(true));
}

#[cfg(test)]
mod tests {
    use super::super::mac_cards::png;
    use super::super::scene::{Scene, View};
    use super::*;
    use egui::Color32;

    /// With ALFRED_MARKS_OUT set to a folder the pictures are kept there as PNG, to be looked at.
    #[test]
    fn what_moves_draws_into_pictures() {
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 832.0));
        let (_, title, body) = samples().remove(0);
        let mut s = Scene::default();
        (s.screens, s.busy) = (vec![screen], true);
        let mark = Mark::Board { title: title.into(), body, beside: None };
        s.apply(MarkOp::Put { id: CARD.into(), mark, secs: 60.0 }, 0.0, screen.center());
        s.arrange(0.0, Pos2::ZERO, &text_width);
        let half = screen.with_max_x(850.0);
        let page = [(screen, Color32::from_gray(40)), (half, Color32::WHITE)];
        let page = page.map(|(rect, colour)| Prim::Fill { rect, colour });
        for (name, now) in [("opens", 0.42), ("runs", 2.4), ("waits", 11.0)] {
            if name == "waits" {
                s.apply(MarkOp::Step { id: CARD.into(), nodes: vec![1] }, 10.0, Pos2::ZERO);
            }
            s.arrange(now, Pos2::ZERO, &text_width);
            let view = View { screen, active: true, levels: &[], text_width: &text_width };
            let card = s.frames(now, &text_width).into_iter().flat_map(|f| f.prims).collect();
            let all = [page.to_vec(), card, s.paint(now, &view, false)].concat();
            s.next(now);
            let bytes = png(&all, screen).unwrap();
            assert!(bytes.starts_with(b"\x89PNG"));
            if let Some(folder) = std::env::var_os("ALFRED_MARKS_OUT") {
                std::fs::write(std::path::Path::new(&folder).join(format!("motion-{name}.png")), bytes)
                    .unwrap();
            }
        }
    }
}
