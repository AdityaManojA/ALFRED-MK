//! One sentence in a voice, for the settings. Asked for once per voice; the file is kept.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use alfred_core::bus::{Event, EventKind, Level};
use alfred_core::config::VOICES;
use alfred_core::net::Req;
use alfred_core::store::atomic_write;
use alfred_core::text::{pcm_bytes, pcm_from_bytes};
use alfred_core::{Boot, Core, Res, Services, bail, json};

use crate::limits::{Why, rest_for, sentence};
use crate::wire;

const MODELS: [&str; 2] = ["gemini-3.1-flash-tts-preview", "gemini-2.5-flash-preview-tts"];
const TIMEOUT_S: f64 = 30.0;

pub fn listen(boot: &Boot) {
    let (core, services) = (boot.core.clone(), Arc::downgrade(&boot.services));
    let busy = Arc::new(AtomicBool::new(false));
    let on_event = move |event: &Event| {
        let Event::VoiceSampleRequested { voice } = event else { return };
        if busy.swap(true, Ordering::SeqCst) {
            return; // the last one is on its way
        }
        let (core, services, voice, busy) = (core.clone(), services.clone(), voice.clone(), busy.clone());
        let workers = core.workers.clone();
        let job = move || {
            if let Err(e) = play(&core, &services, &voice) {
                core.bus.toast(e.say, Level::Warn);
            }
            busy.store(false, Ordering::SeqCst);
        };
        workers.spawn("voice-sample", Box::new(job));
    };
    boot.core.bus.subscribe(&[EventKind::VoiceSampleRequested], Arc::new(on_event)).forever();
}

fn play(core: &Core, services: &Weak<Services>, voice: &str) -> Res<()> {
    if !VOICES.iter().any(|(name, _)| *name == voice) {
        bail!("I do not know that voice."); // the name becomes a file name
    }
    let file = core.paths.data_file(&format!("voice_samples/{voice}.pcm"));
    let pcm = match std::fs::read(&file) {
        Ok(bytes) => pcm_from_bytes(&bytes),
        Err(_) => {
            let pcm = fetch(core, voice)?;
            if let Err(e) = atomic_write(&file, &pcm_bytes(&pcm)) {
                log::warn!("the voice sample was not kept: {e}");
            }
            pcm
        }
    };
    let Some(session) = services.upgrade().and_then(|s| s.session.get()) else { return Ok(()) };
    session.play(pcm);
    Ok(())
}

fn fetch(core: &Core, voice: &str) -> Res<Vec<i16>> {
    let key = core.config.api_key();
    if key.is_empty() {
        bail!("I need a Gemini API key for that. Add one in Settings.");
    }
    let text =
        format!("Say calmly: Good evening. I am {}, and this is how I sound.", core.config.assistant_name());
    let body = json!({
        "contents": [{"parts": [{"text": text}]}],
        "generationConfig": {"responseModalities": ["AUDIO"],
            "speechConfig": {"voiceConfig": {"prebuiltVoiceConfig": {"voiceName": voice}}}},
    });
    let mut quota = None;
    for model in MODELS {
        let url = format!("https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent");
        let req = Req::post(url).header("x-goog-api-key", &key).json(body.clone()).timeout(TIMEOUT_S);
        let reply = core.net.send(&req)?;
        if reply.status < 400 {
            let reply = reply.json().unwrap_or_default();
            let data = reply["candidates"][0]["content"]["parts"][0]["inlineData"]["data"].as_str();
            let pcm = data.map(wire::audio).unwrap_or_default();
            if !pcm.is_empty() {
                return Ok(pcm);
            }
        } else {
            log::warn!("{model}: {}", reply.status);
            quota = rest_for(reply.status, &reply.text(), 0, core.clock.unix())
                .filter(|(why, _)| *why != Why::Gone)
                .or(quota);
        }
    }
    let Some((why, left)) = quota else { bail!("I could not get a sample of that voice just now.") };
    let at = core.clock.now() + chrono::TimeDelta::seconds(left as i64);
    bail!("{}", sentence(why, left, &at.format("%-I:%M %p").to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::testkit::{TestBed, rt};

    #[test]
    fn a_sample_is_fetched_once_and_played() {
        let mut bed = TestBed::new();
        bed.core.config.set("gemini_api_key", "test-key".into()).unwrap();
        bed.install(rt(), |boot| {
            listen(boot);
            Ok(())
        })
        .unwrap();
        let ask = |voice: &str| bed.core.bus.publish(Event::VoiceSampleRequested { voice: voice.into() });
        bed.net.on_bytes("/gemini-3.1-flash-tts-preview:", 404, b"{}");
        bed.net.on_json(
            "/gemini-2.5-flash-preview-tts:",
            json!({"candidates": [{"content": {"parts": [{"inlineData": {"data": "AQACAAMA"}}]}}]}),
        );
        ask("Kore");
        ask("Kore");
        ask("../Kore");
        assert_eq!(*bed.session.actions.lock(), ["play 3", "play 3"]);
        assert_eq!(bed.net.sent.lock().len(), 2, "the second time it comes from the file");
        assert_eq!(bed.seen(EventKind::Toast).len(), 1);
    }
}
