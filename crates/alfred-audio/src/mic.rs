//! Capture to 16 kHz mono blocks.
use std::sync::Arc;

use alfred_core::audio::{ChunkFn, DeviceKind, MicSource, TapFn};
use alfred_core::platform::Guarded;
use alfred_core::{Core, Res};

use crate::backend::{Format, Pump};
use crate::devices::{Taps, guarded, level, tell};
use crate::engine::{Engine, Owner};
use crate::resample::{Converter, to_i16};

const KIND: DeviceKind = DeviceKind::Input;

pub struct Mic {
    core: Arc<Core>,
    engine: Arc<Engine>,
    taps: Arc<Taps>,
}
struct Capture {
    core: Arc<Core>,
    taps: Arc<Taps>,
    on_chunk: ChunkFn,
}

impl Mic {
    pub fn new(core: Arc<Core>, engine: Arc<Engine>) -> Self {
        Self { core, engine, taps: Arc::default() }
    }
}
impl MicSource for Mic {
    fn open(&self, on_chunk: ChunkFn) {
        let (core, taps) = (self.core.clone(), self.taps.clone());
        self.engine.open(KIND, Arc::new(Capture { core, taps, on_chunk }));
    }
    fn close(&self) {
        self.engine.close(KIND);
    }
    /// A microphone that is closed stays closed: the next open() reads the new device anyway.
    fn reopen(&self) {
        self.engine.reopen(KIND);
    }
    fn is_open(&self) -> bool {
        self.engine.is_live(KIND)
    }
    fn add_tap(&self, f: TapFn) -> Guarded {
        self.taps.add(f)
    }
    fn device_name(&self) -> String {
        self.engine.name(KIND)
    }
}

impl Owner for Capture {
    fn pump(self: Arc<Self>, format: Format) -> Res<Pump> {
        let tunables = &self.core.tunables;
        let size = tunables.mic_block.max(1);
        let mut converter = Converter::new(format.rate, tunables.mic_rate)?;
        let (wait, made) = converter.as_ref().map_or((0, 0), |c| (c.block_in, c.block_out));
        let (mut waiting, mut converted) = (Vec::<f32>::with_capacity(wait), vec![0f32; made]);
        let mut block = Vec::<i16>::with_capacity(size);
        let mut taps = self.taps.now();
        let mut push = move |x: f32| {
            block.push(to_i16(x));
            if block.len() == size {
                let level = level(&block);
                self.core.meter.set_mic(level);
                guarded(|| (self.on_chunk)(&block, level));
                self.taps.refresh(&mut taps);
                tell(&taps, &block);
                block.clear();
            }
        };
        Ok(Pump::In(Box::new(move |data| {
            for frame in data.chunks(format.channels) {
                let mono = frame.iter().sum::<f32>() / frame.len() as f32;
                let Some(converter) = &mut converter else {
                    push(mono);
                    continue;
                };
                waiting.push(mono);
                if waiting.len() == wait {
                    converter.convert(&waiting, &mut converted);
                    waiting.clear();
                    converted.iter().copied().for_each(&mut push);
                }
            }
        })))
    }
}
