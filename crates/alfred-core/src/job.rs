//! What the screen is told about a tool at work (`Event::Job`), and the Stop button's way back to it.
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::bus::{Event, EventKind, Subscription};
use crate::logging::hide_passwords;
use crate::marks::plain_line;
use crate::{ErrorKind, Res, ToolCtx};

/// The longest title of a job.
const TITLE: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobEnd {
    Done,
    /// It has a question for the user.
    Asks,
    Stopped,
    Failed,
}

/// How far one part of a divided job is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Waits,
    Works,
    Ended(JobEnd),
}

/// One tool at work. Dropping it tells its end, on every way out.
pub struct Working<'a> {
    ctx: &'a ToolCtx,
    id: u64,
    name: &'a str,
    title: String,
    end: Cell<JobEnd>,
    /// What it answered.
    said: RefCell<Option<String>>,
    model: RefCell<String>,
    _stop: Option<Subscription>,
}
impl<'a> Working<'a> {
    /// A tool without steps.
    pub fn tool(ctx: &'a ToolCtx, name: &'a str) -> Self {
        Self::new(ctx, name, String::new(), None)
    }
    /// A job of many steps for `goal`; Event::StopJob cancels it.
    pub fn steps(ctx: &'a ToolCtx, name: &'a str, goal: &str) -> Self {
        Self::new(ctx, name, plain_line(&hide_passwords(goal), TITLE), Some("Starting"))
    }
    fn new(ctx: &'a ToolCtx, name: &'a str, title: String, step: Option<&str>) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let stop = step.map(|_| {
            let cancel = ctx.cancel.clone();
            let handler = move |e: &Event| {
                if *e == (Event::StopJob { id }) {
                    cancel.stop();
                }
            };
            ctx.core.bus.subscribe(&[EventKind::StopJob], Arc::new(handler))
        });
        let (end, said, model) = (Cell::new(JobEnd::Failed), RefCell::default(), RefCell::default());
        let job = Self { ctx, id, name, title, end, said, model, _stop: stop };
        job.tell(step, None);
        job
    }
    pub fn step(&self, words: &str) {
        self.tell(Some(words), None);
    }
    /// What the current step is made of.
    pub fn parts(&self, parts: &[(String, Part)]) {
        let short = |(title, part): &(String, Part)| (plain_line(&hide_passwords(title), TITLE), *part);
        let parts = parts.iter().map(short).collect();
        self.ctx.core.bus.publish(Event::JobParts { id: self.id, parts });
    }
    /// Who answered last.
    pub fn model(&self, model: &str) {
        if self.model.replace(model.into()) != model {
            self.ctx.core.bus.publish(Event::JobModel { id: self.id, model: model.into() });
        }
    }
    /// How it will have ended. Without this it failed, or was stopped.
    pub fn ends(&self, end: JobEnd) {
        self.end.set(end);
    }
    /// What the tool answers; the panel keeps it for a moment.
    pub fn told(&self, answer: &Res<String>) {
        let say = answer.as_ref().unwrap_or_else(|e| &e.say);
        self.said.replace(Some(hide_passwords(say)));
        if answer.as_ref().is_err_and(|e| e.kind == ErrorKind::NeedsUser) {
            self.ends(JobEnd::Asks);
        }
    }
    fn tell(&self, step: Option<&str>, end: Option<JobEnd>) {
        let (name, title, step) = (self.name.into(), self.title.clone(), step.map(Into::into));
        self.ctx.core.bus.publish(Event::Job { id: self.id, name, title, step, end });
    }
}
impl Drop for Working<'_> {
    fn drop(&mut self) {
        let end = match self.end.get() {
            JobEnd::Failed if self.ctx.cancel.is_set() => JobEnd::Stopped,
            end => end,
        };
        self.tell(self.said.take().as_deref(), Some(end));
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
        let (a, b) = (Working::steps(&one, "browser_task", "x"), Working::steps(&two, "app_task", ""));
        bed.core.bus.publish(Event::StopJob { id: a.id });
        assert_eq!((one.cancel.is_set(), two.cancel.is_set()), (true, false));
        assert!(!one.cancel.is_unwanted(), "what it did is still told");
        b.ends(JobEnd::Done);
        let id = b.id;
        drop((a, b));
        assert_eq!(ends(&bed), [JobEnd::Stopped, JobEnd::Done]);
        bed.core.bus.publish(Event::StopJob { id });
        assert!(!two.cancel.is_set());
    }

    #[test]
    fn the_title_is_short_and_the_answer_comes_with_the_end() {
        let bed = TestBed::new();
        let ctx = bed.ctx();
        let job =
            Working::steps(&ctx, "app_task", &format!("log in,\nmy password is hunter2 {}", "x".repeat(90)));
        job.told(&Err(crate::AlfredError::needs_user("Allow Accessibility.")));
        drop(job);
        let Some(Event::Job { title, step, end, .. }) = bed.seen(EventKind::Job).pop() else { panic!() };
        assert!(title.starts_with("log in, my password is ***") && title.chars().count() == TITLE, "{title}");
        assert_eq!((step.as_deref(), end), (Some("Allow Accessibility."), Some(JobEnd::Asks)));
    }

    #[test]
    fn a_job_that_says_nothing_failed() {
        let bed = TestBed::new();
        drop(Working::tool(&bed.ctx(), "web_search"));
        assert_eq!(ends(&bed), [JobEnd::Failed]);
    }
}
