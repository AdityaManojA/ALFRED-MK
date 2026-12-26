//! The orb: a faint emblem, a wireframe globe and a level ring.
use std::f32::consts::TAU;

use alfred_core::bus::State;
use alfred_ui_kit::theme;
use egui::{Color32, Painter, Pos2, Rect, Stroke, TextureHandle, pos2, vec2};

/// 30 Hz, and only while speaking or listening.
pub(crate) const TICK_S: f64 = 0.033;

pub(crate) fn animated(state: State) -> bool {
    matches!(state, State::Speaking | State::Listening)
}
pub(crate) fn globe_radius(width: f32, height: f32) -> f32 {
    (0.32 * width.min(height)).clamp(40.0, 160.0)
}
/// `c` faded towards the background; opaque, so overlapping lines do not add up.
fn blend(c: Color32, a: f32) -> Color32 {
    theme::BG.lerp_to_gamma(c, a.clamp(0.0, 1.0))
}

#[derive(Default)]
pub(crate) struct Orb {
    amp: f32,
    phase: f32,
    last: Option<f64>,
    pub(crate) emblem: Option<TextureHandle>,
}

impl Orb {
    /// The smoothed level, 0 to 1.
    pub(crate) fn level(&self) -> f32 {
        self.amp
    }
    /// Moves the animation on. Extra passes (a mouse move) do not speed it up.
    pub(crate) fn advance(&mut self, now: f64, state: State, mic: f32, out: f32) {
        if !animated(state) {
            (self.amp, self.last) = (0.0, None);
            return;
        }
        let dt = now - *self.last.get_or_insert(now);
        if dt < TICK_S * 0.9 {
            return;
        }
        self.last = Some(now);
        let raw = if state == State::Speaking { out } else { mic };
        let raw = if raw.is_finite() { raw.clamp(0.0, 1.0) } else { 0.0 };
        self.amp += (raw - self.amp) * 0.45;
        self.phase += dt.min(0.10) as f32 * (1.0 + self.amp * 3.5); // spins faster with the voice
    }

    pub(crate) fn paint(&self, p: &Painter, area: Rect, state: State) {
        let (c, r, amp) = (area.center(), globe_radius(area.width(), area.height()), self.amp);
        let sleeping = state == State::Sleeping;
        let main = match state {
            State::Sleeping | State::Offline => theme::PRI_DIM,
            State::Muted => theme::MUTED_C,
            _ => theme::PRI,
        };
        if let Some(t) = &self.emblem {
            let size = t.resolution_vec2() * (r * 1.2 / t.resolution_vec2().max_elem().max(1.0));
            let tint = Color32::WHITE.gamma_multiply(0.35 + 0.10 * (self.phase * 3.0).sin());
            let uv = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
            p.image(t.id(), Rect::from_center_size(c, size), uv, tint);
        }
        if amp > 0.02 {
            let ring = r * (1.10 + 0.14 * amp);
            p.circle_stroke(c, ring, Stroke::new(1.0 + 2.0 * amp, blend(main, 0.25 + 0.60 * amp)));
        }
        p.circle_stroke(c, r, Stroke::new(2.2, blend(main, 0.38 + 0.28 * amp)));
        p.circle_stroke(c, r, Stroke::new(1.2, blend(main, 0.88)));

        let globe = Globe::new(c, r, self.phase);
        let (rings, samples, meridians) = if sleeping { (3, 36, 4) } else { (4, 40, 6) };
        let (wire, dim) = (blend(main, 0.70 + 0.30 * amp), blend(main, 0.15));
        let step = 140.0 / (rings - 1) as f32;
        for i in 0..rings {
            let lat = -70.0 + i as f32 * step;
            let equator = lat.abs() < step * 0.45;
            let points = (0..=samples).map(|k| (lat, k as f32 * 360.0 / samples as f32));
            for (n, (line, front)) in globe.lines(points).enumerate() {
                if front {
                    p.line_segment(line, Stroke::new(if equator { 1.6 } else { 1.3 }, wire));
                } else if !equator || n % 2 == 0 {
                    p.line_segment(line, Stroke::new(0.9, dim)); // the far equator is dotted
                }
            }
        }
        for m in 0..meridians {
            let lon = m as f32 * 360.0 / meridians as f32;
            let points = (0..=28).map(|k| (-85.0 + k as f32 * 170.0 / 28.0, lon));
            for (line, front) in globe.lines(points) {
                let (width, a) = if front { (1.2, 0.65 + 0.30 * amp) } else { (0.8, 0.12) };
                p.line_segment(line, Stroke::new(width, blend(main, a)));
            }
        }
    }
}

/// A unit sphere turned by the phase and projected onto the screen.
struct Globe {
    centre: Pos2,
    r: f32,
    yaw: (f32, f32),
    pitch: (f32, f32),
}
impl Globe {
    fn new(centre: Pos2, r: f32, phase: f32) -> Self {
        let pitch = (22.0 + 4.0 * (phase * 0.18).sin()).to_radians();
        Self { centre, r, yaw: ((phase * 0.30) % TAU).sin_cos(), pitch: pitch.sin_cos() }
    }
    /// The point on screen, and its depth (positive is in front).
    fn project(&self, (lat, lon): (f32, f32)) -> (Pos2, f32) {
        let ((sin_lat, cos_lat), (sin_lon, cos_lon)) =
            (lat.to_radians().sin_cos(), lon.to_radians().sin_cos());
        let (x, y, z) = (cos_lat * sin_lon, -sin_lat, cos_lat * cos_lon);
        let ((sin_y, cos_y), (sin_p, cos_p)) = (self.yaw, self.pitch);
        let (x, z) = (x * cos_y + z * sin_y, z * cos_y - x * sin_y);
        (self.centre + self.r * vec2(x, y * cos_p - z * sin_p), y * sin_p + z * cos_p)
    }
    fn lines(&self, points: impl Iterator<Item = (f32, f32)>) -> impl Iterator<Item = ([Pos2; 2], bool)> {
        let mut last = None;
        points.filter_map(move |at| {
            let b = self.project(at);
            let a = last.replace(b)?;
            Some(([a.0, b.0], a.1 + b.1 >= 0.0))
        })
    }
}

/// Greys and shrinks the emblem file. Runs on a worker.
pub(crate) fn load_emblem(path: &std::path::Path) -> Option<egui::ColorImage> {
    let image = image::open(path).map_err(|e| log::warn!("no emblem: {e}")).ok()?;
    let grey = image.thumbnail(384, 384).to_luma_alpha8();
    let size = [grey.width() as usize, grey.height() as usize];
    let pixels = grey.pixels().map(|p| Color32::from_rgba_unmultiplied(p[0], p[0], p[0], p[1])).collect();
    Some(egui::ColorImage::new(size, pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radius_is_clamped() {
        let sizes = [(100.0, 100.0), (400.0, 300.0), (2000.0, 900.0)];
        assert_eq!(sizes.map(|(w, h)| globe_radius(w, h)), [40.0, 96.0, 160.0]);
    }

    #[test]
    fn moves_only_while_speaking_or_listening() {
        let still = [
            State::Offline,
            State::Initialising,
            State::Idle,
            State::Thinking,
            State::Sleeping,
            State::Muted,
        ];
        assert!(still.iter().all(|s| !animated(*s)));
        let mut orb = Orb::default();
        orb.advance(0.0, State::Listening, 1.0, 0.0);
        orb.advance(0.01, State::Listening, 1.0, 0.0); // too early: a mouse move, not a tick
        assert_eq!(orb.level(), 0.0);
        orb.advance(0.04, State::Listening, 1.0, 0.0);
        orb.advance(0.08, State::Listening, 1.0, 0.0);
        assert!(orb.level() > 0.6 && orb.phase > 0.0);
        orb.advance(0.12, State::Speaking, 1.0, 0.0); // the voice, not the microphone
        assert!(orb.level() < 0.5);
        orb.advance(0.16, State::Speaking, 0.0, f32::NAN);
        assert!(orb.level().is_finite());
        orb.advance(0.2, State::Idle, 1.0, 1.0);
        assert_eq!((orb.level(), orb.last), (0.0, None));
    }

    #[test]
    fn the_globe_stays_inside_its_circle() {
        let g = Globe::new(pos2(50.0, 60.0), 40.0, 3.7);
        for lat in (-85..=85).step_by(5) {
            for lon in (0..360).step_by(15) {
                let (p, depth) = g.project((lat as f32, lon as f32));
                assert!(p.distance(g.centre) <= 40.01 && depth.abs() <= 1.001);
            }
        }
        let ring: Vec<_> = g.lines((0..=40).map(|k| (0.0, k as f32 * 9.0))).collect();
        let front = ring.iter().filter(|l| l.1).count();
        assert!(ring.len() == 40 && (15..=25).contains(&front));
    }

    #[test]
    fn the_emblem_is_grey_and_small() {
        let bed = alfred_core::testkit::TestBed::new();
        let image = load_emblem(&bed.core.paths.emblem_file()).unwrap();
        assert!(image.resolution()[0].max(image.resolution()[1]) == 384);
        assert!(image.pixels().iter().all(|c| c.r() == c.g() && c.g() == c.b()));
        assert!(load_emblem(&bed.dir.join("none.png")).is_none());
    }
}
