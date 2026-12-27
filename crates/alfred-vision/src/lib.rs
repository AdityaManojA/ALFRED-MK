//! Screen, camera, text recognition and images.
mod camera;
mod images;
mod ocr;
mod screen;
mod tools;

use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use alfred_core::bus::{Event, EventKind, Level};
use alfred_core::config::Config;
use alfred_core::marks::Area;
use alfred_core::paths::Paths;
use alfred_core::platform::{Perm, Platform};
use alfred_core::proc::Proc;
use alfred_core::services::{Capture, OcrLine, Vision};
use alfred_core::{Boot, Registry, Res};
use image::DynamicImage;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;

pub use camera::camera_child;

const MAX_W: u32 = 1280;
const MAX_H: u32 = 720;
const JPEG_Q: u8 = 82;

struct VisionService {
    paths: Paths,
    config: Arc<Config>,
    proc: Arc<dyn Proc>,
    platform: Arc<dyn Platform>,
    shots: AtomicU64,
}
impl Vision for VisionService {
    fn screen(&self, monitor: u32) -> Res<Capture> {
        screen::capture(self, monitor)
    }
    fn area(&self, at: Area) -> Res<Capture> {
        screen::area(self, at)
    }
    fn screen_off(&self) -> bool {
        screen::off()
    }
    fn same(&self, one: &[u8], other: &[u8]) -> bool {
        screen::same(one, other)
    }
    fn camera(&self) -> Res<Capture> {
        camera::capture(self)
    }
    fn close_camera(&self) -> String {
        "The camera is off.".into() // each capture is one short-lived child
    }
    fn ocr(&self, image: &[u8]) -> Res<Vec<OcrLine>> {
        ocr::read(image)
    }
}

/// Shrinks to fit 1280x720 (never enlarges) and encodes as JPEG.
fn fit_jpeg(image: DynamicImage) -> Option<Vec<u8>> {
    let image = if image.width() > MAX_W || image.height() > MAX_H {
        image.resize(MAX_W, MAX_H, FilterType::Triangle)
    } else {
        image
    };
    let mut out = Cursor::new(vec![]);
    image.to_rgb8().write_with_encoder(JpegEncoder::new_with_quality(&mut out, JPEG_Q)).ok()?;
    Some(out.into_inner())
}

/// Adds this crate's tools; called by install() and by the schema test.
pub fn register(reg: &mut Registry) {
    tools::register(reg);
    images::register(reg);
}

pub fn install(boot: &mut Boot) -> Res<()> {
    let vision = Arc::new(VisionService {
        paths: boot.core.paths.clone(),
        config: boot.core.config.clone(),
        proc: boot.core.proc.clone(),
        platform: boot.platform.clone(),
        shots: AtomicU64::new(0),
    });
    boot.services.vision.set(vision.clone());
    let core = boot.core.clone();
    let marked = move |event: &Event| {
        let Event::ScreenMarked { at } = *event else { return };
        let (vision, bus) = (vision.clone(), core.bus.clone());
        let job = move || {
            let crop = vision.area(at).map_err(|e| {
                bus.toast(e.say.clone(), Level::Warn);
                if let row @ Some(_) = Perm::refused_in(&e.say) {
                    bus.publish(Event::OpenPermissions { row });
                }
            });
            bus.publish(Event::ScreenCrop { crop: crop.ok() });
        };
        core.workers.spawn("screen-crop", Box::new(job));
    };
    boot.core.bus.subscribe(&[EventKind::ScreenMarked], Arc::new(marked)).forever();
    register(&mut boot.registry);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::json;
    use alfred_core::proc::{Cmd, ProcResult};
    use alfred_core::testkit::{TestBed, assert_matches_legacy, rt};

    /// FakeProc's stdout is text and it writes no files; pictures need both.
    pub struct ProcFn<F>(pub F);
    impl<F: Fn(&Cmd) -> ProcResult + Send + Sync> Proc for ProcFn<F> {
        fn run(&self, cmd: &Cmd) -> ProcResult {
            (self.0)(cmd)
        }
        fn spawn(&self, _: &Cmd) -> u32 {
            0
        }
        fn which(&self, _: &str) -> Option<String> {
            None
        }
        fn launches(&self) -> u64 {
            0
        }
    }
    pub fn service(bed: &TestBed, proc: Arc<dyn Proc>) -> VisionService {
        VisionService {
            paths: bed.core.paths.clone(),
            config: bed.core.config.clone(),
            proc,
            platform: bed.platform.clone(),
            shots: AtomicU64::new(0),
        }
    }

    #[test]
    fn install_registers_every_tool_with_its_legacy_schema() {
        let mut bed = TestBed::new();
        bed.install(rt(), install).unwrap();
        let names = ["close_camera", "screen_find", "screen_process", "show_image", "show_image_popup"];
        assert_eq!(bed.registry.names(), names);
        assert_matches_legacy(&bed.registry, &names);
        assert_eq!(bed.call("close_camera", json!({})), "The camera is off.");
    }

    #[test]
    fn pictures_shrink_to_fit_and_never_grow() {
        for (w, h, want) in [(2560, 1600, (1152, 720)), (3840, 2160, (1280, 720)), (320, 200, (320, 200))] {
            let jpeg = fit_jpeg(DynamicImage::new_rgba8(w, h)).unwrap();
            assert!(jpeg.starts_with(b"\xff\xd8"));
            let back = image::load_from_memory(&jpeg).unwrap();
            assert_eq!((back.width(), back.height()), want);
        }
    }
}
