use std::sync::atomic::{AtomicUsize, Ordering};

use alfred_core::testkit::TestBed;

use super::*;

// default tunables: silence 900 s, check-in cooldown 1200 s, alert cooldown 300 s, sample 60 s
const SILENCE: f64 = 900.0;
const SAMPLE: f64 = 60.0;

struct Rig {
    bed: TestBed,
    pro: Arc<Proactive>,
    reading: Arc<Mutex<Reading>>,
    samples: Arc<AtomicUsize>,
}
impl Rig {
    fn new(flags: &[&str]) -> Self {
        let bed = TestBed::new();
        for f in flags {
            bed.core.config.set(f, true.into()).unwrap();
        }
        let reading = Arc::new(Mutex::new(Reading { cpu: 5.0, ram: 40.0, temp: None }));
        let samples = Arc::new(AtomicUsize::new(0));
        let (r, n) = (reading.clone(), samples.clone());
        let sampler: Sampler = Arc::new(move || {
            n.fetch_add(1, Ordering::Relaxed);
            *r.lock()
        });
        let pro = Proactive::new(bed.core.clone(), bed.services.clone(), sampler);
        Self { bed, pro, reading, samples }
    }
    fn state(&self, state: State) {
        self.bed.core.bus.publish(Event::StateChanged { state });
    }
    fn tags(&self) -> Vec<String> {
        self.bed.session.said.lock().iter().map(|p| p.tag.clone()).collect()
    }
    /// One of: asleep, speaking, busy, recent.
    fn block(&self, how: &str) {
        let s = &self.bed.session;
        match how {
            "asleep" => *s.awake.lock() = false,
            "speaking" => *s.now.lock() = State::Speaking,
            "busy" => *s.busy.lock() = true,
            _ => *s.quiet_s.lock() = 1.0,
        }
    }
    fn unblock(&self) {
        let s = &self.bed.session;
        (*s.awake.lock(), *s.busy.lock(), *s.quiet_s.lock()) = (true, false, 1e6);
        *s.now.lock() = State::Idle;
    }
}
const BLOCKS: [&str; 4] = ["asleep", "speaking", "busy", "recent"];

#[test]
fn everything_off_arms_and_samples_nothing() {
    let rig = Rig::new(&[]);
    rig.pro.start();
    rig.state(State::Idle);
    assert_eq!(rig.bed.time.armed(), 0);
    rig.bed.time.advance(5000.0);
    assert!(rig.tags().is_empty());
    assert_eq!(rig.samples.load(Ordering::Relaxed), 0);
}

#[test]
fn a_checkin_follows_silence_then_the_cooldown() {
    let rig = Rig::new(&["proactive_checkins"]);
    *rig.bed.session.quiet_s.lock() = 0.0;
    rig.pro.start();
    rig.bed.time.advance(SILENCE - 1.0);
    assert!(rig.tags().is_empty());
    *rig.bed.session.quiet_s.lock() = 1e6;
    rig.bed.time.advance(1.0);
    assert_eq!(rig.tags(), ["PROACTIVE_CHECK"]);
    let first = rig.bed.session.said.lock()[0].clone();
    assert!(first.needs_awake && !first.tools_allowed && first.key == "checkin");
    assert!(first.text.contains("Tuesday 09:15 (morning)"), "{}", first.text);
    rig.bed.time.advance(1199.0);
    assert_eq!(rig.tags().len(), 1);
    rig.bed.time.advance(1.0);
    let said = rig.bed.session.texts();
    assert_eq!(said.len(), 2);
    assert!(said[0].contains(FOCUS[0]) && said[1].contains(FOCUS[1]));
}

#[test]
fn no_checkin_while_blocked() {
    for how in BLOCKS {
        let rig = Rig::new(&["proactive_checkins"]);
        rig.block(how);
        rig.pro.start();
        rig.bed.time.advance(3000.0);
        assert!(rig.tags().is_empty(), "{how}");
    }
}

#[test]
fn asleep_arms_nothing_until_the_wake() {
    let rig = Rig::new(&["proactive_checkins", "system_alerts"]);
    rig.block("asleep");
    rig.pro.start();
    assert_eq!(rig.bed.time.armed(), 0);
    rig.unblock();
    rig.state(State::Idle);
    assert_eq!(rig.bed.time.armed(), 2);
    rig.block("asleep");
    rig.bed.time.advance(100.0); // the pending timers end the chains
    assert_eq!((rig.bed.time.armed(), rig.samples.load(Ordering::Relaxed)), (0, 0));
}

#[test]
fn a_config_change_cancels_and_arms() {
    let rig = Rig::new(&["proactive_checkins"]);
    rig.pro.start();
    assert_eq!(rig.bed.time.armed(), 1);
    rig.bed.core.config.set("proactive_checkins", false.into()).unwrap();
    rig.bed.core.bus.publish(Event::ConfigChanged { keys: vec!["proactive_checkins".into()] });
    assert_eq!(rig.bed.time.armed(), 0);
    rig.bed.core.config.set("system_alerts", true.into()).unwrap();
    rig.bed.core.bus.publish(Event::ConfigChanged { keys: vec!["system_alerts".into()] });
    assert_eq!(rig.bed.time.armed(), 1);
    rig.pro.stop();
    rig.state(State::Idle);
    assert_eq!(rig.bed.time.armed(), 0);
}

#[test]
fn the_morning_brief_comes_once_a_day() {
    let rig = Rig::new(&["morning_brief_enabled"]);
    rig.pro.start();
    rig.state(State::Listening);
    assert!(rig.tags().is_empty());
    rig.block("asleep");
    rig.state(State::Idle);
    assert!(rig.tags().is_empty());
    rig.unblock();
    rig.state(State::Idle);
    rig.state(State::Idle);
    assert_eq!(rig.tags(), ["STARTUP_BRIEFING"]);
    let brief = rig.bed.session.said.lock()[0].clone();
    assert!(brief.tools_allowed && brief.needs_awake && brief.ttl_s == 600.0);
    let stored = rig.bed.core.store.load("proactive", json!({})).unwrap();
    assert_eq!(stored.s("brief_date"), "2026-03-10");
    // a restart on the same day does not brief again
    let again = Proactive::new(rig.bed.core.clone(), rig.bed.services.clone(), Arc::new(Reading::default));
    rig.pro.stop();
    again.start();
    rig.state(State::Idle);
    assert_eq!(rig.tags().len(), 1);
    rig.bed.time.advance(86400.0);
    rig.state(State::Idle);
    assert_eq!(rig.tags().len(), 2);
    assert_eq!(rig.bed.time.armed(), 0);
}

#[test]
fn an_alert_and_its_cooldown() {
    let rig = Rig::new(&["system_alerts"]);
    *rig.reading.lock() = Reading { cpu: 5.0, ram: 95.0, temp: Some(91.0) };
    rig.pro.start();
    assert_eq!(rig.samples.load(Ordering::Relaxed), 0);
    rig.bed.time.advance(SAMPLE);
    assert_eq!(rig.tags(), ["SYSTEM_ALERT"]);
    assert_eq!(rig.bed.session.texts()[0], "Memory use is at 95 percent. The processor is at 91 degrees.");
    rig.bed.time.advance(299.0);
    assert_eq!(rig.tags().len(), 1);
    rig.bed.time.advance(1.0);
    assert_eq!(rig.tags().len(), 2);
}

#[test]
fn a_cpu_alert_needs_a_streak() {
    let rig = Rig::new(&["system_alerts"]);
    *rig.reading.lock() = Reading { cpu: 99.0, ram: 10.0, temp: None };
    rig.pro.start();
    rig.bed.time.advance(SAMPLE * 2.0);
    assert!(rig.tags().is_empty());
    rig.bed.time.advance(SAMPLE);
    assert_eq!(rig.bed.session.texts(), ["Processor load is at 99 percent."]);
}

#[test]
fn a_blocked_alert_is_held_back_not_lost() {
    for how in BLOCKS {
        let rig = Rig::new(&["system_alerts"]);
        *rig.reading.lock() = Reading { cpu: 5.0, ram: 99.0, temp: None };
        rig.block(how);
        rig.pro.start();
        rig.bed.time.advance(600.0);
        assert!(rig.tags().is_empty(), "{how}");
        rig.unblock();
        if how == "asleep" {
            rig.state(State::Idle); // the session announces the wake
        }
        rig.bed.time.advance(SAMPLE);
        assert_eq!(rig.tags(), ["SYSTEM_ALERT"], "{how}");
    }
}

#[test]
fn the_real_sampler_reads_like_psutil() {
    let sample = system_sampler();
    sample();
    let busy = std::time::Instant::now();
    while busy.elapsed() < sysinfo::MINIMUM_CPU_UPDATE_INTERVAL * 2 {
        std::hint::spin_loop();
    }
    let r = sample();
    assert!(r.cpu > 0.0 && r.cpu <= 100.0, "{r:?}");
    let mut system = sysinfo::System::new().unwrap();
    system.refresh_memory();
    let used = system.used_memory() as f64 * 100.0 / system.total_memory() as f64;
    assert!((r.ram - used).abs() < 8.0, "{r:?}, {used} percent used");
    assert!(!cfg!(target_os = "macos") || r.temp.is_none(), "{r:?}");
}

#[test]
fn only_the_processors_own_sensors_count_on_linux() {
    assert!(["coretemp Package id 0", "k10temp Tctl"].into_iter().all(of_the_processor));
    assert!(!["nvme Composite", "amdgpu edge", "iwlwifi_1 temp1"].into_iter().any(of_the_processor));
}

#[test]
fn a_panicking_sample_does_not_end_the_alerts() {
    let bed = TestBed::new();
    bed.core.config.set("system_alerts", true.into()).unwrap();
    let samples = Arc::new(AtomicUsize::new(0));
    let n = samples.clone();
    let sampler: Sampler = Arc::new(move || {
        assert!(n.fetch_add(1, Ordering::Relaxed) > 0, "a bad sensor");
        Reading::default()
    });
    let pro = Proactive::new(bed.core.clone(), bed.services.clone(), sampler);
    pro.start();
    let first = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| bed.time.advance(SAMPLE)));
    assert!(first.is_err());
    bed.time.advance(SAMPLE);
    assert_eq!((samples.load(Ordering::Relaxed), bed.time.armed()), (2, 1));
}
