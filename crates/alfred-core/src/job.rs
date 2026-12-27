//! What the screen is told about a tool at work (`Event::Job`), and the Stop button's way back to it.
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::ToolCtx;
use crate::bus::{Event, EventKind, Subscription};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobEnd {
    Done,
    /// It has a question for the user.
    Asks,
    Stopped,
    Failed,
}

/// One tool at work. Dropping it tells its end, on every way out.
pub struct Working<'a> {
    ctx: &'a ToolCtx,
    id: u64,
    name: &'a str,
    end: Cell<JobEnd>,
    _stop: Option<Subscription>,
}
impl<'a> Working<'a> {
    /// A tool without steps.
    pub fn tool(ctx: &'a ToolCtx, name: &'a str) -> Self {
        Self::new(ctx, name, None)
    }
    /// A job of many steps; Event::StopJob cancels it.
    pub fn steps(ctx: &'a ToolCtx, name: &'a str) -> Self {
        Self::new(ctx, name, Some("Starting"))
    }
    fn new(ctx: &'a ToolCtx, name: &'a str, step: Option<&str>) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let stop = step.map(|_| {
            let cancel = ctx.cancel.clone();
            let handler = move |e: &Event| {
                if *e == (Event::StopJob { id }) {
                    cancel.set();
                }
            };
            ctx.core.bus.subscribe(&[EventKind::StopJob], Arc::new(handler))
        });
        let job = Self { ctx, id, name, end: Cell::new(JobEnd::Failed), _stop: stop };
        job.tell(step, None);
        job
    }
    pub fn step(&self, words: &str) {
        self.tell(Some(words), None);
    }
    /// How it will have ended. Without this it failed, or was stopped.
    pub fn ends(&self, end: JobEnd) {
        self.end.set(end);
    }
    fn tell(&self, step: Option<&str>, end: Option<JobEnd>) {
        let (name, step) = (self.name.into(), step.map(Into::into));
        self.ctx.core.bus.publish(Event::Job { id: self.id, name, step, end });
    }
}
impl Drop for Working<'_> {
    fn drop(&mut self) {
        let end = match self.end.get() {
            JobEnd::Failed if self.ctx.cancel.is_set() => JobEnd::Stopped,
            end => end,
        };
        self.tell(None, Some(end));
    }
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use crate::testkit::TestBed;

    fn ends(bed: &TestBed) -> Vec<JobEnd> {
        let end = |e| if let Event::Job { end, .. } = e { end } else { None };
        bed.seen(EventKind::Job).into_iter().filter_map(end).collect()
    }

    #[test]
    fn stop_reaches_the_one_job_it_names_and_only_while_it_runs() {
        let bed = TestBed::new();
        let (one, two) = (bed.ctx(), bed.ctx());
        let (a, b) = (Working::steps(&one, "browser_task"), Working::steps(&two, "app_task"));
        bed.core.bus.publish(Event::StopJob { id: a.id });
        assert_eq!((one.cancel.is_set(), two.cancel.is_set()), (true, false));
        b.ends(JobEnd::Done);
        let id = b.id;
        drop((a, b));
        assert_eq!(ends(&bed), [JobEnd::Stopped, JobEnd::Done]);
        bed.core.bus.publish(Event::StopJob { id });
        assert!(!two.cancel.is_set());
    }

    #[test]
    fn a_job_that_says_nothing_failed() {
        let bed = TestBed::new();
        drop(Working::tool(&bed.ctx(), "web_search"));
        assert_eq!(ends(&bed), [JobEnd::Failed]);
    }
}
