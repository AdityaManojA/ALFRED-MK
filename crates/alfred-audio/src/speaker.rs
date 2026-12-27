//! Ring, prebuffer and drain.
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::thread::Thread;

use alfred_core::audio::{DeviceKind, SpeakerSink, TapFn};
use alfred_core::platform::Guarded;
use alfred_core::{Core, Res};
use parking_lot::Mutex;

use crate::backend::{Format, Pump};
use crate::devices::{Taps, guarded, loudness, tell};
use crate::engine::{Engine, Owner};
use crate::resample::{Converter, to_f32};

const KIND: DeviceKind = DeviceKind::Output;
const PREBUFFER_WAIT_S: f64 = 0.12; // a reply shorter than the prebuffer still starts after this
const FALLBACK_LATENCY_S: f64 = 0.20; // when the device does not report a sane latency
const DIRECT_BLOCK: usize = 1024; // samples per step when no conversion is needed
const TAIL_BLOCKS: u32 = 2; // silent blocks that push the last audio out of the converter

type DrainFn = Arc<dyn Fn() + Send + Sync>;

pub struct Speaker {
    engine: Arc<Engine>,
    shared: Arc<Shared>,
}
struct Ring {
    buf: VecDeque<i16>,
    /// Past the prebuffer: audio is coming out.
    started: bool,
    /// When the first sample of this run arrived.
    first_at: f64,
    idle_since: Option<f64>,
    /// Something has reached the device.
    played: bool,
    /// A sound effect and how much of it is out. Only heard while there is no voice.
    tick: Vec<f32>,
    tick_at: usize,
}
struct Shared {
    core: Arc<Core>,
    /// Held only for a slice or an append.
    ring: Mutex<Ring>,
    /// Goes up with every flush, so the callback drops what it already took.
    flushes: AtomicU64,
    /// f64 bits.
    latency: AtomicU64,
    /// Drains seen by the callback and not yet reported by the engine thread.
    drains: AtomicU32,
    on_drained: Mutex<Vec<DrainFn>>,
    taps: Arc<Taps>,
}

impl Speaker {
    pub fn new(core: Arc<Core>, engine: Arc<Engine>) -> Self {
        let ring = Ring {
            buf: VecDeque::new(),
            started: false,
            first_at: 0.0,
            idle_since: Some(core.clock.mono()),
            played: false,
            tick: vec![],
            tick_at: 0,
        };
        let shared = Shared {
            core,
            ring: Mutex::new(ring),
            flushes: AtomicU64::new(0),
            latency: AtomicU64::new(FALLBACK_LATENCY_S.to_bits()),
            drains: AtomicU32::new(0),
            on_drained: Mutex::default(),
            taps: Arc::default(),
        };
        Self { engine, shared: Arc::new(shared) }
    }
    /// A sound effect at the ring's rate. It is not speech: the turn does not wait for it, and a voice
    /// that plays or starts drops it.
    pub fn tick(&self, samples: Vec<f32>) {
        if self.engine.is_live(KIND) {
            let mut ring = self.shared.ring.lock();
            let old = std::mem::replace(&mut ring.tick, samples);
            ring.tick_at = if ring.idle_since.is_none() { ring.tick.len() } else { 0 };
            drop(ring); // frees the old one outside the lock
            drop(old);
        }
    }
}
impl SpeakerSink for Speaker {
    fn open(&self) {
        self.engine.open(KIND, self.shared.clone());
    }
    fn close(&self) {
        self.engine.close(KIND);
        self.shared.flush();
    }
    fn reopen(&self) {
        self.close();
        self.open();
    }
    fn play(&self, pcm: &[i16]) {
        if pcm.is_empty() {
            return;
        }
        tell(&self.shared.taps.now(), pcm);
        if !self.engine.is_live(KIND) {
            // Nothing would ever drain the ring, so the turn must not wait for this audio.
            self.shared.fire_drained();
            return;
        }
        self.shared.append(pcm);
        if !self.engine.is_live(KIND) {
            self.shared.flush(); // lost in between
        }
    }
    fn flush(&self) {
        self.shared.flush();
    }
    fn pending_s(&self) -> f64 {
        let (queued, idle, played) = {
            let ring = self.shared.ring.lock();
            (ring.buf.len(), ring.idle_since, ring.played)
        };
        let latency = f64::from_bits(self.shared.latency.load(Ordering::Relaxed));
        match idle {
            None => queued as f64 / f64::from(self.shared.core.tunables.out_rate) + latency,
            Some(_) if !played || !self.engine.is_live(KIND) => 0.0,
            Some(since) => (latency - (self.shared.core.clock.mono() - since)).max(0.0),
        }
    }
    fn idle_since(&self) -> Option<f64> {
        self.shared.ring.lock().idle_since
    }
    /// Adding the same callback twice is one.
    fn on_drained(&self, f: DrainFn) {
        let mut fns = self.shared.on_drained.lock();
        if !fns.iter().any(|g| Arc::ptr_eq(g, &f)) {
            fns.push(f);
        }
    }
    fn add_tap(&self, f: TapFn) -> Guarded {
        self.shared.taps.add(f)
    }
    fn device_name(&self) -> String {
        self.engine.name(KIND)
    }
}

impl Shared {
    fn append(&self, pcm: &[i16]) {
        let t = &self.core.tunables;
        let (now, cap) = (self.core.clock.mono(), (t.out_queue_s * f64::from(t.out_rate)) as usize);
        let mut ring = self.ring.lock();
        if ring.buf.is_empty() && !ring.started {
            ring.first_at = now;
        }
        ring.buf.extend(pcm);
        ring.tick_at = ring.tick.len();
        let over = ring.buf.len().saturating_sub(cap);
        ring.buf.drain(..over); // the oldest audio goes
        ring.idle_since = None;
    }
    fn flush(&self) {
        let now = self.core.clock.mono();
        let was_playing = {
            let mut ring = self.ring.lock();
            ring.buf.clear();
            ring.tick_at = ring.tick.len();
            ring.started = false;
            self.flushes.fetch_add(1, Ordering::Release);
            let was_playing = ring.idle_since.is_none();
            ring.idle_since.get_or_insert(now);
            was_playing
        };
        self.core.meter.set_out(0.0);
        self.core.meter.set_out_rms(0.0);
        if was_playing {
            self.fire_drained();
        }
    }
    fn fire_drained(&self) {
        let fns = self.on_drained.lock().clone();
        for f in fns {
            guarded(|| f());
        }
    }
    /// Audio thread. Moves samples from the ring to `out` and answers how many; the rest of
    /// `out` becomes silence.
    fn take(&self, out: &mut [f32], engine: &Thread) -> usize {
        let now = self.core.clock.mono();
        let (mut n, mut squares, mut drained, mut ticked) = (0, 0.0, false, 0);
        // Others hold the lock for microseconds; after a bounded try this block is silence.
        let ring = (0..64).find_map(|_| {
            self.ring.try_lock().or_else(|| {
                std::hint::spin_loop();
                None
            })
        });
        if let Some(mut ring) = ring {
            if ring.tick_at < ring.tick.len() {
                let left = &ring.tick[ring.tick_at..];
                ticked = out.len().min(left.len());
                out[..ticked].copy_from_slice(&left[..ticked]);
                ring.tick_at += ticked;
            }
            if !ring.started && !ring.buf.is_empty() {
                ring.started = ring.buf.len() >= self.core.tunables.out_prebuffer_samples
                    || now - ring.first_at >= PREBUFFER_WAIT_S;
            }
            if ring.started {
                n = out.len().min(ring.buf.len());
                for (to, s) in out.iter_mut().zip(ring.buf.drain(..n)) {
                    *to = to_f32(s);
                    squares += f64::from(s).powi(2);
                }
                ring.played = true;
                if ring.buf.is_empty() {
                    ring.started = false; // ran dry: the next audio prebuffers again
                    ring.idle_since = Some(now);
                    drained = true;
                }
            }
        }
        out[n.max(ticked)..].fill(0.0);
        self.core.meter.set_out(loudness(squares, n));
        self.core.meter.set_out_rms((squares / n.max(1) as f64).sqrt() as f32);
        if drained {
            self.drains.fetch_add(1, Ordering::Release);
            engine.unpark();
        }
        n.max(ticked)
    }
}

impl Owner for Shared {
    fn pump(self: Arc<Self>, format: Format) -> Res<Pump> {
        let engine = std::thread::current();
        // Room for the cap and the chunk that passes it, so play() never grows the ring under the lock.
        let t = &self.core.tunables;
        let room = ((t.out_queue_s + 1.0) * f64::from(t.out_rate)) as usize;
        {
            let mut ring = self.ring.lock();
            let more = room.saturating_sub(ring.buf.len());
            ring.buf.reserve(more);
        }
        let mut converter = Converter::new(self.core.tunables.out_rate, format.rate)?;
        let (want, size, held_s) =
            converter.as_ref().map_or((0, DIRECT_BLOCK, 0.0), |c| (c.block_in, c.block_out, c.delay_s));
        let (mut taken, mut block) = (vec![0f32; want], vec![0f32; size]);
        // The part of `block` that has not been played yet.
        let (mut at, mut end) = (0, 0);
        let (mut tail, mut flushes) = (0, self.flushes.load(Ordering::Acquire));
        self.latency.store((FALLBACK_LATENCY_S + held_s).to_bits(), Ordering::Relaxed);
        Ok(Pump::Out(Box::new(move |data, latency| {
            let latency = if latency > 0.0 && latency < 1.0 { latency } else { FALLBACK_LATENCY_S };
            self.latency.store((latency + held_s).to_bits(), Ordering::Relaxed);
            let newest = self.flushes.load(Ordering::Acquire);
            if newest != flushes {
                (flushes, at, end, tail) = (newest, 0, 0, 0);
                if let Some(c) = &mut converter {
                    c.reset();
                }
            }
            let mut left = data.len().div_ceil(format.channels);
            for frame in data.chunks_mut(format.channels) {
                if at == end {
                    at = 0;
                    if let Some(c) = &mut converter {
                        end = size;
                        if self.take(&mut taken, &engine) > 0 {
                            tail = TAIL_BLOCKS;
                            c.convert(&taken, &mut block);
                        } else if tail > 0 {
                            tail -= 1;
                            c.convert(&taken, &mut block);
                        } else {
                            block.fill(0.0); // idle: no work for nothing
                        }
                    } else {
                        end = left.min(size);
                        self.take(&mut block[..end], &engine);
                    }
                }
                frame.fill(block[at]);
                at += 1;
                left -= 1;
            }
        })))
    }
    fn lost(&self) {
        self.flush();
    }
    fn tick(&self) {
        for _ in 0..self.drains.swap(0, Ordering::AcqRel) {
            self.fire_drained();
        }
    }
}
