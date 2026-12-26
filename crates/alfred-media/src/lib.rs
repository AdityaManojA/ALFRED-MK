//! Video and local music.
mod player;
mod playlist;
mod surface;
mod tools;
mod transcript;
mod video;

use std::sync::Arc;

use alfred_core::ui::MediaSurface;
use alfred_core::{Boot, Core, Registry, Res};

/// Adds this crate's tools; called by install() and by the schema test.
pub fn register(reg: &mut Registry) {
    tools::register(reg);
}

pub fn install(boot: &mut Boot) -> Res<()> {
    register(&mut boot.registry);
    boot.services.video.set(Arc::new(video::VideoService::new(boot.core.clone())));
    Ok(())
}

/// Main thread. Where the OS has no player, addresses open in the browser and music says so.
pub fn surface(core: &Arc<Core>) -> Box<dyn MediaSurface> {
    Box::new(surface::Surface::new(core.clone(), player::system()))
}

#[cfg(test)]
mod tests {
    use alfred_core::testkit::{TestBed, assert_matches_legacy, rt};

    #[test]
    fn install_registers_every_tool_with_its_legacy_schema() {
        let mut bed = TestBed::new();
        bed.install(rt(), super::install).unwrap();
        assert_eq!(bed.registry.names(), ["hud_video", "netflix_pilot", "streaming_pilot", "youtube_video"]);
        assert_matches_legacy(&bed.registry, &bed.registry.names());
        assert!(bed.services.video.get().is_some());
        assert_eq!(bed.registry.get("hud_video").unwrap().repeat, 5);
    }
}
