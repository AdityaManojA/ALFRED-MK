//! The one thread that owns the streams. It exists only while a stream is open.
use std::any::Any;
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::Thread;

use alfred_core::audio::DeviceKind;
use alfred_core::{AlfredError, Core, Event, Res};
use parking_lot::{Mutex, MutexGuard};

use crate::backend::{Backend, Format, Pump, Trouble};
use crate::devices::{config_key, guarded, resolve, word};

/// A stream rebuilt this often, each time within SETTLED_S of the last, counts as broken.
const MAX_REBUILDS: u32 = 3;
const SETTLED_S: f64 = 5.0;
/// Before each quick try after a loss: macOS may name the dead device as default for a moment.
const PAUSE_S: f64 = 0.5;
/// Between tries for a failed line, for as long as it is wanted.
const RETRY_S: f64 = 5.0;

/// What the microphone and the speaker give the engine. All of it runs on the engine thread,
/// except the pump itself.
pub trait Owner: Send + Sync {
    /// The callback for a stream of this format. Unpark the current thread to get a tick().
    fn pump(self: Arc<Self>, format: Format) -> Res<Pump>;
    /// The stream failed or its device went away; nothing will run the pump any more.
    fn lost(&self) {}
    fn tick(&self) {}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Closed,
    Opening,
    Open,
    /// Asked for but not there. Tried again every RETRY_S until close().
    Failed,
}
struct Line {
    status: Status,
    name: String,
    id: u64,
    /// Whom the line was opened for; None while closed.
    owner: Option<Arc<dyn Owner>>,
}
enum Cmd {
    Open(DeviceKind, u64, Arc<dyn Owner>),
    Close(DeviceKind),
    Trouble(DeviceKind, u64, Trouble),
    /// The last value counts the rebuilds, this one included.
    Retry(DeviceKind, u64, u32),
    #[cfg(test)]
    Ping(std::sync::mpsc::Sender<()>),
}
#[derive(Default)]
struct Queue {
    cmds: VecDeque<Cmd>,
    thread: Option<Thread>,
}
struct Slot {
    /// Never leaves the engine thread: it may not be Send.
    stream: Box<dyn Any>,
    id: u64,
    owner: Arc<dyn Owner>,
    opened_at: f64,
    rebuilds: u32,
}
type Slots = [Option<Slot>; 2];

pub struct Engine {
    core: Arc<Core>,
    backend: Arc<dyn Backend>,
    // Lock order: a line, then the queue.
    lines: [Mutex<Line>; 2],
    /// Id of the stream whose callbacks count, per line; 0 for none.
    live: [Arc<AtomicU64>; 2],
    last_id: AtomicU64,
    queue: Mutex<Queue>,
}

impl Engine {
    pub fn new(core: Arc<Core>, backend: Arc<dyn Backend>) -> Arc<Self> {
        let line = || Mutex::new(Line { status: Status::Closed, name: String::new(), id: 0, owner: None });
        Arc::new(Self {
            core,
            backend,
            lines: [line(), line()],
            live: Default::default(),
            last_id: AtomicU64::new(0),
            queue: Mutex::default(),
        })
    }
    /// Opening twice is a no-op.
    pub fn open(self: &Arc<Self>, kind: DeviceKind, owner: Arc<dyn Owner>) {
        let line = self.lines[kind as usize].lock();
        if line.status == Status::Closed {
            self.begin(kind, line, owner);
        }
    }
    /// A new stream for the same owner; a closed line stays closed. One step under the line's
    /// lock, so a close() on another thread is never undone.
    pub fn reopen(self: &Arc<Self>, kind: DeviceKind) {
        let line = self.lines[kind as usize].lock();
        if let Some(owner) = line.owner.clone() {
            self.quiet(kind);
            let _ = self.post(Cmd::Close(kind)); // as in close()
            self.begin(kind, line, owner);
        }
    }
    fn begin(self: &Arc<Self>, kind: DeviceKind, mut line: MutexGuard<Line>, owner: Arc<dyn Owner>) {
        line.status = Status::Opening;
        line.owner = Some(owner.clone());
        let id = self.renew(kind, &mut line);
        let posted = self.post(Cmd::Open(kind, id, owner.clone()));
        drop(line);
        if let Err(e) = posted {
            self.fail(kind, id, &owner, &format!("Audio {} is unavailable: {e}", word(kind)));
        }
    }
    /// Callbacks stop counting before this returns.
    pub fn close(self: &Arc<Self>, kind: DeviceKind) {
        let mut line = self.lines[kind as usize].lock();
        if line.status == Status::Closed {
            return;
        }
        line.status = Status::Closed;
        line.id = 0;
        let owner = line.owner.take();
        self.live[kind as usize].store(0, Ordering::Release);
        self.quiet(kind);
        let _ = self.post(Cmd::Close(kind)); // without a thread there is no stream to close
        drop(line);
        drop(owner); // the listener's own drop code runs outside the lock
    }
    /// Open, or about to be.
    pub fn is_live(&self, kind: DeviceKind) -> bool {
        matches!(self.lines[kind as usize].lock().status, Status::Opening | Status::Open)
    }
    pub fn name(&self, kind: DeviceKind) -> String {
        self.lines[kind as usize].lock().name.clone()
    }

    fn renew(&self, kind: DeviceKind, line: &mut Line) -> u64 {
        line.id = self.last_id.fetch_add(1, Ordering::Relaxed) + 1;
        self.live[kind as usize].store(line.id, Ordering::Release);
        line.id
    }
    fn quiet(&self, kind: DeviceKind) {
        match kind {
            DeviceKind::Input => self.core.meter.set_mic(0.0),
            DeviceKind::Output => self.core.meter.set_out(0.0),
        }
    }
    fn report(&self, ok: bool, detail: &str) {
        let (input, output) = (self.name(DeviceKind::Input), self.name(DeviceKind::Output));
        self.core.bus.publish(Event::AudioStatus { input, output, ok, detail: detail.into() });
    }
    fn fail(self: &Arc<Self>, kind: DeviceKind, id: u64, owner: &Arc<dyn Owner>, detail: &str) {
        let before = {
            let mut line = self.lines[kind as usize].lock();
            if line.id != id {
                return; // closed or reopened meanwhile
            }
            self.live[kind as usize].store(0, Ordering::Release);
            self.quiet(kind);
            std::mem::replace(&mut line.status, Status::Failed)
        };
        self.retry_after(RETRY_S, kind, id, MAX_REBUILDS);
        if before == Status::Failed {
            return; // a retry that failed is no news
        }
        log::warn!("audio.failed {detail}");
        owner.lost();
        self.report(false, detail);
    }

    /// Does nothing if the line is closed or reopened before then.
    fn retry_after(self: &Arc<Self>, secs: f64, kind: DeviceKind, id: u64, rebuilds: u32) {
        let me = self.clone();
        let job = move || {
            let _ = me.post(Cmd::Retry(kind, id, rebuilds));
        };
        self.core.timers.after(secs, Box::new(job));
    }

    fn post(self: &Arc<Self>, cmd: Cmd) -> Res<()> {
        let mut q = self.queue.lock();
        q.cmds.push_back(cmd);
        if let Some(thread) = &q.thread {
            thread.unpark();
            return Ok(());
        }
        let me = self.clone();
        match std::thread::Builder::new().name("audio".into()).spawn(move || me.run()) {
            Ok(handle) => {
                q.thread = Some(handle.thread().clone());
                Ok(())
            }
            Err(e) => {
                q.cmds.clear();
                Err(e.into())
            }
        }
    }
    fn run(self: Arc<Self>) {
        let mut slots: Slots = [None, None];
        loop {
            for slot in slots.iter().flatten() {
                slot.owner.tick();
            }
            let cmd = {
                let mut q = self.queue.lock();
                let cmd = q.cmds.pop_front();
                if cmd.is_none() && slots.iter().all(Option::is_none) {
                    q.thread = None; // under the lock, so the next post() starts a new thread
                    return;
                }
                cmd
            };
            match cmd {
                // A panic in the sound library costs this command, not all audio until a restart.
                Some(cmd) => guarded(|| self.handle(cmd, &mut slots)),
                None => std::thread::park(),
            }
        }
    }
    fn handle(self: &Arc<Self>, cmd: Cmd, slots: &mut Slots) {
        match cmd {
            Cmd::Open(kind, id, owner) => slots[kind as usize] = self.start(kind, id, owner, 0),
            Cmd::Close(kind) => {
                self.end(kind, &mut slots[kind as usize]);
            }
            Cmd::Trouble(kind, id, trouble) => {
                let slot = &mut slots[kind as usize];
                if self.lines[kind as usize].lock().id == id && slot.as_ref().is_some_and(|s| s.id == id) {
                    self.trouble(kind, id, trouble, slot);
                }
            }
            Cmd::Retry(kind, id, rebuilds) => {
                // A stale retry must not touch the stream that replaced its own.
                if let Some(slot) = self.rebuild(kind, id, rebuilds) {
                    slots[kind as usize] = Some(slot);
                }
            }
            #[cfg(test)]
            Cmd::Ping(reply) => {
                for slot in slots.iter().flatten() {
                    slot.owner.tick();
                }
                let _ = reply.send(());
            }
        }
    }
    /// Drops the stream, then hands over what its last callbacks left behind.
    fn end(&self, kind: DeviceKind, slot: &mut Option<Slot>) -> Option<(Arc<dyn Owner>, f64, u32)> {
        let Slot { stream, owner, opened_at, rebuilds, .. } = slot.take()?;
        drop(stream);
        self.quiet(kind);
        owner.tick();
        Some((owner, opened_at, rebuilds))
    }
    fn trouble(self: &Arc<Self>, kind: DeviceKind, id: u64, what: Trouble, slot: &mut Option<Slot>) {
        if what == Trouble::Rerouted {
            self.lines[kind as usize].lock().name = self.default_name(kind);
            self.report(true, "");
            return;
        }
        let Some((owner, opened_at, rebuilds)) = self.end(kind, slot) else { return };
        let settled = self.core.clock.mono() - opened_at >= SETTLED_S;
        let rebuilds = if settled { 1 } else { rebuilds + 1 };
        if rebuilds > MAX_REBUILDS {
            let why = match what {
                Trouble::Lost(why) => why,
                _ => "its format keeps changing".into(),
            };
            self.fail(kind, id, &owner, &format!("Audio {} stopped: {why}", word(kind)));
            return;
        }
        {
            let mut line = self.lines[kind as usize].lock();
            if line.id != id {
                return; // closed meanwhile
            }
            line.status = Status::Opening;
        }
        if let Trouble::Lost(why) = what {
            log::warn!("audio.lost kind={} error={why}", word(kind));
            self.retry_after(PAUSE_S, kind, id, rebuilds);
        } else {
            *slot = self.rebuild(kind, id, rebuilds);
        }
    }
    /// A new stream for a line that is still wanted under this id.
    fn rebuild(self: &Arc<Self>, kind: DeviceKind, id: u64, rebuilds: u32) -> Option<Slot> {
        let (id, owner) = {
            let mut line = self.lines[kind as usize].lock();
            if line.id != id {
                return None;
            }
            let owner = line.owner.clone()?;
            (self.renew(kind, &mut line), owner)
        };
        self.start(kind, id, owner, rebuilds)
    }
    fn default_name(&self, kind: DeviceKind) -> String {
        self.backend.default_name(kind).unwrap_or_else(|| "System default".into())
    }

    fn start(
        self: &Arc<Self>,
        kind: DeviceKind,
        id: u64,
        owner: Arc<dyn Owner>,
        rebuilds: u32,
    ) -> Option<Slot> {
        let current = || self.lines[kind as usize].lock().id == id;
        if !current() {
            return None; // closed before its turn came
        }
        // Listing and naming devices can panic too; without an answer the line would open for ever.
        let (name, opened) = catch_unwind(AssertUnwindSafe(|| self.connect(kind, id, &owner)))
            .unwrap_or_else(|_| (String::new(), Err(AlfredError::user("the sound system failed"))));
        {
            let mut line = self.lines[kind as usize].lock();
            if line.id != id {
                return None; // closed while the device was starting; its stream goes here
            }
            line.name = name;
            if opened.is_ok() {
                line.status = Status::Open;
            }
        }
        match opened {
            Ok(stream) => {
                self.report(true, "");
                Some(Slot { stream, id, owner, opened_at: self.core.clock.mono(), rebuilds })
            }
            Err(e) => {
                if (1..MAX_REBUILDS).contains(&rebuilds) {
                    self.retry_after(PAUSE_S, kind, id, rebuilds + 1);
                } else {
                    self.fail(kind, id, &owner, &format!("Audio {} is unavailable: {e}", word(kind)));
                }
                None
            }
        }
    }
    /// The saved device, then the default one. The name is the one in use, or the one wanted.
    fn connect(
        self: &Arc<Self>,
        kind: DeviceKind,
        id: u64,
        owner: &Arc<dyn Owner>,
    ) -> (String, Res<Box<dyn Any>>) {
        let saved = self.core.config.str(config_key(kind));
        let names = if saved.is_empty() { Ok(vec![]) } else { self.backend.names(kind) };
        let picked = names.ok().and_then(|n| resolve(&saved, &n));
        if let Some(name) = &picked {
            match self.connect_to(kind, id, owner, Some(name)) {
                Ok(stream) => return (name.clone(), Ok(stream)),
                Err(e) => log::warn!("audio.fallback kind={} error={e}", word(kind)),
            }
        }
        let opened = self.connect_to(kind, id, owner, None);
        let name = picked.filter(|_| opened.is_err()).unwrap_or_else(|| self.default_name(kind));
        (name, opened)
    }
    fn connect_to(
        self: &Arc<Self>,
        kind: DeviceKind,
        id: u64,
        owner: &Arc<dyn Owner>,
        device: Option<&str>,
    ) -> Res<Box<dyn Any>> {
        let live = &self.live[kind as usize];
        // A late block of a closed stream must reach nobody.
        let make = |format| {
            let live = live.clone();
            Ok(match owner.clone().pump(format)? {
                Pump::In(mut f) => Pump::In(Box::new(move |data| {
                    if live.load(Ordering::Acquire) == id {
                        f(data)
                    }
                })),
                Pump::Out(mut f) => Pump::Out(Box::new(move |data, latency| {
                    if live.load(Ordering::Acquire) == id { f(data, latency) } else { data.fill(0.0) }
                })),
            })
        };
        let (me, still) = (self.clone(), live.clone());
        let trouble = Box::new(move |t| {
            if still.load(Ordering::Acquire) == id {
                let _ = me.post(Cmd::Trouble(kind, id, t));
            }
        });
        // The sound library asserts in places; that must cost this attempt, not the thread.
        catch_unwind(AssertUnwindSafe(|| self.backend.open(kind, device, &make, trouble)))
            .unwrap_or_else(|_| Err(AlfredError::user("the sound system failed")))
    }

    /// Returns once everything posted so far has been handled.
    #[cfg(test)]
    pub fn settle(self: &Arc<Self>) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.post(Cmd::Ping(tx)).unwrap();
        rx.recv().unwrap();
    }
    #[cfg(test)]
    pub fn has_thread(&self) -> bool {
        self.queue.lock().thread.is_some()
    }
}
