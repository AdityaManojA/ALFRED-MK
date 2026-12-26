//! Audio traits. PCM is always int16 mono: 16 kHz in, 24 kHz out.
use std::sync::Arc;

use crate::bus::WakeState;
use crate::platform::Guarded;

/// (512-sample block, level 0..1). Runs on the audio thread: copy, hand off, return.
pub type ChunkFn = Arc<dyn Fn(&[i16], f32) + Send + Sync>;
pub type TapFn = Arc<dyn Fn(&[i16]) + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Input,
    Output,
}

pub trait AudioDevices: Send + Sync {
    /// Names as the settings store them, without duplicates. Asked for when the sheet opens.
    fn list(&self, kind: DeviceKind) -> crate::Res<Vec<String>>;
}

pub trait MicSource: Send + Sync {
    /// Opening twice is a no-op. A failure publishes AudioStatus{ok: false} once; the engine then
    /// tries again every few seconds until close(). Must not block the caller for the device to start.
    fn open(&self, on_chunk: ChunkFn);
    /// Really closes the stream: zero callbacks, zero CPU. Resets Meter.mic.
    fn close(&self);
    fn reopen(&self);
    fn is_open(&self) -> bool;
    fn add_tap(&self, f: TapFn) -> Guarded;
    fn device_name(&self) -> String;
}

pub trait SpeakerSink: Send + Sync {
    fn open(&self);
    fn close(&self);
    fn reopen(&self);
    /// Never blocks. Taps get every chunk, on the calling thread.
    fn play(&self, pcm: &[i16]);
    /// Drops everything queued, now, and fires the drained callbacks if it was playing.
    fn flush(&self);
    /// Queued audio plus device latency.
    fn pending_s(&self) -> f64;
    /// Clock::mono() when the ring ran dry; None while playing.
    fn idle_since(&self) -> Option<f64>;
    /// Called once per drain, on any thread. With no device, every play() counts as a drain.
    fn on_drained(&self, f: Arc<dyn Fn() + Send + Sync>);
    fn add_tap(&self, f: TapFn) -> Guarded;
    fn device_name(&self) -> String;
}

pub trait WakeDetector: Send + Sync {
    /// on_wake(score) runs on the wake thread. The thread exists only between start and stop.
    fn start(&self, on_wake: Arc<dyn Fn(f32) + Send + Sync>);
    fn stop(&self);
    /// From the audio thread; drops the oldest beyond 60 blocks.
    fn feed(&self, pcm: &[i16]);
    fn status(&self) -> WakeState;
}

pub trait Ducker: Send + Sync {
    /// Idempotent; saves previous volumes to data/duck_state.json first. May block.
    fn duck(&self);
    /// Idempotent; also called at boot for a stale state file. May block.
    fn restore(&self);
}
