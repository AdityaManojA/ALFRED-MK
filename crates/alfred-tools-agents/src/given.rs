//! What a browser or app job is given, what of it goes to the log, and how the model is asked for a step.
use std::cell::{Cell, RefCell};
use std::collections::HashSet;

use alfred_core::logging::hide_passwords;
use alfred_core::services::{Ask, Llm};
use alfred_core::{Res, ToolCtx, Value};

use crate::browser_task::{head, text_of};

/// For a job that can wait for the user's Yes.
pub(crate) const RISKY: &str = " When you stop with \"ask\" before a step that buys, pays, books, sends, posts or deletes, \
                     add \"risky\":true and say in at most 100 characters exactly what you will do, with every name and \
                     amount: the user answers Yes or No to that line, and after a Yes you go on. Never add it \
                     for a choice, a login or a password.";

/// How `Llm::trouble` begins when every model has used up its day (`sentence` in alfred-gemini's limits.rs).
const DAY_IS_OVER: &str = "The Gemini quota for today is used up";

/// What a job is given, and what the one who gave it can see afterwards.
pub(crate) struct Given<'a> {
    pub goal: &'a str,
    /// The user's own words: the addresses in them may be opened.
    pub asked: &'a str,
    /// More for the prompt that others read somewhere, between marker lines. It never goes to the log.
    pub found: String,
    /// The addresses they saw.
    pub known: HashSet<String>,
    /// Asks the user about a risky step and waits; an error is no Yes. None: the job ends with the question.
    pub approve: Option<&'a dyn Fn(&str) -> Res<()>>,
    /// Its steps, once it has ended.
    pub did: RefCell<Vec<String>>,
    /// It clicked, typed or pressed something.
    pub acted: Cell<bool>,
}
impl<'a> Given<'a> {
    pub fn new(goal: &'a str, asked: &'a str) -> Self {
        let (found, known) = Default::default();
        Self { goal, asked, found, known, approve: None, did: RefCell::default(), acted: Cell::new(false) }
    }
}

pub(crate) struct Brief<'a> {
    pub given: &'a Given<'a>,
    pub intro: &'a str,
    pub source: &'a str,
    pub steps: &'a str,
    /// More rules for this kind of job.
    pub rules: &'a str,
}

/// One line of the trace, in alfred.log. {:?} keeps page text and model text on that line. `quiet`: only what
/// kind of step it was.
pub(crate) fn trace_step(quiet: bool, n: usize, seen: &str, step: &Value, result: &str) {
    if quiet {
        return log::info!("task.step n={n} do={:?}", head(&text_of(step, "do", ""), 20));
    }
    let hidden = result.contains("password field");
    let step = if hidden { "(hidden)".into() } else { hide_passwords(&step.to_string()) };
    let place = seen.lines().next().unwrap_or_default();
    log::info!(
        "task.step n={n} at={:?} step={} result={:?}",
        head(place, 300),
        head(&step, 600),
        head(result, 300)
    );
}

/// A private turn, and a job that works with what others read in files and pages: none of that is for the log.
pub(crate) fn quiet(ctx: &ToolCtx, brief: &Brief) -> bool {
    ctx.private || !brief.given.found.is_empty()
}

/// The model's next step. Models fail for a moment (a full minute's quota, an overload, a reply
/// that is not JSON), and that must not end a job that is half done. `key`: what it must have.
pub(crate) fn next_step(ctx: &ToolCtx, llm: &dyn Llm, ask: &Ask, key: &str, n: usize) -> Option<Value> {
    next_answer(ctx, llm, ask, n, |answer| {
        let step = match answer {
            Value::Array(all) => all.into_iter().next()?, // a plan of several steps: the first one
            step => step,
        };
        step.get(key).is_some().then_some(step)
    })
}
/// `take`: what of an answer can be used.
pub(crate) fn next_answer(
    ctx: &ToolCtx,
    llm: &dyn Llm,
    ask: &Ask,
    n: usize,
    take: impl Fn(Value) -> Option<Value>,
) -> Option<Value> {
    for pause in [0.0, 1.0, 20.0] {
        if pause > 0.0 && ctx.wait(pause) {
            return None;
        }
        let answer = llm.json(ask);
        let keys = answer.as_ref().map(|a| a.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()));
        match answer.and_then(&take) {
            Some(step) => return Some(step),
            // only its keys: it can hold what was read. None: no model answered, or not with JSON
            None => log::warn!("task.no_step n={n} keys={keys:?}"),
        }
        if llm.trouble().is_some_and(|why| why.starts_with(DAY_IS_OVER)) {
            return None; // it comes back in hours, not in seconds
        }
    }
    None
}
