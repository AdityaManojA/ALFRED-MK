//! Clock, one-shot timers and worker threads behind traits, so no test ever sleeps.
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::NaiveDateTime;
use parking_lot::{Condvar, Mutex, MutexGuard};

use crate::tool::Cancel;

pub type Job = Box<dyn FnOnce() + Send>;

pub trait Clock: Send + Sync {
    /// Monotonic seconds. Stands still while the machine sleeps.
    fn mono(&self) -> f64;
    /// Local wall-clock time.
    fn now(&self) -> NaiveDateTime;
    /// Seconds since the Unix epoch.
    fn unix(&self) -> f64;
    /// Blocks for `secs` or until cancelled; true when cancelled. Tools use ToolCtx::wait.
    fn wait(&self, secs: f64, cancel: &Cancel) -> bool;
}

pub type TimerId = u64;
pub trait Timers: Send + Sync {
    /// Runs f once after `secs`, on the timer thread: under 10 ms of work, anything longer goes
    /// through Workers. There is no periodic timer; re-arm from the callback.
    fn after(&self, secs: f64, f: Job) -> TimerId;
    fn cancel(&self, id: TimerId);
}

pub trait Workers: Send + Sync {
    /// Runs f on its own named thread (may block). Tests run it inline.
    fn spawn(&self, name: &str, f: Job);
}

/// Holds at most one pending timer; arming again replaces it, dropping it cancels.
pub struct TimerSlot {
    timers: Arc<dyn Timers>,
    id: Mutex<Option<TimerId>>,
}
impl TimerSlot {
    pub fn new(timers: Arc<dyn Timers>) -> Self {
        Self { timers, id: Mutex::new(None) }
    }
    pub fn arm(&self, secs: f64, f: impl FnOnce() + Send + 'static) {
        let new = self.timers.after(secs.max(0.0), Box::new(f));
        if let Some(old) = self.id.lock().replace(new) {
            self.timers.cancel(old)
        }
    }
    pub fn clear(&self) {
        if let Some(old) = self.id.lock().take() {
            self.timers.cancel(old)
        }
    }
}
impl Drop for TimerSlot {
    fn drop(&mut self) {
        self.clear()
    }
}

/// Real implementations. RealTimers owns one thread, started on the first after().
pub struct RealClock {
    start: Instant,
}
impl Default for RealClock {
    fn default() -> Self {
        Self { start: Instant::now() }
    }
}
impl Clock for RealClock {
    fn mono(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }
    fn now(&self) -> NaiveDateTime {
        chrono::Local::now().naive_local()
    }
    fn unix(&self) -> f64 {
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64()
    }
    fn wait(&self, secs: f64, cancel: &Cancel) -> bool {
        cancel.wait(secs)
    }
}

#[derive(Default)]
struct Queue {
    jobs: BTreeMap<(Instant, TimerId), Job>,
    last_id: TimerId,
    running: bool,
    closed: bool,
}
#[derive(Default)]
pub struct RealTimers {
    shared: Arc<(Mutex<Queue>, Condvar)>,
}
impl RealTimers {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }
}
fn run_timers(shared: &(Mutex<Queue>, Condvar)) {
    let (queue, changed) = shared;
    let mut q = queue.lock();
    while !q.closed {
        let Some(due) = q.jobs.keys().next().map(|k| k.0) else {
            changed.wait(&mut q);
            continue;
        };
        if due > Instant::now() {
            changed.wait_until(&mut q, due);
        } else if let Some((_, job)) = q.jobs.pop_first() {
            MutexGuard::unlocked(&mut q, || guarded("timers", job));
        }
    }
}
/// A panicking job costs that job, not the thread that runs it.
fn guarded(name: &str, job: Job) {
    if catch_unwind(AssertUnwindSafe(job)).is_err() {
        log::error!("a job on '{name}' panicked");
    }
}
impl Timers for RealTimers {
    fn after(&self, secs: f64, f: Job) -> TimerId {
        const YEAR_S: f64 = 31_536_000.0; // keeps Instant from overflowing
        let due = Instant::now() + Duration::from_secs_f64(secs.max(0.0).min(YEAR_S));
        let mut q = self.shared.0.lock();
        q.last_id += 1;
        let id = q.last_id;
        q.jobs.insert((due, id), f);
        if !q.running {
            let shared = self.shared.clone();
            let thread = std::thread::Builder::new().name("timers".into());
            q.running = thread.spawn(move || run_timers(&shared)).is_ok();
        }
        self.shared.1.notify_one();
        id
    }
    fn cancel(&self, id: TimerId) {
        let gone = {
            let mut q = self.shared.0.lock();
            let key = q.jobs.keys().find(|k| k.1 == id).copied();
            key.and_then(|k| q.jobs.remove(&k))
        };
        drop(gone); // after the lock: a job may own a TimerSlot that cancels on drop
    }
}
impl Drop for RealTimers {
    fn drop(&mut self) {
        self.shared.0.lock().closed = true;
        self.shared.1.notify_one();
    }
}

pub struct RealWorkers;
impl Workers for RealWorkers {
    fn spawn(&self, name: &str, f: Job) {
        let own = name.to_owned();
        let thread = std::thread::Builder::new().name(name.into());
        if let Err(e) = thread.spawn(move || guarded(&own, f)) {
            log::error!("could not start worker '{name}': {e}");
        }
    }
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use crate::testkit::FakeTime;
    use std::sync::mpsc;

    #[test]
    fn real_timers_run_in_order_and_survive_a_panic() {
        let (timers, (tx, rx)) = (RealTimers::new(), mpsc::channel());
        let send = |n: u32| {
            let tx = tx.clone();
            Box::new(move || tx.send((n, std::thread::current().name().map(str::to_owned))).unwrap()) as Job
        };
        timers.after(0.030, send(3));
        timers.after(0.010, send(1));
        timers.after(0.015, Box::new(|| panic!("a bad job")));
        let gone = timers.after(0.020, send(2));
        timers.after(1e300, send(9));
        timers.cancel(gone);
        timers.cancel(gone);
        let got: Vec<_> = (0..2).map(|_| rx.recv_timeout(Duration::from_secs(5)).unwrap()).collect();
        assert_eq!(got, [(1, Some("timers".into())), (3, Some("timers".into()))]);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn dropping_the_timers_ends_the_thread() {
        let timers = RealTimers::new();
        let shared = Arc::downgrade(&timers.shared);
        timers.after(1000.0, Box::new(|| {}));
        drop(timers);
        for _ in 0..500 {
            if shared.strong_count() == 0 {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the timer thread is still alive");
    }

    #[test]
    fn a_job_may_own_a_slot_of_the_same_timers() {
        for timers in [RealTimers::new() as Arc<dyn Timers>, FakeTime::new()] {
            let inner = Arc::new(TimerSlot::new(timers.clone()));
            inner.arm(500.0, || {});
            let id = timers.after(500.0, Box::new(move || drop(inner)));
            timers.cancel(id); // drops the job, whose slot cancels in turn
        }
    }

    #[test]
    fn a_slot_holds_one_timer() {
        let (time, hits) = (FakeTime::new(), Arc::new(Mutex::new(vec![])));
        let slot = TimerSlot::new(time.clone());
        let hit = |n: u32| {
            let hits = hits.clone();
            move || hits.lock().push(n)
        };
        slot.arm(5.0, hit(1));
        slot.arm(7.0, hit(2));
        assert_eq!(time.armed(), 1);
        time.advance(10.0);
        slot.arm(5.0, hit(3));
        slot.clear();
        slot.arm(5.0, hit(4));
        drop(slot);
        time.advance(10.0);
        assert_eq!((hits.lock().clone(), time.armed()), (vec![2], 0));
    }

    #[test]
    fn workers_name_their_thread_and_waits_can_be_cancelled() {
        let (tx, rx) = mpsc::channel();
        RealWorkers.spawn(
            "duck",
            Box::new(move || tx.send(std::thread::current().name().unwrap().to_owned()).unwrap()),
        );
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), "duck");
        let (clock, cancel) = (RealClock::default(), Cancel::default());
        assert!(!clock.wait(0.005, &cancel) && clock.mono() >= 0.005);
        let other = cancel.clone();
        RealWorkers.spawn("canceller", Box::new(move || other.set()));
        assert!(clock.wait(30.0, &cancel) && clock.mono() < 20.0);
        assert!(clock.unix() > 1.7e9);
    }
}
