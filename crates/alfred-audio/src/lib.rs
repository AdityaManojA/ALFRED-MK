//! Microphone, speaker, device list and ducking.
mod backend;
mod devices;
mod duck;
mod engine;
mod mic;
mod resample;
mod sounds;
mod speaker;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use alfred_core::{Boot, Res};

/// Fills the audio slots. Opens no device and asks for no permission.
pub fn install(boot: &mut Boot) -> Res<()> {
    let backend = Arc::new(backend::Cpal);
    let engine = engine::Engine::new(boot.core.clone(), backend.clone());
    boot.services.devices.set(Arc::new(devices::Devices(backend)));
    boot.services.audio_in.set(Arc::new(mic::Mic::new(boot.core.clone(), engine.clone())));
    let speaker = Arc::new(speaker::Speaker::new(boot.core.clone(), engine));
    sounds::listen(&boot.core, speaker.clone());
    boot.services.audio_out.set(speaker);
    let ducker = Arc::new(duck::MediaDucker::new(boot.core.clone(), boot.platform.clone()));
    boot.services.ducker.set(ducker.clone());
    boot.lifecycles.push(Arc::new(duck::RestoreAtStart { core: boot.core.clone(), ducker }));
    Ok(())
}
