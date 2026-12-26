//! protocol_engine: named routines, each an ordered list of tool calls.
//!
//! YAML shape (legacy): <name>: {description, triggers: [...], steps: [{tool, parameters,
//! sleep_ms}]}. Files come from paths.protocols_files(), later files override earlier ones.
//! New routines are saved only to the data-root file, and only after the on-screen Yes.
use std::path::{Path, PathBuf};
use std::sync::Arc;

use alfred_core::store::{JsonExt, atomic_write};
use alfred_core::tool::{array, boolean, object, plain, string, strings};
use alfred_core::{Args, Core, Registry, Res, Tool, ToolCtx, Value, bail, json, user};
use parking_lot::Mutex;

type Map = serde_json::Map<String, Value>;

/// Legacy steps that ran commands as admin.
const REFUSED: &[&str] = &["terminal_admin", "powershell_admin"];
const MAX_SLEEP_MS: u64 = 2000;
// shortcut: routine files over 1 MB are skipped, raise it if anyone writes one that big
const MAX_FILE: u64 = 1 << 20;
const FAILED: &[&str] = &[
    "unknown tool",
    "missing:",
    "tool '",
    "error",
    "i could not",
    "i cannot",
    "i am not allowed",
    "could not",
    "that failed",
    "there is already a confirmation",
];

fn to_json(value: serde_norway::Value) -> Value {
    use serde_norway::Value as Y;
    match value {
        Y::Null => Value::Null,
        Y::Bool(b) => b.into(),
        Y::Number(n) => match (n.as_i64(), n.as_u64(), n.as_f64()) {
            (Some(i), _, _) => i.into(),
            (_, Some(u), _) => u.into(),
            (_, _, f) => f.map_or(Value::Null, Value::from),
        },
        Y::String(s) => s.into(),
        Y::Sequence(s) => s.into_iter().map(to_json).collect(),
        Y::Mapping(m) => {
            Value::Object(m.into_iter().map(|(k, v)| (plain(&to_json(k)), to_json(v))).collect())
        }
        Y::Tagged(t) => to_json(t.value),
    }
}

/// Every entry of one file, so a rewrite keeps what is not a routine. A missing file has none;
/// a damaged one is an Err.
fn read(path: &Path) -> Res<Map> {
    let damaged = || user!("The routines file is damaged, so I did not change it.");
    let size = match std::fs::metadata(path) {
        Ok(m) => m.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(_) => return Err(damaged()),
    };
    if size > MAX_FILE {
        return Err(damaged());
    }
    let text = std::fs::read_to_string(path).map_err(|_| damaged())?;
    let data: serde_norway::Value = serde_norway::from_str(&text).map_err(|_| damaged())?;
    match to_json(data) {
        Value::Object(m) => Ok(m),
        Value::Null => Ok(Map::new()),
        _ => Err(damaged()),
    }
}

/// The files a routine may be saved to or deleted from; the save target is first.
fn user_files(core: &Core) -> Vec<PathBuf> {
    let root = core.paths.data_root();
    let target = root.join("config/protocols.yaml");
    let mut files = vec![target.clone()];
    files.extend(
        core.paths
            .protocols_files(&core.config.user_name())
            .into_iter()
            .filter(|p| *p != target && p.starts_with(&root)),
    );
    files
}

fn load(core: &Core) -> Map {
    let mut merged = Map::new();
    for path in core.paths.protocols_files(&core.config.user_name()) {
        match read(&path) {
            Ok(entries) => merged.extend(entries.into_iter().filter(|(_, v)| v.is_object())),
            Err(_) => log::warn!("routines.skipped a damaged file"),
        }
    }
    merged
}

/// Runs edit on each user file and writes back the ones it changed.
fn change(core: &Core, lock: &Mutex<()>, edit: impl Fn(&Path, &mut Map) -> bool) -> Res<()> {
    let _held = lock.lock();
    // All files are read first, so a damaged one stops the change before anything is written.
    let files = user_files(core);
    let data = files.iter().map(|p| read(p)).collect::<Res<Vec<_>>>()?;
    for (path, mut routines) in files.iter().zip(data) {
        if edit(path, &mut routines) {
            let text = serde_norway::to_string(&routines)
                .map_err(|_| user!("I could not write the routines file."))?;
            atomic_write(path, text.as_bytes())?;
        }
    }
    Ok(())
}

fn slug(name: &str) -> String {
    name.to_lowercase()
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("_")
}

/// Routine key for a name or one of its trigger phrases.
fn find(routines: &Map, text: &str) -> Option<String> {
    let want = slug(text);
    if want.is_empty() {
        return None;
    }
    let hit = routines.iter().find(|(key, body)| {
        slug(key) == want
            || body["triggers"].as_array().is_some_and(|t| t.iter().any(|t| slug(&plain(t)) == want))
    });
    hit.map(|h| h.0.clone())
}

struct Step {
    tool: String,
    params: Map,
    pause_ms: u64,
}

fn millis(value: f64) -> u64 {
    // `as` saturates and turns NaN and negatives into 0.
    (value as u64).min(MAX_SLEEP_MS)
}

/// Validated steps. Errs before anything has run.
fn steps(raw: Option<&Value>) -> Res<Vec<Step>> {
    let parsed = match raw {
        Some(Value::String(s)) => serde_json::from_str(s).ok(),
        other => other.cloned(),
    };
    let Some(Value::Array(list)) = parsed else { bail!("A routine needs at least one step.") };
    if list.is_empty() {
        bail!("A routine needs at least one step.")
    }
    let mut out = vec![];
    for (n, step) in (1..).zip(list) {
        let first = |a: &str, b: &str| {
            [a, b].iter().filter_map(|k| step.get(*k)).find(|v| !v.is_null() && *v != "").cloned()
        };
        let tool = first("tool", "action").map(|v| plain(&v)).unwrap_or_default();
        let params = match first("parameters", "params") {
            None => Some(Map::new()),
            Some(Value::Object(m)) => Some(m),
            Some(_) => None,
        };
        let Some(params) = params.filter(|_| !tool.is_empty()) else {
            bail!("Step {n} needs a tool name and its parameters.")
        };
        let lower = tool.to_lowercase();
        if REFUSED.contains(&lower.as_str()) {
            bail!("Step {n} runs an administrator command, which routines may not do.")
        }
        if lower == "protocol_engine" {
            bail!("Step {n} calls another routine, which is not allowed.")
        }
        out.push(Step { tool, params, pause_ms: millis(step.n("sleep_ms")) });
    }
    Ok(out)
}

/// Replaces {name} in every string of a nested structure.
fn fill(value: &Value, values: &Map) -> Value {
    match value {
        Value::String(s) => {
            let mut out = s.clone();
            for (key, v) in values {
                out = out.replace(&format!("{{{key}}}"), v.as_str().unwrap_or(""));
            }
            out.into()
        }
        Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), fill(v, values))).collect()),
        Value::Array(a) => a.iter().map(|v| fill(v, values)).collect(),
        other => other.clone(),
    }
}

fn failed(text: &str) -> bool {
    // shortcut: call_tool returns only text, so failure is read from how it reads; upgrade when
    // the contract hands back a status.
    let low = text.trim().to_lowercase();
    FAILED.iter().any(|f| low.starts_with(f))
        || low.ends_with("is not available on this system.")
        || low.ends_with("could not do that.")
}

fn execute(args: &Args, ctx: &ToolCtx, body: &Value, key: &str) -> Res<String> {
    let Some(call) = &ctx.call_tool else { bail!("Routines cannot run right now.") };
    let steps = steps(body.get("steps"))?;
    let now = ctx.core.clock.now();
    let mut values = Map::new();
    for (name, format) in [("date", "%Y-%m-%d"), ("time", "%H:%M:%S"), ("timestamp", "%Y%m%d_%H%M%S")] {
        values.insert(name.into(), now.format(format).to_string().into());
    }
    if let Some(Value::Object(given)) = args.raw("variables") {
        values.extend(given.iter().map(|(k, v)| (k.clone(), Value::from(plain(v)))));
    }
    let count = steps.len();
    let mut said: Vec<String> = vec![];
    for (n, step) in (1..).zip(steps) {
        let mut pause = step.pause_ms;
        if step.tool == "sleep" {
            // legacy pseudo-step {tool: sleep, seconds: n}
            pause = millis(Value::Object(step.params).n("seconds") * 1000.0);
        } else {
            let Value::Object(params) = fill(&Value::Object(step.params), &values) else {
                bail!("Step {n} needs a tool name and its parameters.")
            };
            let mut result = call(&step.tool, params);
            if result.is_empty() {
                result = "Done.".into();
            }
            if result.contains("[CONFIRMATION_PENDING]") {
                return Ok(result); // the rest waits for the user's click; say so
            }
            if failed(&result) {
                let why: String = result.chars().take(300).collect();
                return Ok(format!("Routine '{key}' stopped at step {n}, {}: {why}", step.tool));
            }
            said.push(result.chars().take(150).collect());
        }
        if (pause > 0 && ctx.wait(pause as f64 / 1000.0)) || ctx.cancel.is_set() {
            return Ok(format!("Routine '{key}' was cancelled after step {n}."));
        }
    }
    let out = format!("Routine '{key}' finished, {count} steps. {}", said.join(" "));
    Ok(out.chars().take(600).collect())
}

fn create(args: &Args, ctx: &ToolCtx, lock: Arc<Mutex<()>>) -> Res<String> {
    let key = slug(&args.str("protocol_name"));
    if key.is_empty() {
        bail!("What should the routine be called?")
    }
    let steps: Vec<Value> = steps(args.raw("steps"))?
        .into_iter()
        .map(|s| {
            let mut step = json!({"tool": s.tool, "parameters": s.params});
            if s.pause_ms > 0 {
                step["sleep_ms"] = s.pause_ms.into();
            }
            step
        })
        .collect();
    let mut triggers: Vec<String> = match args.raw("triggers") {
        Some(Value::String(s)) => {
            s.trim_matches(['[', ']']).replace('"', "").split(',').map(|t| t.trim().to_owned()).collect()
        }
        Some(Value::Array(a)) => a.iter().map(plain).collect(),
        _ => vec![],
    };
    triggers.retain(|t| !t.is_empty());
    if triggers.is_empty() {
        triggers.push(key.replace('_', " "));
    }
    let detail = (1..)
        .zip(&steps)
        .map(|(n, s)| format!("{n}. {} {}", s.s("tool"), s["parameters"]))
        .collect::<Vec<_>>()
        .join("\n");
    let count = steps.len();
    let body = json!({"description": args.str("description"), "triggers": triggers, "steps": steps});
    let core = ctx.core.clone();
    let (ask_key, title) = (format!("routine_create:{key}"), format!("Save routine: {key}"));
    // Always confirmed: a saved routine runs tools later without the user watching.
    Ok(ctx.confirm(&ask_key, &title, &detail, move || {
        let target = core.paths.data_root().join("config/protocols.yaml");
        change(&core, &lock, |path, data| {
            if path == target {
                data.insert(key.clone(), body.clone());
                true
            } else {
                data.shift_remove(&key).is_some() // an older copy would shadow this one
            }
        })?;
        Ok(format!("Routine '{key}' saved with {count} steps."))
    }))
}

fn delete(ctx: &ToolCtx, lock: Arc<Mutex<()>>, key: String) -> Res<String> {
    if !user_files(&ctx.core).iter().any(|p| read(p).is_ok_and(|r| r.get(&key).is_some_and(Value::is_object)))
    {
        bail!("'{key}' is a built-in routine and cannot be removed.")
    }
    let core = ctx.core.clone();
    let (ask_key, title) = (format!("routine_delete:{key}"), format!("Delete routine: {key}"));
    Ok(ctx.confirm(&ask_key, &title, "The routine is removed for good.", move || {
        change(&core, &lock, |_, data| data.shift_remove(&key).is_some())?;
        Ok(if load(&core).contains_key(&key) {
            format!("Your version of '{key}' is removed; the built-in one is back.")
        } else {
            format!("Routine '{key}' removed.")
        })
    }))
}

const ACTIONS: &[&str] = &[
    "execute",
    "run",
    "create",
    "create_workflow",
    "list",
    "list_protocols",
    "match_trigger",
    "delete",
    "remove",
];

fn protocol_engine(args: &Args, ctx: &ToolCtx, lock: &Arc<Mutex<()>>) -> Res<String> {
    let action = args.choice("action", ACTIONS, "execute")?;
    if action.starts_with("create") {
        return create(args, ctx, lock.clone());
    }
    let routines = load(&ctx.core);
    let count = |body: &Value| body["steps"].as_array().map_or(0, Vec::len);
    if action.starts_with("list") {
        if routines.is_empty() {
            return Ok("There are no routines yet.".into());
        }
        let lines: Vec<String> = routines
            .iter()
            .map(|(k, v)| format!("{k} ({} steps): {}", count(v), v.s("description")))
            .collect();
        ctx.show("Routines", &lines.join("\n"));
        let names: Vec<String> = routines.keys().map(|k| k.replace('_', " ")).collect();
        return Ok(format!("{} routines: {}.", routines.len(), names.join(", ")));
    }
    let asked = ["protocol_name", "name", "target", "text", "trigger"]
        .iter()
        .map(|k| args.str(k))
        .find(|v| !v.is_empty())
        .unwrap_or_default();
    let Some((key, body)) = find(&routines, &asked).and_then(|k| routines.get(&k).map(|b| (k, b))) else {
        if asked.is_empty() {
            bail!("Which routine?")
        }
        bail!("There is no routine called '{asked}'.")
    };
    match action.as_str() {
        "match_trigger" => {
            let about = body.s("description");
            let about = if about.is_empty() { "no description" } else { about };
            Ok(format!("That matches the routine '{key}', {} steps: {about}", count(body)))
        }
        "delete" | "remove" => delete(ctx, lock.clone(), key),
        _ => execute(args, ctx, body, &key),
    }
}

pub fn register(reg: &mut Registry) {
    let lock = Arc::new(Mutex::new(())); // read-modify-write of the user files
    reg.add(
        Tool::new(
            "protocol_engine",
            "Routines, workflows, protocols and macros: one phrase runs several tools in order. \
             Use it when the user names a routine or says one of its trigger phrases, or wants to \
             create, list or delete one. Creating and deleting ask on screen first. action: \
             execute | create | list | match_trigger | delete",
            move |args, ctx| protocol_engine(args, ctx, &lock),
        )
        .param("action", string("execute | create | list | match_trigger | delete"))
        .param("protocol_name", string("Name or trigger phrase of the routine."))
        .param("variables", object("Optional values for {name} placeholders in steps."))
        .param(
            "steps",
            array(
                json!({"type": "OBJECT"}),
                "For create: the steps in order, each with 'tool' (string), 'parameters' (object) \
                 and optional 'sleep_ms' (integer).",
            ),
        )
        .param("triggers", strings("For create: phrases that start this routine."))
        .param("description", string("For create: what the routine does."))
        .param("ask_confirmation", boolean("Ignored: creating always asks on screen."))
        .required(&["action"]),
    );
}

#[cfg(test)]
mod tests;
