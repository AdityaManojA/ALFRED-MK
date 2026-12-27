//! The tool-call loop guard (rules D1-D8) and the threads the tools run on.
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use alfred_core::link::ToolCall;
use alfred_core::logging::chat;
use alfred_core::text::elide;
use alfred_core::time::Workers;
use alfred_core::{Registry, ToolCtx, ToolResult, Tunables, Value};
use parking_lot::Mutex;

const NO_TOOL: &str = "[ALREADY_DONE] No tool is needed for this. Just say it to the user.";
const TOO_MANY: &str =
    "[ALREADY_DONE] Too many tool calls for one request. Answer the user with what you have.";
const STOPPED: &str = "[STOPPED] The user stopped this. Say nothing.";
const SILENT: Option<&str> = Some("SILENT");
/// Characters of a tool's arguments, and of its result, in the chat log.
const LOGGED: usize = 600;
/// Tool threads alive at once, those that outlived their timeout included.
const MAX_ALIVE: usize = 12;

#[derive(Debug, Clone, PartialEq)]
pub struct ToolReply {
    pub text: String,
    pub scheduling: Option<&'static str>,
    /// None when the call was refused, cancelled or is still running.
    pub result: Option<ToolResult>,
    pub executed: bool,
    /// The text says why it did not work, or repeats that.
    pub failed: bool,
}
impl ToolReply {
    pub fn plain(text: impl Into<String>, scheduling: Option<&'static str>) -> Self {
        Self { text: text.into(), scheduling, result: None, executed: false, failed: false }
    }
}

pub type Done = Box<dyn FnOnce(ToolReply) + Send>;
pub type MakeCtx = Box<dyn Fn() -> ToolCtx + Send + Sync>;
/// (tool, result, private) of a result that came after its timeout or its connection.
pub type OnLate = Arc<dyn Fn(&str, ToolResult, bool) + Send + Sync>;

pub enum Started {
    Refused(ToolReply),
    /// `done` will be called, unless the caller gives up first.
    Running(Ticket),
}

enum Phase {
    Waiting(Done),
    GaveUp,
    Over,
}
struct Job {
    call: ToolCall,
    key: String,
    epoch: u64,
    scheduling: Option<&'static str>,
    ctx: ToolCtx,
    phase: Mutex<Phase>,
}

pub struct Ticket {
    job: Arc<Job>,
    pub timeout_s: f64,
}
impl Ticket {
    /// The tool sees it in ToolCtx::wait; a call that has not started never will.
    pub fn cancel(&self) {
        self.job.ctx.cancel.set();
    }
    /// After the timeout, or when the link is gone: what to answer now. The result will go to
    /// on_late. None when the tool finished in the meantime, and `done` has it.
    pub fn give_up(&self) -> Option<ToolReply> {
        let mut phase = self.job.phase.lock();
        if !matches!(*phase, Phase::Waiting(_)) {
            return None;
        }
        *phase = Phase::GaveUp;
        let name = &self.job.call.name;
        let text = format!("Still working on {name}. I will tell you when it is done.");
        Some(ToolReply { executed: true, ..ToolReply::plain(text, self.job.scheduling) })
    }
    /// The user stopped it: what to answer now. Nobody is told when it ends.
    pub fn stop(&self) -> Option<ToolReply> {
        self.cancel();
        self.give_up().map(|reply| ToolReply { text: STOPPED.into(), ..reply })
    }
    pub fn stopped(&self) -> bool {
        self.job.ctx.cancel.is_set()
    }
    pub fn private(&self) -> bool {
        self.job.ctx.private
    }
    pub fn name(&self) -> &str {
        &self.job.call.name
    }
    pub fn running(&self) -> bool {
        !matches!(*self.job.phase.lock(), Phase::Over)
    }
    /// The same tool with the same arguments.
    pub fn is(&self, call: &ToolCall) -> bool {
        let args = |c: &ToolCall| norm(&Value::Object(c.args.clone()));
        self.job.call.name == call.name && args(&self.job.call) == args(call)
    }
}

#[derive(Default)]
struct Guard {
    epoch: Option<u64>,
    /// key -> (times run, last result, whether it failed)
    ledger: HashMap<String, (u32, String, bool)>,
    /// Executed calls this epoch.
    count: u32,
    streak: u32,
    alive: usize,
    queue: VecDeque<Arc<Job>>,
}

pub struct Dispatcher {
    registry: Arc<Registry>,
    workers: Arc<dyn Workers>,
    make_ctx: MakeCtx,
    on_late: OnLate,
    calls_per_epoch: u32,
    cap: usize,
    guard: Mutex<Guard>,
}

/// Strings trimmed and lower-cased, keys sorted, nulls dropped.
fn norm(v: &Value) -> Value {
    match v {
        Value::String(s) => s.trim().to_lowercase().into(),
        Value::Array(a) => a.iter().map(norm).collect(),
        Value::Object(m) => {
            let sorted: BTreeMap<_, _> = m.iter().filter(|(_, v)| !v.is_null()).collect();
            Value::Object(sorted.into_iter().map(|(k, v)| (k.clone(), norm(v))).collect())
        }
        other => other.clone(),
    }
}

/// The arguments for the chat log, without what was typed into a password field.
fn shown(call: &ToolCall, result: &str) -> String {
    if result.contains("password field") {
        return "(hidden)".into();
    }
    let mut args = call.args.clone();
    if call.name == "computer_control" && args.contains_key("text") {
        args.insert("text".into(), "(hidden)".into()); // it types blind: the field may be a password's
    }
    elide(&Value::Object(args).to_string(), LOGGED)
}

/// One running thread; dropping it (also when the thread could not start) lets the next one in.
struct Slot(Arc<Dispatcher>);
impl Drop for Slot {
    fn drop(&mut self) {
        let next = {
            let mut g = self.0.guard.lock();
            let next = g.queue.pop_front();
            if next.is_none() {
                g.alive -= 1;
            }
            next
        };
        if let Some(job) = next {
            self.0.launch(job);
        }
    }
}

impl Dispatcher {
    pub fn new(
        registry: Arc<Registry>,
        workers: Arc<dyn Workers>,
        t: &Tunables,
        make_ctx: MakeCtx,
        on_late: OnLate,
    ) -> Arc<Self> {
        Arc::new(Self {
            registry,
            workers,
            make_ctx,
            on_late,
            calls_per_epoch: t.calls_per_epoch,
            cap: t.result_cap_chars,
            guard: Mutex::default(),
        })
    }

    /// Judges the call at once and, when it may run, starts it on a thread of its own.
    pub fn start(self: &Arc<Self>, call: ToolCall, epoch: u64, tools_allowed: bool, done: Done) -> Started {
        let name = call.name.clone();
        let refuse = |text: String, scheduling, failed| {
            log::info!("tool.refused name={name} epoch={epoch}");
            chat(&format!("tool {name}"), &format!("refused: {}", elide(&text, LOGGED)));
            self.guard.lock().streak += 1; // D8
            Started::Refused(ToolReply { failed, ..ToolReply::plain(text, scheduling) })
        };
        let Some(tool) = self.registry.get(&name) else {
            return refuse(format!("Unknown tool: {name}"), None, true); // D1
        };
        if !tools_allowed {
            return refuse(NO_TOOL.into(), SILENT, false); // D2
        }
        let key = match tool.once_per_request {
            true => name.clone(),
            false => format!("{name}{}", norm(&Value::Object(call.args.clone()))),
        };
        let refusal = {
            let mut g = self.guard.lock();
            if g.epoch != Some(epoch) {
                g.epoch = Some(epoch); // D3
                g.ledger.clear();
                g.count = 0;
            }
            let ran = g.ledger.get(&key);
            if g.count >= self.calls_per_epoch {
                Some((TOO_MANY.to_owned(), None, false)) // D4
            } else if let Some((_, last, failed)) = ran.filter(|r| r.0 >= tool.repeat.max(1)) {
                let last: String = last.chars().take(300).collect(); // D5
                let text = format!("[ALREADY_DONE] {name} already ran for this request. Result: {last}");
                Some((text, SILENT, *failed))
            } else {
                g.ledger.entry(key.clone()).or_insert((0, "It is still running.".into(), false)).0 += 1;
                g.count += 1;
                g.streak = 0; // D8
                None
            }
        };
        if let Some((text, scheduling, failed)) = refusal {
            return refuse(text, scheduling, failed);
        }
        if !tool.blocking {
            // a long job: the app may be gone before its result comes
            chat(&format!("tool {name}"), &format!("{} started", shown(&call, "")));
        }
        let job = Arc::new(Job {
            call,
            key,
            epoch,
            scheduling: tool.scheduling.map(|s| s.wire()),
            ctx: (self.make_ctx)(),
            phase: Mutex::new(Phase::Waiting(done)),
        });
        let ticket = Ticket { job: job.clone(), timeout_s: tool.timeout_s };
        let now = {
            let mut g = self.guard.lock();
            if g.alive < MAX_ALIVE {
                g.alive += 1;
                Some(job)
            } else {
                g.queue.push_back(job);
                None
            }
        };
        if let Some(job) = now {
            self.launch(job);
        }
        Started::Running(ticket)
    }

    /// Blocking, for tools that call tools.
    pub fn run(self: &Arc<Self>, call: ToolCall, epoch: u64) -> ToolReply {
        let (tx, rx) = mpsc::channel();
        let done = Box::new(move |reply| {
            let _ = tx.send(reply);
        });
        match self.start(call, epoch, true, done) {
            Started::Refused(reply) => reply,
            Started::Running(ticket) => {
                let limit = Duration::try_from_secs_f64(ticket.timeout_s).unwrap_or(Duration::MAX);
                (rx.recv_timeout(limit).ok())
                    .or_else(|| ticket.give_up())
                    .or_else(|| rx.recv().ok())
                    .unwrap_or_else(|| ToolReply::plain("Cancelled.", SILENT))
            }
        }
    }

    /// Consecutive calls that were not executed.
    pub fn suppressed_streak(&self) -> u32 {
        self.guard.lock().streak
    }
    pub fn reset_streak(&self) {
        self.guard.lock().streak = 0;
    }

    fn launch(self: &Arc<Self>, job: Arc<Job>) {
        let (me, slot) = (self.clone(), Slot(self.clone()));
        let name = format!("tool-{}", job.call.name);
        self.workers.spawn(
            &name,
            Box::new(move || {
                let _slot = slot;
                me.execute(&job);
            }),
        );
    }

    fn execute(&self, job: &Job) {
        let name = job.call.name.as_str();
        let cancelled = job.ctx.cancel.is_set(); // while it was queued: it must never start
        let result = (!cancelled).then(|| {
            let args = Value::Object(job.call.args.clone());
            self.registry.call(name, args, &job.ctx, self.cap) // D6
        });
        let said = result.as_ref().map_or("cancelled", |r| &r.text);
        chat(&format!("tool {name}"), &format!("{} -> {}", shown(&job.call, said), elide(said, LOGGED)));
        {
            let mut g = self.guard.lock();
            if g.epoch == Some(job.epoch) {
                match (&result, g.ledger.get_mut(&job.key)) {
                    (Some(r), Some(entry)) => (entry.1, entry.2) = (r.text.clone(), r.failed),
                    (None, Some(entry)) => {
                        entry.0 = entry.0.saturating_sub(1); // it did not use up the real call
                        g.count = g.count.saturating_sub(1);
                    }
                    _ => {}
                }
            }
        }
        let phase = std::mem::replace(&mut *job.phase.lock(), Phase::Over);
        match (phase, result) {
            (Phase::Waiting(done), Some(r)) => done(ToolReply {
                text: r.text.clone(),
                scheduling: if r.silent { SILENT } else { job.scheduling }, // D7
                failed: r.failed,
                result: Some(r),
                executed: true,
            }),
            (Phase::Waiting(done), None) => done(ToolReply::plain("Cancelled.", SILENT)),
            // Nobody is told about a cancelled call; one that the user stopped was promised an answer.
            (Phase::GaveUp, Some(r)) if !job.ctx.cancel.is_unwanted() => {
                (self.on_late)(name, r, job.ctx.private);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;
