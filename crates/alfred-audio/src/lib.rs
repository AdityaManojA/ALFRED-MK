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

#[cfg(feature = "testkit")]
pub use backend::{Backend, Format, MakePump, Pump, Trouble, TroubleFn};

/// Fills the audio slots. Opens no device and asks for no permission.
pub fn install(boot: &mut Boot) -> Res<()> {
    install_with(boot, Arc::new(backend::Cpal))
}
/// With another sound system: tests play the part of the devices.
pub fn install_with(boot: &mut Boot, backend: Arc<dyn backend::Backend>) -> Res<()> {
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
