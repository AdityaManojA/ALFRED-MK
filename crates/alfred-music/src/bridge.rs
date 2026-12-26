//! The Music service: the player is only reached through the bus, MusicCommand out and
//! MusicState back.
use std::sync::Arc;

use alfred_core::services::{Music, MusicStatus};
use alfred_core::{Bus, Event, EventKind, Res, bail};
use parking_lot::Mutex;

pub struct MusicBridge {
    bus: Bus,
    state: Arc<Mutex<MusicStatus>>,
}

impl MusicBridge {
    pub fn new(bus: Bus) -> Self {
        let state: Arc<Mutex<MusicStatus>> = Arc::default();
        let seen = state.clone();
        bus.subscribe(
            &[EventKind::MusicState],
            Arc::new(move |e| {
                if let Event::MusicState { playing, track, volume } = e {
                    *seen.lock() = MusicStatus { playing: *playing, track: track.clone(), volume: *volume };
                }
            }),
        )
        .forever();
        Self { bus, state }
    }
}

impl Music for MusicBridge {
    /// value is a percentage 0..100 for "volume" and ignored otherwise.
    fn command(&self, action: &str, value: f64) -> Res<String> {
        use alfred_core::bus::MusicCmd as C;
        let percent = value.clamp(0.0, 100.0) as u8;
        let (cmd, said) = match action {
            "play" => (C::Play, "Background music resumed."),
            "pause" => (C::Pause, "Background music paused."),
            "stop" => (C::Stop, "Background music stopped."),
            "next" => (C::Next, "Next background track."),
            "prev" => (C::Prev, "Previous background track."),
            // the player answers on its own thread: report from the state before the command
            "toggle" if self.state.lock().playing => (C::Toggle, "Background music paused."),
            "toggle" => (C::Toggle, "Background music resumed."),
            "volume" => (C::Volume(percent), ""),
            _ => bail!("Unknown music action '{action}'."),
        };
        if !self.bus.has_subscribers(EventKind::MusicCommand) {
            bail!("The background music player is not available right now.");
        }
        self.bus.publish(Event::MusicCommand { cmd });
        Ok(match cmd {
            C::Volume(p) => format!("Background music volume set to {p} percent."),
            _ => said.into(),
        })
    }

    fn status(&self) -> MusicStatus {
        self.state.lock().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caches_the_state_and_needs_a_player() {
        let bus = Bus::new();
        let bridge = MusicBridge::new(bus.clone());
        assert_eq!(bridge.status(), MusicStatus::default());
        bus.publish(Event::MusicState { playing: true, track: "A.mp3".into(), volume: 40 });
        assert_eq!(bridge.status(), MusicStatus { playing: true, track: "A.mp3".into(), volume: 40 });
        assert!(bridge.command("pause", 0.0).unwrap_err().say.contains("not available"));
        assert!(bridge.command("explode", 0.0).unwrap_err().say.starts_with("Unknown music action"));
    }
}
