//! Wake word detection and the voice profile.
mod detector;
mod enrol;
mod fbank;
mod features;
mod head;
#[cfg_attr(all(target_os = "macos", target_arch = "x86_64"), path = "onnx_none.rs")]
mod onnx;
mod voiceprint;

use std::sync::Arc;

use alfred_core::paths::Paths;
use alfred_core::{Boot, Res};

pub fn install(boot: &mut Boot) -> Res<()> {
    if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        return Ok(()); // no wake word, so he does not go to sleep either
    }
    let core = &boot.core;
    let voice = voiceprint::Voiceprint::new(core.clone(), Box::new(voiceprint::Campplus::new(&core.paths)));
    let voice = Arc::new(voice);
    let enrolment = Arc::new(enrol::Enrolment::new(core.clone(), boot.services.clone(), voice.clone()));
    enrolment.listen();
    boot.services.wake.set(Arc::new(detector::WakeWord::new(core.clone(), voice, enrolment)));
    Ok(())
}

/// Loads every model and runs each once on silence, for `alfred --check`.
pub fn check_models(paths: &Paths) -> Res<()> {
    features::WakeModel::load(paths)?.predict(&[0; features::FRAME])?;
    voiceprint::Speaker::embed(&voiceprint::Campplus::new(paths), &[0; voiceprint::RATE]).map(|_| ())
}

#[cfg(test)]
mod tests {
    use alfred_core::bus::{Event, EventKind, WakeState};
    use alfred_core::testkit::{TestBed, rt};

    #[test]
    fn install_fills_the_slot_and_listens_for_enrolment() {
        let mut bed = TestBed::new();
        assert!(bed.install(rt(), super::install).unwrap().is_empty());
        assert_eq!(bed.services.wake.need().unwrap().status(), WakeState::Off);
        bed.core.bus.publish(Event::EnrolVoiceRequested); // no microphone service in this bed
        assert_eq!(bed.seen(EventKind::EnrolVoiceProgress).len(), 1);
    }
}
