//! The seam between the engine and the sound system: f32 frames in the device's own format.
use std::any::Any;

use alfred_core::audio::DeviceKind;
use alfred_core::{AlfredError, Res};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, Sample, SampleFormat, SizedSample, StreamConfig};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub rate: u32,
    pub channels: usize,
}
/// Runs on the audio thread for every captured or wanted block of whole, interleaved frames.
pub enum Pump {
    In(Box<dyn FnMut(&[f32]) + Send>),
    /// Fills the block; the second argument is the device's latency in seconds, 0 if unknown.
    Out(Box<dyn FnMut(&mut [f32], f64) + Send>),
}
#[derive(Debug, Clone, PartialEq)]
pub enum Trouble {
    /// The stream is dead.
    Lost(String),
    /// The device is still there with another format: the stream must be rebuilt.
    Reshaped,
    /// The stream moved to the new default device by itself.
    Rerouted,
}
pub type TroubleFn = Box<dyn Fn(Trouble) + Send>;
pub type MakePump<'a> = &'a dyn Fn(Format) -> Res<Pump>;

pub trait Backend: Send + Sync {
    /// Every device of this kind, duplicates included. Must not open one: opening a microphone
    /// just to look connects an iPhone Continuity mic.
    fn names(&self, kind: DeviceKind) -> Res<Vec<String>>;
    fn default_name(&self, kind: DeviceKind) -> Option<String>;
    /// Starts a stream on the first device with this name, or on the default one. Dropping the
    /// result, on the same thread, ends the stream.
    fn open(
        &self,
        kind: DeviceKind,
        device: Option<&str>,
        make: MakePump,
        trouble: TroubleFn,
    ) -> Res<Box<dyn Any>>;
}

pub struct Cpal;

/// Samples converted per step in a callback; the buffer for them is made before it starts.
const SCRATCH: usize = 4096;

fn failed(e: cpal::Error) -> AlfredError {
    let text = e.to_string();
    // E_ACCESSDENIED: the microphone is switched off in the Windows privacy settings
    if cfg!(windows) && text.contains("-2147024891") {
        return AlfredError::user("allow it in Settings, Privacy, Microphone.");
    }
    AlfredError::user(text)
}
fn name_of(device: &cpal::Device) -> Option<String> {
    device.description().ok().map(|d| d.name().to_owned()).filter(|n| !n.is_empty())
}
fn all(kind: DeviceKind) -> Res<Vec<cpal::Device>> {
    let host = cpal::default_host();
    match kind {
        DeviceKind::Input => host.input_devices().map(Iterator::collect),
        DeviceKind::Output => host.output_devices().map(Iterator::collect),
    }
    .map_err(failed)
}
fn default_device(kind: DeviceKind) -> Option<cpal::Device> {
    let host = cpal::default_host();
    match kind {
        DeviceKind::Input => host.default_input_device(),
        DeviceKind::Output => host.default_output_device(),
    }
}
fn trouble_of(e: &cpal::Error) -> Option<Trouble> {
    match e.kind() {
        // Glitches and hints: the stream goes on.
        ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceBusy => None,
        ErrorKind::DeviceChanged => Some(Trouble::Rerouted),
        ErrorKind::StreamInvalidated => Some(Trouble::Reshaped),
        ErrorKind::DeviceNotAvailable => Some(Trouble::Lost("the device went away".into())),
        _ => Some(Trouble::Lost(e.to_string())),
    }
}

fn build<T>(
    device: &cpal::Device,
    config: StreamConfig,
    pump: Pump,
    trouble: TroubleFn,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels).max(1);
    let mut scratch = vec![0f32; (SCRATCH / channels).max(1) * channels];
    let on_error = move |e: cpal::Error| {
        if let Some(t) = trouble_of(&e) {
            trouble(t)
        }
    };
    match pump {
        Pump::In(mut f) => device.build_input_stream::<T, _, _>(
            config,
            move |data, _| {
                for part in data.chunks(scratch.len()) {
                    for (to, from) in scratch.iter_mut().zip(part) {
                        *to = from.to_sample();
                    }
                    f(&scratch[..part.len()]);
                }
            },
            on_error,
            None,
        ),
        Pump::Out(mut f) => device.build_output_stream::<T, _, _>(
            config,
            move |data, info| {
                let at = info.timestamp();
                let latency = at.playback.saturating_duration_since(at.callback).as_secs_f64();
                for part in data.chunks_mut(scratch.len()) {
                    let mono = &mut scratch[..part.len()];
                    f(mono, latency);
                    for (to, from) in part.iter_mut().zip(mono) {
                        *to = from.to_sample();
                    }
                }
            },
            on_error,
            None,
        ),
    }
}

impl Backend for Cpal {
    fn names(&self, kind: DeviceKind) -> Res<Vec<String>> {
        if cfg!(target_os = "linux") {
            // shortcut: ALSA's names are not the devices of PipeWire and mostly do not open, so only the
            // default is offered; use cpal's pulseaudio feature when a list is needed
            return Ok(vec![]);
        }
        Ok(all(kind)?.iter().filter_map(name_of).collect())
    }
    fn default_name(&self, kind: DeviceKind) -> Option<String> {
        default_device(kind).as_ref().and_then(name_of)
    }
    fn open(
        &self,
        kind: DeviceKind,
        device: Option<&str>,
        make: MakePump,
        trouble: TroubleFn,
    ) -> Res<Box<dyn Any>> {
        let device = match device {
            Some(name) => all(kind)?.into_iter().find(|d| name_of(d).as_deref() == Some(name)),
            None => default_device(kind),
        }
        .ok_or_else(|| AlfredError::user("no such device"))?;
        // The device's own format, so opening never changes it for other apps.
        let own = match kind {
            DeviceKind::Input => device.default_input_config(),
            DeviceKind::Output => device.default_output_config(),
        }
        .map_err(failed)?;
        let config = own.config();
        let pump = make(Format { rate: config.sample_rate, channels: usize::from(config.channels).max(1) })?;
        let build = match own.sample_format() {
            SampleFormat::I8 => build::<i8>,
            SampleFormat::I16 => build::<i16>,
            SampleFormat::I24 => build::<cpal::I24>,
            SampleFormat::I32 => build::<i32>,
            SampleFormat::I64 => build::<i64>,
            SampleFormat::U8 => build::<u8>,
            SampleFormat::U16 => build::<u16>,
            SampleFormat::U24 => build::<cpal::U24>,
            SampleFormat::U32 => build::<u32>,
            SampleFormat::U64 => build::<u64>,
            SampleFormat::F32 => build::<f32>,
            SampleFormat::F64 => build::<f64>,
            other => return Err(AlfredError::user(format!("the sample format {other} is not usable"))),
        };
        let stream = build(&device, config, pump, trouble).map_err(failed)?;
        stream.play().map_err(failed)?;
        Ok(Box::new(stream))
    }
}
