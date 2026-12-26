//! ImageView: one picture scaled to fit, with its caption.
use std::sync::{Arc, mpsc};

use alfred_core::Core;
use alfred_core::bus::{Event, EventKind, Subscription};
use alfred_core::text::elide;
use alfred_ui_kit::Overlay;
use egui::{
    Align, Align2, ColorImage, Context, Layout, Order, Rect, TextureHandle, TextureOptions, Ui, Vec2, vec2,
};
use image::{DynamicImage, ImageDecoder, ImageReader, Limits};

use crate::{area, dim, keep_order, layer, panel};

/// Never hold a camera-sized bitmap in memory.
const MAX_DECODE: (u32, u32) = (1920, 1440);

/// Reads, shrinks and turns a picture upright. Slow: workers only.
pub(crate) fn decode(path: &str) -> image::ImageResult<ColorImage> {
    let mut decoder = ImageReader::open(path)?.with_guessed_format()?.into_decoder()?;
    // into_decoder() skips this check: a small file can claim a picture of many gigabytes.
    Limits::default().reserve(decoder.total_bytes())?;
    let turn = decoder.orientation()?;
    let mut picture = DynamicImage::from_decoder(decoder)?;
    if picture.width() > MAX_DECODE.0 || picture.height() > MAX_DECODE.1 {
        picture = picture.thumbnail(MAX_DECODE.0, MAX_DECODE.1);
    }
    picture.apply_orientation(turn);
    let rgba = picture.into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}

/// Largest size with the same aspect that fits the box. Never enlarges.
fn fit_size(size: Vec2, room: Vec2) -> Vec2 {
    if size.x <= 0.0 || size.y <= 0.0 {
        return Vec2::ZERO;
    }
    let scale = (room.x.max(1.0) / size.x).min(room.y.max(1.0) / size.y).min(1.0);
    (size * scale).floor().max(Vec2::splat(1.0))
}

struct Decoded {
    nth: u64,
    picture: Option<ColorImage>,
    caption: String,
}
struct Shown {
    picture: Option<TextureHandle>,
    caption: String,
}

pub struct ImageView {
    core: Arc<Core>,
    rx: mpsc::Receiver<Event>,
    _sub: Subscription,
    layer: egui::LayerId,
    done: (mpsc::Sender<Decoded>, mpsc::Receiver<Decoded>),
    /// The newest request; an older picture that is decoded later is dropped.
    nth: u64,
    shown: Option<Shown>,
    frosted: bool,
}
impl ImageView {
    pub fn new(core: &Arc<Core>) -> Self {
        let (rx, _sub) = core.bus.channel(&[EventKind::ShowImage, EventKind::CloseImage]);
        Self {
            core: core.clone(),
            rx,
            _sub,
            layer: layer(Order::Middle, "image"),
            done: mpsc::channel(),
            nth: 0,
            shown: None,
            frosted: true,
        }
    }
    fn load(&self, ctx: &Context, path: String, caption: String, count: String) {
        let (nth, tx, ctx) = (self.nth, self.done.0.clone(), ctx.clone());
        let job = move || {
            let picture = decode(&path).inspect_err(|e| log::warn!("image.failed {e}")).ok();
            let caption = if picture.is_some() { caption } else { "I could not open that image.".into() };
            let parts: Vec<_> = [count, caption].into_iter().filter(|t| !t.is_empty()).collect();
            let _ = tx.send(Decoded { nth, picture, caption: elide(&parts.join(": "), 160) });
            ctx.request_repaint();
        };
        self.core.workers.spawn("image", Box::new(job));
    }
}
impl Overlay for ImageView {
    fn logic(&mut self, ctx: &Context) {
        while let Ok(event) = self.rx.try_recv() {
            self.nth += 1;
            match event {
                Event::ShowImage { path, caption, index, total } => {
                    let count = if total > 1 { format!("{} of {total}", index + 1) } else { String::new() };
                    self.load(ctx, path, caption, count);
                }
                _ => self.shown = None,
            }
        }
        for d in self.done.1.try_iter().filter(|d| d.nth == self.nth) {
            let picture = d.picture.map(|p| ctx.load_texture("picture", p, TextureOptions::LINEAR));
            self.shown = Some(Shown { picture, caption: d.caption });
            self.frosted = self.core.config.flag("ui_frosted");
        }
        keep_order(ctx, self.layer, self.visible());
    }
    fn visible(&self) -> bool {
        self.shown.is_some()
    }
    fn show(&mut self, ui: &mut Ui, within: Rect) {
        let Some(shown) = &self.shown else { return };
        let room = within.size() - vec2(104.0, 110.0);
        let size = shown.picture.as_ref().map_or(Vec2::ZERO, |p| fit_size(p.resolution_vec2(), room));
        let width = size.x.max(280.0) + 30.0;
        let close = area(self.layer, "Picture", within)
            .pivot(Align2::CENTER_CENTER)
            .fixed_pos(within.center())
            .show(ui.ctx(), |ui| {
                panel(ui, self.frosted, width, |ui| {
                    if let Some(p) = &shown.picture {
                        ui.vertical_centered(|ui| {
                            ui.add(egui::Image::new((p.id(), size)).alt_text(&shown.caption));
                        });
                    }
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let close = ui.button("Close").clicked();
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.add(egui::Label::new(dim(&shown.caption)).truncate());
                            });
                            close
                        })
                        .inner
                    })
                    .inner
                })
            })
            .inner;
        if close {
            self.on_escape();
        }
    }
    fn on_escape(&mut self) {
        self.shown = None; // gives the texture back
        self.nth += 1; // and a picture still being decoded stays away
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::Stage;

    #[test]
    fn fits_and_never_enlarges() {
        let fit = |a, b, c, d| fit_size(vec2(a, b), vec2(c, d));
        assert_eq!(fit(4000.0, 2000.0, 1000.0, 1000.0), vec2(1000.0, 500.0));
        assert_eq!(fit(200.0, 800.0, 1000.0, 400.0), vec2(100.0, 400.0));
        assert_eq!(fit(100.0, 50.0, 1000.0, 1000.0), vec2(100.0, 50.0));
        assert_eq!(fit(0.0, 0.0, 10.0, 10.0), Vec2::ZERO);
    }

    #[test]
    fn a_picture_too_big_for_memory_is_refused() {
        let bed = alfred_core::testkit::TestBed::new();
        let path = bed.dir.join("bomb.bmp");
        let mut bmp = b"BM".to_vec();
        for n in [54u32, 0, 54, 40, 60_000, 60_000, 1 | 24 << 16, 0, 0, 0, 0, 0, 0] {
            bmp.extend(n.to_le_bytes());
        }
        std::fs::write(&path, bmp).unwrap();
        let error = decode(&path.to_string_lossy()).unwrap_err();
        assert!(matches!(error, image::ImageError::Limits(_)), "{error}");
    }

    fn show(s: &mut Stage, path: &str, caption: &str, index: usize, total: usize) {
        let (path, caption) = (path.into(), caption.into());
        s.bed.core.bus.publish(Event::ShowImage { path, caption, index, total });
        s.settle();
    }
    fn picture(s: &Stage) -> Rect {
        s.nodes.iter().find(|n| n.role == egui::Role::Image).unwrap().rect
    }

    #[test]
    fn scales_captions_and_closes() {
        let mut s = Stage::all();
        let path = s.bed.dir.join("wide.png").to_string_lossy().into_owned();
        image::RgbImage::from_pixel(3000, 1500, image::Rgb([128; 3])).save(&path).unwrap();
        let small = decode(&path).unwrap();
        assert_eq!(small.resolution(), [1920, 960]);

        show(&mut s, &path, "A grey field", 1, 3);
        assert!(s.overlays[3].visible() && s.overlays[3].wants_escape());
        assert!(s.sees("2 of 3: A grey field"));
        assert_eq!(picture(&s).size().round(), vec2(816.0, 408.0));
        s.size = vec2(600.0, 400.0); // the window got smaller
        s.settle();
        assert_eq!(picture(&s).width().round(), 436.0);
        s.bed.core.bus.publish(Event::CloseImage);
        s.settle();
        assert!(!s.overlays[3].visible());

        show(&mut s, "/nowhere/missing.png", "Gone", 0, 1);
        assert!(s.sees("I could not open that image.") && !s.sees("Gone"));
        s.press("Close");
        assert!(!s.overlays[3].visible());

        // Closed before it was ever drawn: it does not come back.
        let bus = s.bed.core.bus.clone();
        bus.publish(Event::ShowImage { path, caption: String::new(), index: 0, total: 1 });
        bus.publish(Event::CloseImage);
        s.settle();
        assert!(!s.overlays[3].visible());
    }
}
