//! The tool registry: the only API a tool file needs.
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::{Condvar, Mutex};
use serde_json::{Map, Value, json};

use crate::boot::Core;
use crate::bus::{Event, Level};
use crate::confirm::Confirm;
use crate::job::{JobEnd, Working};
use crate::platform::{Perm, Platform};
use crate::services::{Prompt, Services};
use crate::{AlfredError, ErrorKind, Res, bail};

// ---- schema helpers (Gemini function-declaration dialect, upper-case types) ----
fn typed(kind: &str, description: &str) -> Value {
    json!({"type": kind, "description": description})
}
pub fn string(description: &str) -> Value {
    typed("STRING", description)
}
pub fn number(description: &str) -> Value {
    typed("NUMBER", description)
}
pub fn integer(description: &str) -> Value {
    typed("INTEGER", description)
}
pub fn boolean(description: &str) -> Value {
    typed("BOOLEAN", description)
}
pub fn object(description: &str) -> Value {
    typed("OBJECT", description)
}
/// An array of strings.
pub fn strings(description: &str) -> Value {
    array(json!({"type": "STRING"}), description)
}
/// An array of anything else; `items` is that schema.
pub fn array(items: Value, description: &str) -> Value {
    json!({"type": "ARRAY", "items": items, "description": description})
}

// ---- arguments (the model sends loose types; never trust them) ----
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Args(pub Map<String, Value>);
impl Args {
    /// Keeps objects only, and drops nulls.
    pub fn from_value(v: Value) -> Self {
        match v {
            Value::Object(m) => Self(m.into_iter().filter(|(_, v)| !v.is_null()).collect()),
            _ => Self::default(),
        }
    }
    pub fn raw(&self, key: &str) -> Option<&Value> {
        self.0.get(key)
    }
    pub fn has(&self, key: &str) -> bool {
        self.0.contains_key(key)
    }
    /// Trimmed text, "" when absent. 5.0 reads "5", true reads "true".
    pub fn str(&self, key: &str) -> String {
        self.str_or(key, "")
    }
    pub fn str_or(&self, key: &str, default: &str) -> String {
        self.0.get(key).map_or_else(|| default.to_owned(), plain)
    }
    /// Err "'<v>' is not a number."; "" and absent give the default. "1,200" is 1200.
    pub fn num(&self, key: &str, default: f64) -> Res<f64> {
        let v = self.str(key);
        if v.is_empty() {
            return Ok(default);
        }
        match v.replace(',', "").parse::<f64>() {
            Ok(x) if x.is_finite() => Ok(x),
            _ => bail!("'{v}' is not a number."),
        }
    }
    pub fn int(&self, key: &str, default: i64) -> Res<i64> {
        Ok(self.num(key, default as f64)? as i64)
    }
    pub fn bool(&self, key: &str, default: bool) -> bool {
        match self.0.get(key) {
            None => default,
            Some(Value::Bool(b)) => *b,
            Some(Value::Number(n)) => n.as_f64() != Some(0.0),
            Some(v) => matches!(plain(v).to_lowercase().as_str(), "true" | "1" | "yes" | "on"),
        }
    }
    /// Trimmed non-empty entries; a plain string is split at commas.
    pub fn list(&self, key: &str) -> Vec<String> {
        let all: Vec<String> = match self.0.get(key) {
            Some(Value::Array(a)) => a.iter().map(plain).collect(),
            Some(v) => plain(v).split(',').map(|s| s.trim().to_owned()).collect(),
            None => vec![],
        };
        all.into_iter().filter(|s| !s.is_empty()).collect()
    }
    /// Lower-cased value with spaces and dashes as underscores; must be one of `allowed`.
    /// Err "Unknown <key> '<v>'. Use one of: a, b."
    pub fn choice(&self, key: &str, allowed: &[&str], default: &str) -> Res<String> {
        let v = self.str_or(key, default).to_lowercase().replace([' ', '-'], "_");
        if allowed.contains(&v.as_str()) {
            return Ok(v);
        }
        bail!("Unknown {key} '{v}'. Use one of: {}.", allowed.join(", "))
    }
}
/// How a loose value reads as text.
pub fn plain(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.trim().to_owned(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", f as i64),
            _ => n.to_string(),
        },
        other => other.to_string(),
    }
}

// ---- results ----
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Then {
    #[default]
    Nothing,
    Sleep,
    Shutdown,
    ClearChat,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolResult {
    pub text: String,
    /// The tool did not do it, and `text` says why. The model gets it as an error, not as a result.
    pub failed: bool,
    /// The reply goes with SILENT scheduling; the model stays quiet.
    pub silent: bool,
    /// Hold app prompts back this long afterwards (music just started).
    pub quiet_s: f64,
    /// JPEG shown to the model right after the tool response.
    pub image: Option<Vec<u8>>,
    /// e.g. "[IMAGE SOURCE: SCREEN CAPTURE]"
    pub image_note: String,
    /// What the session does after the reply.
    pub then: Then,
}
impl From<String> for ToolResult {
    fn from(text: String) -> Self {
        Self { text, ..Self::default() }
    }
}
impl From<&str> for ToolResult {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}
impl ToolResult {
    pub fn failure(text: impl Into<String>) -> Self {
        Self { text: text.into(), failed: true, ..Self::default() }
    }
}
pub type ToolOut = Res<ToolResult>;

// ---- context ----
/// A one-way flag a tool can wait on.
#[derive(Clone, Default)]
pub struct Cancel(Arc<(Mutex<bool>, Condvar, AtomicBool)>);
impl Cancel {
    /// Nobody waits for the result any more.
    pub fn set(&self) {
        self.0.2.store(true, Ordering::Relaxed);
        self.stop();
    }
    /// The user pressed Stop: what was done until then is still told.
    pub fn stop(&self) {
        *self.0.0.lock() = true;
        self.0.1.notify_all();
    }
    pub fn is_set(&self) -> bool {
        *self.0.0.lock()
    }
    /// By `set`, not only by `stop`.
    pub fn is_unwanted(&self) -> bool {
        self.0.2.load(Ordering::Relaxed)
    }
    /// Real time. True when cancelled. Tools use ToolCtx::wait instead.
    pub fn wait(&self, secs: f64) -> bool {
        let mut on = self.0.0.lock();
        if !*on {
            self.0.1.wait_for(&mut on, std::time::Duration::from_secs_f64(secs.max(0.0).min(1e9)));
        }
        *on
    }
}

pub type CallTool = Arc<dyn Fn(&str, Map<String, Value>) -> String + Send + Sync>;

#[derive(Clone)]
pub struct ToolCtx {
    pub core: Arc<Core>,
    pub services: Arc<Services>,
    pub platform: Arc<dyn Platform>,
    pub gate: Arc<Confirm>,
    pub cancel: Cancel,
    /// Last file the user dropped on the window.
    pub attached_file: Option<PathBuf>,
    /// Runs another tool (protocol_engine only). One loop guard per top-level call.
    pub call_tool: Option<CallTool>,
    /// The user asked about their screen: what comes of it stays out of the memory.
    pub private: bool,
}
impl ToolCtx {
    /// Speak later, when the conversation is idle. Never interrupts. A toast without a session.
    pub fn say(&self, text: &str, key: &str) {
        match self.services.session.get() {
            Some(s) => s.say(Prompt::announce(text).key(key).private(self.private)),
            None => self.toast(text, Level::Info),
        }
    }
    pub fn show(&self, title: &str, text: &str) {
        self.core.bus.publish(Event::ShowContent { title: title.into(), text: text.into() });
    }
    pub fn toast(&self, text: &str, level: Level) {
        self.core.bus.toast(text, level);
    }
    /// Refuses while the user has "Look only" on. Before every click, key and typed text.
    pub fn may_act(&self) -> Res<()> {
        self.core.config.may_act()
    }
    /// Keeps finished research in the notes' research area. What to add to the answer: nothing when there is
    /// no such area, for a private question, or after a stop. `undoable`: "undo that" may mean this.
    pub fn keep_research(&self, title: &str, text: &str, undoable: bool) -> &'static str {
        if self.private || self.cancel.is_set() {
            return "";
        }
        let day = self.core.clock.now().date();
        match self.core.guard.save_research(title, text, day) {
            None => "",
            Some(Ok(path)) => {
                if undoable {
                    let platform = self.platform.clone();
                    let undo = move || match platform.trash(&path.to_string_lossy()) {
                        Ok(()) => format!(
                            "Moved the saved research to the {}.",
                            if cfg!(windows) { "Recycle Bin" } else { "Trash" }
                        ),
                        Err(e) => e.say,
                    };
                    self.core.store.push_undo("save research", Box::new(undo));
                }
                " It is saved in your research folder."
            }
            Some(Err(e)) => {
                log::warn!("research.not_saved {e}");
                " I could not save it in your research folder."
            }
        }
    }
    /// Parks a destructive action behind the on-screen Yes/No. Return this unchanged.
    pub fn confirm(
        &self,
        key: &str,
        title: &str,
        detail: &str,
        run: impl FnOnce() -> Res<String> + Send + 'static,
    ) -> String {
        self.gate.request(key, title, detail, Box::new(run))
    }
    /// Pause inside a tool. True when the call was cancelled: stop then. Instant in tests.
    pub fn wait(&self, secs: f64) -> bool {
        self.core.clock.wait(secs, &self.cancel)
    }
}

// ---- a tool ----
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheduling {
    WhenIdle,
    Silent,
    Interrupt,
}
impl Scheduling {
    pub fn wire(self) -> &'static str {
        match self {
            Scheduling::WhenIdle => "WHEN_IDLE",
            Scheduling::Silent => "SILENT",
            Scheduling::Interrupt => "INTERRUPT",
        }
    }
}
/// Asked at every session setup: no network, no process. When unsure, true.
type Ready = fn(&Core, &Services) -> bool;
type ToolFn = Arc<dyn Fn(&Args, &ToolCtx) -> ToolOut + Send + Sync>;

#[derive(Clone)]
pub struct Tool {
    pub name: &'static str,
    pub description: String,
    pub params: Map<String, Value>,
    pub required: Vec<&'static str>,
    pub blocking: bool,
    pub declare_behavior: bool,
    pub scheduling: Option<Scheduling>,
    /// std::env::consts::OS values ("macos", "windows", "linux"); empty = everywhere.
    pub platforms: &'static [&'static str],
    /// After this the reply is "Still working on ...".
    pub timeout_s: f64,
    /// Identical calls allowed per user request.
    pub repeat: u32,
    /// The loop-guard key is the name alone.
    pub once_per_request: bool,
    /// What the user must have set up first ("Gmail"), and whether it is.
    needs: Option<(&'static str, Ready)>,
    f: ToolFn,
}
impl Tool {
    /// `f` is `fn(&Args, &ToolCtx) -> Res<R>` with R = String, &str or ToolResult. It runs on
    /// its own thread and may block.
    pub fn new<R: Into<ToolResult>>(
        name: &'static str,
        description: &str,
        f: impl Fn(&Args, &ToolCtx) -> Res<R> + Send + Sync + 'static,
    ) -> Self {
        Self {
            name,
            description: description.into(),
            params: Map::new(),
            required: vec![],
            blocking: true,
            declare_behavior: false,
            scheduling: None,
            platforms: &[],
            timeout_s: 30.0,
            repeat: 1,
            once_per_request: false,
            needs: None,
            f: Arc::new(move |a, c| f(a, c).map(Into::into)),
        }
    }
    /// Parameters are declared in the order they are added.
    pub fn param(mut self, name: &str, schema: Value) -> Self {
        self.params.insert(name.into(), schema);
        self
    }
    pub fn required(mut self, names: &[&'static str]) -> Self {
        self.required = names.to_vec();
        self
    }
    pub fn non_blocking(mut self) -> Self {
        self.blocking = false;
        self
    }
    /// Sends an explicit "behavior": "BLOCKING", as the legacy app did for six tools.
    pub fn declare_behavior(mut self) -> Self {
        self.declare_behavior = true;
        self
    }
    pub fn scheduling(mut self, s: Scheduling) -> Self {
        self.scheduling = Some(s);
        self
    }
    pub fn platforms(mut self, p: &'static [&'static str]) -> Self {
        self.platforms = p;
        self
    }
    pub fn timeout(mut self, s: f64) -> Self {
        self.timeout_s = s;
        self
    }
    pub fn repeat(mut self, n: u32) -> Self {
        self.repeat = n;
        self
    }
    pub fn once_per_request(mut self) -> Self {
        self.once_per_request = true;
        self
    }

    /// The voice model does not get this tool while `ready` says no; it is told that `what` is missing.
    pub fn needs(mut self, what: &'static str, ready: Ready) -> Self {
        self.needs = Some((what, ready));
        self
    }

    /// The JSON Gemini gets.
    pub fn declaration(&self) -> Value {
        let mut d = json!({
            "name": self.name, "description": self.description,
            "parameters": {"type": "OBJECT", "properties": self.params, "required": self.required},
        });
        if !self.blocking {
            d["behavior"] = "NON_BLOCKING".into();
        } else if self.declare_behavior {
            d["behavior"] = "BLOCKING".into();
        }
        d
    }
    /// What is not as in this tool's entry of spec/legacy_tools.json: parameter names and types,
    /// required list, array items, behavior, scheduling, or a description outside 1 to 400
    /// characters (the texts themselves may differ).
    pub fn differs_from(&self, want: &Value) -> Option<String> {
        let types = |(k, v): (&String, &Value)| (k.clone(), v["type"].clone());
        let behavior = self.declaration().get("behavior").cloned();
        let found = [
            ("params", Value::Object(self.params.iter().map(types).collect())),
            ("required", json!(self.required)),
            ("behavior", behavior.unwrap_or(Value::Null)),
            ("scheduling", json!(self.scheduling.map(Scheduling::wire))),
        ];
        if let Some((what, got)) = found.iter().find(|(what, got)| want[*what] != *got) {
            return Some(format!("{what}: {got}, not {}", want[*what]));
        }
        for (param, schema) in self.params.iter().filter(|(_, s)| s["type"] == "ARRAY") {
            let items = want["items"].get(param).cloned().unwrap_or(json!({"type": "STRING"}));
            let got = shape(&schema["items"]);
            if got != items {
                return Some(format!("{param}.items: {got}, not {items}"));
            }
        }
        let length = self.description.chars().count();
        (!(1..=400).contains(&length)).then(|| format!("a description of {length} characters"))
    }
    fn runs_here(&self) -> bool {
        self.platforms.is_empty() || self.platforms.contains(&std::env::consts::OS)
    }
}

/// A schema without its descriptions, nested ones included.
fn shape(schema: &Value) -> Value {
    let Value::Object(m) = schema else { return schema.clone() };
    let kept = m.iter().filter(|(k, _)| *k != "description").map(|(k, v)| {
        let v = match (k.as_str(), v) {
            ("properties", Value::Object(p)) => p.iter().map(|(n, s)| (n.clone(), shape(s))).collect(),
            ("items", s) => shape(s),
            _ => v.clone(),
        };
        (k.clone(), v)
    });
    kept.collect()
}

#[derive(Default)]
pub struct Registry {
    tools: BTreeMap<&'static str, Tool>,
}
impl Registry {
    pub fn new() -> Self {
        Self::default()
    }
    /// Panics on a duplicate or bad name and on a required name without a parameter: these are
    /// mistakes in the code, caught by the first test that registers the tool.
    pub fn add(&mut self, tool: Tool) {
        let ok = tool.name.len() <= 64
            && !tool.name.is_empty()
            && !tool.name.starts_with(|c: char| c.is_ascii_digit())
            && tool.name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        assert!(ok, "bad tool name: {:?}", tool.name);
        assert!(
            tool.required.iter().all(|r| tool.params.contains_key(*r)),
            "{}: required names a missing parameter",
            tool.name
        );
        assert!(self.tools.insert(tool.name, tool.clone()).is_none(), "duplicate tool: {}", tool.name);
    }
    pub fn get(&self, name: &str) -> Option<&Tool> {
        self.tools.get(name)
    }
    pub fn names(&self) -> Vec<&'static str> {
        self.tools.keys().copied().collect()
    }
    /// Sorted by name, without the tools of other systems.
    pub fn declarations(&self) -> Vec<Value> {
        self.tools.values().filter(|t| t.runs_here()).map(Tool::declaration).collect()
    }
    /// declarations() without the tools that cannot work until something is set up, and what that is.
    pub fn live(&self, core: &Core, services: &Services) -> (Vec<Value>, Vec<&'static str>) {
        let (mut tools, mut missing) = (vec![], vec![]);
        for t in self.tools.values().filter(|t| t.runs_here()) {
            match t.needs {
                Some((what, ready)) if !ready(core, services) => missing.push(what),
                _ => tools.push(t.declaration()),
            }
        }
        missing.sort();
        missing.dedup();
        (tools, missing)
    }
    /// Runs one tool. Never fails and never panics. No loop guard here: that is the Dispatcher.
    pub fn call(&self, name: &str, args: Value, ctx: &ToolCtx, cap: usize) -> ToolResult {
        let Some(tool) = self.tools.get(name) else {
            return ToolResult::failure(format!("Unknown tool: {name}"));
        };
        if !tool.runs_here() {
            return ToolResult::failure(format!("{name} is not available on this system."));
        }
        let args = Args::from_value(args);
        let missing: Vec<&str> =
            tool.required.iter().copied().filter(|k| args.0.get(*k).is_none_or(|v| v == "")).collect();
        if !missing.is_empty() {
            return ToolResult::failure(format!("Missing: {}.", missing.join(", ")));
        }
        let job = Working::tool(ctx, name);
        let ran = catch_unwind(AssertUnwindSafe(|| (tool.f)(&args, ctx)));
        if matches!(ran, Ok(Ok(_))) {
            job.ends(JobEnd::Done);
        }
        drop(job);
        let mut out = match ran {
            Ok(Ok(r)) => r,
            Ok(Err(AlfredError { kind: ErrorKind::Internal, say })) => {
                log::error!("tool {name} failed: {say}");
                ToolResult::failure(format!("Tool '{name}' failed: {say}"))
            }
            Ok(Err(e)) if e.say.is_empty() => ToolResult::failure(format!("{name} could not do that.")),
            Ok(Err(e)) => ToolResult::failure(e.say),
            Err(_) => ToolResult::failure(format!("Tool '{name}' failed: an internal error.")),
        };
        let text = out.text.trim();
        // Here, because a tool may also return a refusal as its answer.
        if let row @ Some(_) = Perm::refused_in(text) {
            ctx.core.bus.publish(Event::OpenPermissions { row });
        }
        out.text = if text.is_empty() { "Done.".into() } else { text.chars().take(cap).collect() };
        out
    }
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use crate::bus::EventKind;
    use crate::testkit::TestBed;

    fn tool(name: &'static str, f: fn(&Args, &ToolCtx) -> Res<ToolResult>) -> Tool {
        Tool::new(name, "d", f).param("a", string("x")).param("b", string("y"))
    }
    fn bed(tools: Vec<Tool>) -> TestBed {
        TestBed::with(|r| tools.into_iter().for_each(|t| r.add(t)))
    }
    fn rejected(t: Tool) -> bool {
        catch_unwind(AssertUnwindSafe(|| {
            let mut r = Registry::new();
            r.add(tool("one", |_, _| Ok("".into())));
            r.add(t);
        }))
        .is_err()
    }

    #[test]
    fn bad_registrations_panic() {
        for name in ["", "1abc", "has space", "a-b", "one"] {
            assert!(rejected(tool(name, |_, _| Ok("".into()))), "{name}");
        }
        assert!(rejected(tool("two", |_, _| Ok("".into())).required(&["nope"])));
        assert!(!rejected(tool("two", |_, _| Ok("".into())).required(&["a"])));
    }

    #[test]
    fn a_refusal_opens_its_permission_also_when_it_is_the_answer() {
        let bed = bed(vec![
            tool("err", |_, _| Err(AlfredError::needs_user(format!("No. {}", Perm::Screen.fix())))),
            tool("ok", |_, _| Ok(Perm::Browser.fix().into())),
            tool("other", |_, _| Err(AlfredError::needs_user("That is a password field."))),
        ]);
        for name in ["err", "ok", "other"] {
            bed.call(name, json!({}));
        }
        let open = |p| Event::OpenPermissions { row: Some(p) };
        assert_eq!(bed.seen(EventKind::OpenPermissions), [open(Perm::Screen), open(Perm::Browser)]);
    }

    #[test]
    fn the_voice_model_gets_only_what_is_set_up() {
        let ok = |_: &Args, _: &ToolCtx| Ok("".into());
        let ready = |core: &Core, _: &Services| core.config.flag("text_only");
        let bed = bed(vec![
            tool("a", ok).needs("Gmail", ready),
            tool("b", ok).needs("Gmail", ready),
            tool("c", ok).needs("Steam", |_, _| true),
            tool("d", ok),
        ]);
        let live = || {
            let (tools, missing) = bed.registry.live(&bed.core, &bed.services);
            (tools.iter().map(|t| t["name"].as_str().unwrap().to_owned()).collect::<String>(), missing)
        };
        assert_eq!(live(), ("cd".into(), vec!["Gmail"]));
        assert_eq!(bed.registry.declarations().len(), 4);
        bed.core.config.set("text_only", true.into()).unwrap();
        assert_eq!(live(), ("abcd".into(), vec![]));
    }

    #[test]
    fn declarations() {
        let ok = |_: &Args, _: &ToolCtx| Ok("".into());
        let bed = bed(vec![
            tool("slow", ok).non_blocking(),
            tool("elsewhere", ok).platforms(&["plan9"]),
            tool("legacy", ok).declare_behavior().required(&["a"]),
            Tool::new("plain", "d", |_, _| Ok("")).param("l", strings("list")),
        ]);
        let d = bed.registry.declarations();
        assert_eq!(
            d.iter().map(|d| d["name"].as_str().unwrap()).collect::<Vec<_>>(),
            ["legacy", "plain", "slow"]
        );
        assert_eq!((&d[0]["behavior"], &d[2]["behavior"]), (&json!("BLOCKING"), &json!("NON_BLOCKING")));
        let list = json!({"type": "ARRAY", "items": {"type": "STRING"}, "description": "list"});
        let params = json!({"type": "OBJECT", "properties": {"l": list}, "required": []});
        assert_eq!(d[1], json!({"name": "plain", "description": "d", "parameters": params}));
        assert_eq!(bed.call("elsewhere", json!({})), "elsewhere is not available on this system.");
        assert_eq!(bed.call("nope", json!({})), "Unknown tool: nope");
    }

    #[test]
    fn call_turns_everything_into_a_sentence() {
        let bed = bed(vec![
            tool("hi", |_, _| Ok("  Hi there. ".into())),
            tool("none", |_, _| Ok("".into())),
            tool("which", |_, _| bail!("Which file?")),
            tool("mute", |_, _| bail!("")),
            tool("io", |_, _| Ok(String::from_utf8(std::fs::read("/no/such")?).unwrap_or_default().into())),
            tool("crash", |_, _| panic!("boom")),
        ]);
        let say = |t: &str| bed.call(t, json!({}));
        assert_eq!((say("hi").as_str(), say("none").as_str()), ("Hi there.", "Done."));
        assert_eq!((say("which").as_str(), say("mute").as_str()), ("Which file?", "mute could not do that."));
        // The system words this error, differently on Windows.
        let missing = std::fs::read("/no/such").unwrap_err();
        assert_eq!(say("io"), format!("Tool 'io' failed: {missing}"));
        assert_eq!(say("crash"), "Tool 'crash' failed: an internal error.");
        for (name, failed) in
            [("hi", false), ("none", false), ("which", true), ("mute", true), ("crash", true), ("nope", true)]
        {
            assert_eq!(bed.run(name, json!({})).failed, failed, "{name}");
        }
    }

    #[test]
    fn required_arguments_nulls_and_the_cap() {
        let bed = bed(vec![
            tool("echo", |a, _| Ok(Value::Object(a.0.clone()).to_string().into())).required(&["a"]),
            tool("rich", |_, _| {
                Ok(ToolResult {
                    text: "é".repeat(50), silent: true, then: Then::Sleep, ..Default::default()
                })
            }),
        ]);
        for bad in [json!({"b": "x"}), json!({"a": ""}), json!({"a": null}), json!("text"), json!(null)] {
            assert_eq!(bed.call("echo", bad), "Missing: a.");
        }
        assert_eq!(bed.call("echo", json!({"a": 0, "b": null, "extra": 1})), r#"{"a":0,"extra":1}"#);
        let cut = bed.registry.call("rich", json!({}), &bed.ctx(), 5);
        assert_eq!((cut.text.as_str(), cut.silent, cut.then), ("ééééé", true, Then::Sleep));
    }

    #[test]
    fn loose_arguments() {
        let a = Args::from_value(json!({"s": "  hi ", "n": "1,250.5", "i": 7.9, "empty": "", "f": 5.0,
            "t": " Yes ", "off": "off", "one": 1, "zero": 0, "act": " Sleep-Display ", "nan": "nan",
            "csv": "a, b,,c ", "arr": [" x ", 2, "", null]}));
        assert_eq!((a.str("s"), a.str("f"), a.str("gone")), ("hi".into(), "5".into(), "".into()));
        assert_eq!((a.num("n", 0.0), a.num("empty", 2.0), a.int("i", 0)), (Ok(1250.5), Ok(2.0), Ok(7)));
        assert_eq!(a.num("s", 0.0).unwrap_err().say, "'hi' is not a number.");
        assert!(a.num("nan", 0.0).is_err());
        assert!(a.bool("t", false) && a.bool("one", false) && a.bool("gone", true));
        assert!(!a.bool("off", true) && !a.bool("zero", true));
        assert_eq!(
            (a.list("csv"), a.list("arr")),
            (vec!["a".into(), "b".into(), "c".into()], vec!["x".into(), "2".into()])
        );
        assert_eq!(a.choice("act", &["sleep_display"], ""), Ok("sleep_display".into()));
        assert_eq!(a.choice("gone", &["set", "status"], "status"), Ok("status".into()));
        let e = a.choice("s", &["set", "status"], "").unwrap_err();
        assert_eq!(e.say, "Unknown s 'hi'. Use one of: set, status.");
    }

    #[test]
    fn private_or_stopped_research_is_not_saved() {
        let bed = TestBed::new();
        let folder = bed.research_area();
        let private = ToolCtx { private: true, ..bed.ctx() };
        let stopped = bed.ctx();
        stopped.cancel.set();
        for ctx in [private, stopped] {
            assert_eq!(ctx.keep_research("Tea", "Hot.", true), "");
        }
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
        assert!(bed.core.store.undo_labels().is_empty());
        assert_ne!(bed.ctx().keep_research("Tea", "Hot.", true), "");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
    }

    #[test]
    fn context_speaks_shows_and_waits() {
        let bed = TestBed::new();
        let ctx = bed.ctx();
        ctx.say("Tea is ready.", "tea");
        assert_eq!(bed.session.said.lock()[0], Prompt::announce("Tea is ready.").key("tea"));
        ctx.show("Title", "Body");
        assert_eq!(bed.seen(EventKind::ShowContent).len(), 1);
        let bare = ToolCtx { services: Arc::default(), ..bed.ctx() };
        bare.say("Fallback.", "");
        assert_eq!(
            bed.seen(EventKind::Toast),
            [Event::Toast { text: "Fallback.".into(), level: Level::Info }]
        );
        assert!(!ctx.wait(5.0));
        ctx.cancel.set();
        assert!(ctx.wait(5.0));
        assert_eq!(bed.core.clock.mono(), 1010.0);
    }
}
