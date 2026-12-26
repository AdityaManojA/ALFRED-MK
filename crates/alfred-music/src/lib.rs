//! Spotify and the Music service.
mod bridge;
mod envfile;
mod oauth;
mod spotify;
mod tools;

use std::sync::Arc;

use alfred_core::{Boot, Registry, Res};

pub use bridge::MusicBridge;
pub use spotify::Spotify;

/// Adds this crate's tools; called by install() and by the schema test.
pub fn register(reg: &mut Registry) {
    tools::register(reg);
}

pub fn install(boot: &mut Boot) -> Res<()> {
    boot.services.put_ext(Arc::new(Spotify::new(boot.core.clone(), boot.platform.clone())));
    boot.services.music.set(Arc::new(MusicBridge::new(boot.core.bus.clone())));
    register(&mut boot.registry);
    Ok(())
}

#[cfg(test)]
mod tests {
    use alfred_core::testkit::{TestBed, assert_matches_legacy, rt};

    #[test]
    fn install_registers_every_tool_with_its_legacy_schema() {
        let mut bed = TestBed::new();
        bed.install(rt(), super::install).unwrap();
        assert_eq!(bed.registry.names(), ["audio_core", "spotify_control"]);
        assert_matches_legacy(&bed.registry, &bed.registry.names());
        for name in bed.registry.names() {
            let tool = bed.registry.get(name).unwrap();
            assert_eq!(tool.repeat, 5);
            assert!(!tool.description.contains("never opens"));
        }
        assert!(
            bed.registry.get("spotify_control").unwrap().description.contains("may open the Spotify app")
        );
        assert!(bed.services.music.get().is_some() && bed.services.ext::<super::Spotify>().is_ok());
    }
}
