//! The one gate for destructive actions. Only a human click runs the parked action.
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Weak};

use parking_lot::Mutex;

use crate::bus::{Bus, Event, EventKind, Outcome};
use crate::time::{TimerId, Timers, Workers};

pub fn pending(title: &str) -> String {
    format!(
        "[CONFIRMATION_PENDING] I have put a confirmation on screen for: {title}. Say ONE \
             short sentence telling the user to press Yes or No on screen. Do not say it is done \
             and do not call this tool again."
    )
}
pub fn busy(title: &str) -> String {
    format!(
        "There is already a confirmation waiting on screen for: {title}. Ask the user to \
             answer that one first."
    )
}
pub const NO_UI: &str = "I cannot do that without the on-screen confirmation, and no window is open.";

pub type Action = Box<dyn FnOnce() -> crate::Res<String> + Send>;
pub type Announce = Arc<dyn Fn(&str) + Send + Sync>;

struct Pending {
    id: u64,
    key: String,
    title: String,
    run: Action,
    timer: TimerId,
}

pub struct Confirm {
    me: Weak<Confirm>,
    bus: Bus,
    timers: Arc<dyn Timers>,
    workers: Arc<dyn Workers>,
    timeout_s: f64,
    announce: Announce,
    pending: Mutex<(u64, Option<Pending>)>,
}
impl Confirm {
    /// Subscribes to ConfirmAnswered.
    pub fn new(
        bus: Bus,
        timers: Arc<dyn Timers>,
        workers: Arc<dyn Workers>,
        timeout_s: f64,
        announce: Announce,
    ) -> Arc<Self> {
        let gate = Arc::new_cyclic(|me| Self {
            me: me.clone(),
            bus,
            timers,
            workers,
            timeout_s,
            announce,
            pending: Mutex::default(),
        });
        let me = Arc::downgrade(&gate);
        gate.bus
            .subscribe(
                &[EventKind::ConfirmAnswered],
                Arc::new(move |e| {
                    if let (Some(g), Event::ConfirmAnswered { key, accepted }) = (me.upgrade(), e) {
                        g.resolve(key, *accepted);
                    }
                }),
            )
            .forever();
        gate
    }
    /// Returns at once: NO_UI when nobody subscribes to ConfirmRequested; busy() while another is
    /// pending (never replaced); else publishes ConfirmRequested and returns pending().
    pub fn request(&self, key: &str, title: &str, detail: &str, run: Action) -> String {
        if !self.bus.has_subscribers(EventKind::ConfirmRequested) {
            return NO_UI.into();
        }
        {
            let mut slot = self.pending.lock();
            if let Some(p) = &slot.1 {
                return busy(&p.title);
            }
            slot.0 += 1;
            let (id, me) = (slot.0, self.me.clone());
            let timer = self.timers.after(
                self.timeout_s,
                Box::new(move || {
                    if let Some(g) = me.upgrade() {
                        g.close(|p| p.id == id, Outcome::Expired);
                    }
                }),
            );
            slot.1 = Some(Pending { id, key: key.into(), title: title.into(), run, timer });
        }
        self.bus.publish(Event::ConfirmRequested {
            key: key.into(),
            title: title.into(),
            detail: detail.into(),
            timeout_s: self.timeout_s,
        });
        pending(title)
    }
    pub fn pending_title(&self) -> Option<String> {
        self.pending.lock().1.as_ref().map(|p| p.title.clone())
    }
    /// Wrong or stale key: ignored. No: ConfirmClosed(No), announces "Cancelled: <title>.".
    /// Yes: ConfirmClosed(Yes), then runs the action on a worker; its sentence, or
    /// "That failed: <error>", is announced, and ConfirmDone says which it was. Expiry: ConfirmClosed(Expired), nothing announced.
    pub fn resolve(&self, key: &str, accepted: bool) {
        let outcome = if accepted { Outcome::Yes } else { Outcome::No };
        let Some(p) = self.close(|p| p.key == key, outcome) else { return };
        let (announce, bus) = (self.announce.clone(), self.bus.clone());
        if !accepted {
            return announce(&format!("Cancelled: {}.", p.title));
        }
        self.workers.spawn(
            "confirm",
            Box::new(move || {
                let (run, key) = (p.run, p.key);
                let done = catch_unwind(AssertUnwindSafe(run));
                bus.publish(Event::ConfirmDone { key, ok: matches!(done, Ok(Ok(_))) });
                announce(&match done {
                    Ok(Ok(text)) if !text.is_empty() => text,
                    Ok(Ok(_)) => "Done.".into(),
                    Ok(Err(e)) => format!("That failed: {e}"),
                    Err(_) => "That failed: an internal error.".into(),
                });
            }),
        );
    }
    pub fn cancel_all(&self, outcome: Outcome) {
        self.close(|_| true, outcome);
    }

    fn close(&self, wanted: impl Fn(&Pending) -> bool, outcome: Outcome) -> Option<Pending> {
        let p = self.pending.lock().1.take_if(|p| wanted(p))?;
        self.timers.cancel(p.timer);
        self.bus.publish(Event::ConfirmClosed { key: p.key.clone(), outcome });
        Some(p)
    }
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use crate::testkit::{FakeTime, InlineWorkers, TestBed};

    /// A bed, and a counter of how often the parked action ran.
    fn ask(bed: &TestBed, key: &str, title: &str) -> (String, Arc<Mutex<u32>>) {
        let ran = Arc::new(Mutex::new(0));
        let count = ran.clone();
        let run = Box::new(move || {
            *count.lock() += 1;
            Ok("Closed Notes.".to_owned())
        });
        (bed.gate.request(key, title, "Unsaved work is lost.", run), ran)
    }
    fn closed(bed: &TestBed) -> Vec<Outcome> {
        let of = |e| if let Event::ConfirmClosed { outcome, .. } = e { Some(outcome) } else { None };
        bed.seen(EventKind::ConfirmClosed).into_iter().filter_map(of).collect()
    }

    #[test]
    fn strings_are_exact() {
        assert_eq!(
            pending("X"),
            "[CONFIRMATION_PENDING] I have put a confirmation on screen for: X. Say ONE short sentence \
             telling the user to press Yes or No on screen. Do not say it is done and do not call this \
             tool again."
        );
        assert_eq!(
            busy("X"),
            "There is already a confirmation waiting on screen for: X. Ask the user to answer that one \
             first."
        );
    }

    #[test]
    fn nothing_runs_before_yes_and_never_twice() {
        let bed = TestBed::new();
        let (said, ran) = ask(&bed, "kill_7", "Force-quit Notes");
        assert_eq!(said, pending("Force-quit Notes"));
        bed.gate.resolve("wrong", true);
        assert_eq!((*ran.lock(), bed.gate.pending_title()), (0, Some("Force-quit Notes".into())));
        assert_eq!(bed.answer(true), "Closed Notes.");
        bed.gate.resolve("kill_7", true);
        assert_eq!((*ran.lock(), closed(&bed), bed.time.armed()), (1, vec![Outcome::Yes], 0));
    }

    #[test]
    fn a_second_request_never_replaces_the_first() {
        let bed = TestBed::new();
        let (_, first) = ask(&bed, "a", "Restart");
        let (said, second) = ask(&bed, "b", "Send the email");
        assert_eq!(said, busy("Restart"));
        bed.gate.resolve("b", true);
        bed.gate.resolve("a", true);
        assert_eq!((*first.lock(), *second.lock()), (1, 0));
        assert_eq!(ask(&bed, "b", "Send").0, pending("Send"));
    }

    #[test]
    fn no_expiry_and_cancel_never_run_it() {
        let bed = TestBed::new();
        let (_, ran) = ask(&bed, "k", "Restart");
        assert_eq!(bed.answer(false), "Cancelled: Restart.");
        ask(&bed, "k", "Restart");
        bed.time.advance(89.0);
        assert!(bed.gate.pending_title().is_some());
        bed.time.advance(2.0);
        bed.gate.resolve("k", true); // a late click
        bed.gate.cancel_all(Outcome::No); // nothing pending: nothing published
        ask(&bed, "k", "Restart");
        bed.gate.cancel_all(Outcome::No);
        assert_eq!(closed(&bed), [Outcome::No, Outcome::Expired, Outcome::No]);
        assert_eq!((*ran.lock(), bed.session.texts().len(), bed.time.armed()), (0, 1, 0));
    }

    #[test]
    fn failures_and_panics_are_announced() {
        let bed = TestBed::new();
        let said = |run: Action| {
            bed.gate.request("k", "Delete", "", run);
            bed.answer(true)
        };
        assert_eq!(said(Box::new(|| crate::bail!("disk is full"))), "That failed: disk is full");
        assert_eq!(said(Box::new(|| panic!("x"))), "That failed: an internal error.");
        assert_eq!(said(Box::new(|| Ok(String::new()))), "Done.");
        let done = |ok| Event::ConfirmDone { key: "k".into(), ok };
        assert_eq!(bed.seen(EventKind::ConfirmDone), [done(false), done(false), done(true)]);
    }

    #[test]
    fn refuses_without_a_window() {
        let gate = Confirm::new(Bus::new(), FakeTime::new(), Arc::new(InlineWorkers), 90.0, Arc::new(|_| {}));
        assert_eq!(gate.request("k", "Restart", "", Box::new(|| Ok("x".into()))), NO_UI);
        assert_eq!(gate.pending_title(), None);
    }
}
