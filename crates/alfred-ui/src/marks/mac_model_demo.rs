//! The part of --overlay-demo for molecules and wire models: they turn, rest, can be turned by hand and
//! stop while nobody can see them. It never moves the user's pointer.
use std::sync::Arc;

use alfred_core::Core;
use alfred_core::bus::Event;
use alfred_core::marks::{Body, Mark, MarkOp};
use egui::{Rect, vec2};
use objc2_app_kit::NSApplication;

use super::cards::Button;
use super::mac::{Glass, pump, text_width, tick, with};
use super::mac_demo::click;

const MOLECULE: &str = "card/molecule";
const MODEL: &str = "card/model";

/// Benzene and a cube.
fn samples() -> [(&'static str, &'static str, Body); 2] {
    let ring = |i: usize, r: f32| {
        let (s, c) = (i as f32 * std::f32::consts::FRAC_PI_3).sin_cos();
        [r * c, 0.0, r * s]
    };
    let points = (0..12).map(|i| ring(i, if i < 6 { 0.56 } else { 1.0 })).collect();
    let names = (0..12).map(|i| if i < 6 { "C" } else { "H" }.to_owned()).collect();
    let around = (0..6).map(|i| (i, (i + 1) % 6, 1 + (i % 2) as u8));
    let lines = around.chain((0..6).map(|i| (i, i + 6, 1))).collect();
    let corner = |i: usize| [0, 1, 2].map(|k| if i >> k & 1 == 0 { -0.577 } else { 0.577 });
    let edges = (0..8usize).flat_map(|a| (0..3).map(move |k| (a, a | 1 << k, 1))).filter(|l| l.0 != l.1);
    let cube = Body::Model { points: (0..8).map(corner).collect(), names: vec![], lines: edges.collect() };
    [(MOLECULE, "Benzene", Body::Model { points, names, lines }), (MODEL, "A cube", cube)]
}
fn get<R>(f: impl FnOnce(&mut Glass, f64) -> R) -> Option<R> {
    with(|g, _| {
        let now = g.core.clock.mono();
        f(g, now)
    })
}
/// Its place and what is on it.
fn card(id: &str) -> Option<(Rect, String)> {
    let one = |g: &mut Glass, now| g.scene.frames(now, &text_width).into_iter().find(|f| f.id == id);
    get(one).flatten().map(|f| (f.rect, format!("{:?}", f.prims)))
}

pub(super) fn demo_models(core: &Arc<Core>, app: &NSApplication, check: &mut dyn FnMut(&str, bool)) {
    let folder = std::env::temp_dir().join(format!("alfred-models-demo-{}", std::process::id()));
    let still = get(|g, _| {
        g.pictures.clone_from(&folder);
        g.scene.still
    }) == Some(true);
    let send = |op: MarkOp| core.bus.publish(Event::Marks { op });
    let [molecule, model] = samples();
    let show = |(id, title, body): (&str, &str, Body)| {
        let mark = Mark::Board { title: title.into(), body, beside: None };
        send(MarkOp::Put { id: id.into(), mark, secs: 60.0 });
    };
    // The next look is far away: nothing is drawn again.
    let rests = || get(|g, now| g.scene.next(now).is_none_or(|wait| wait > 5.0)) == Some(true);
    let moves = |id: &str, app: &NSApplication| {
        let was = card(id);
        pump(app, 0.4);
        was.is_some() && was != card(id)
    };

    show(molecule);
    pump(app, 2.2);
    check("a molecule is on the screen", get(|g, _| g.cards.iter().any(|c| c.id == MOLECULE)) == Some(true));
    if still {
        check("Reduce motion: it stands still", !moves(MOLECULE, app) && rests());
    } else {
        check("it turns by itself", moves(MOLECULE, app));
        let panel = get(|g, _| g.cards.first().map(|c| c.panel.clone())).flatten();
        if let Some(panel) = panel {
            panel.orderOut(None);
            pump(app, 0.4);
            let sleeps = rests();
            panel.orderFrontRegardless();
            pump(app, 0.4);
            check("it stops while it cannot be seen, then goes on", sleeps && !rests());
        }
    }
    let was = card(MOLECULE);
    get(|g, now| {
        let Some(at) = was.as_ref().map(|w| w.0.center() + vec2(0.0, 20.0)) else { return };
        g.scene.press(MOLECULE, at, now, &text_width);
        g.scene.drag(at + vec2(70.0, 40.0), now);
        g.scene.release();
    });
    tick();
    let by_hand = card(MOLECULE);
    let same_place = was.as_ref().map(|w| w.0) == by_hand.as_ref().map(|w| w.0);
    let turned = was.is_some() && was != by_hand && same_place;
    check("dragging turns it, and it stays so", turned && !moves(MOLECULE, app) && rests());

    show(model);
    pump(app, 1.8);
    check("a 3D model is on the screen", get(|g, _| g.cards.iter().any(|c| c.id == MODEL)) == Some(true));
    let turns = moves(MODEL, app);
    // Half a minute later.
    get(|g, _| g.scene.shown.iter_mut().for_each(|s| s.born -= 40.0));
    tick();
    pump(app, 0.2);
    check("after a while it rests", turns != still && !moves(MODEL, app) && rests());
    click(app, MODEL, Button::Save);
    pump(app, 1.0);
    let files = std::fs::read_dir(&folder).into_iter().flatten().flatten();
    let pictures = files.filter(|f| std::fs::read(f.path()).is_ok_and(|b| b.starts_with(b"\x89PNG"))).count();
    check("it is saved as a picture", pictures == 1);
    let _ = std::fs::remove_dir_all(&folder); // our own, made above
    send(MarkOp::Clear { group: String::new() });
    pump(app, 0.5);
    check("and both go", get(|g, _| g.cards.is_empty()) == Some(true));
}

#[cfg(test)]
mod tests {
    use super::super::mac_cards::png;
    use super::super::scene::Scene;
    use super::*;
    use egui::Pos2;

    /// With ALFRED_MARKS_OUT set to a folder the pictures are kept there as PNG, to be looked at.
    #[test]
    fn molecules_and_models_draw_into_a_picture() {
        for (_, title, body) in samples() {
            let mut s = Scene::default();
            s.screens = vec![Rect::from_min_size(Pos2::ZERO, vec2(1710.0, 1112.0))];
            let mark = Mark::Board { title: title.into(), body, beside: None };
            s.apply(MarkOp::Put { id: "card/a".into(), mark, secs: 60.0 }, 0.0, Pos2::ZERO);
            s.arrange(0.0, Pos2::ZERO, &text_width);
            let frame = s.frames(4.0, &text_width).remove(0);
            let bytes = png(&frame.prims, frame.rect).unwrap();
            assert!(bytes.starts_with(b"\x89PNG"));
            if let Some(folder) = std::env::var_os("ALFRED_MARKS_OUT") {
                std::fs::write(std::path::Path::new(&folder).join(format!("model-{title}.png")), bytes)
                    .unwrap();
            }
        }
    }
}
