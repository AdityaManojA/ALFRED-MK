//! The Claude CLI runner and ask_claude. It runs on the user's Claude subscription, never the
//! paid API: the key variables are removed from the child's environment. Headless, anything
//! outside --allowedTools is refused by Claude Code itself.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use alfred_core::proc::{Cmd, ProcResult};
use alfred_core::store::{atomic_write_json, read_json};
use alfred_core::tool::{Scheduling, boolean, plain, string};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, Value, bail, json, user};

pub(crate) const TIMEOUT_S: u32 = 300;
const READ_TOOLS: [&str; 5] = ["Read", "Glob", "Grep", "WebSearch", "WebFetch"];
const VOICE_RULES: &str = "The user is speaking to you through a voice assistant, and your reply will be \
read aloud. Do what they ask if your tools allow it. Reply in at most three short, plain sentences: no \
markdown, lists, code or links. If a tool you need was not allowed, say which one in a few words. Their \
email, calendar and to-dos are in the connectors.";
const READ_VERBS: [&str; 10] =
    ["get_", "list_", "search_", "read_", "query", "download_", "follow_", "suggest_", "view_", "guide"];
/// Private and undoable: a draft is not sent, a quest is only in the user's own list.
const SAFE_WRITES: [&str; 6] =
    ["create_draft", "update_draft", "add_quest", "complete_quest", "edit_steps", "update_quest"];
const LEVERN: &str = "get_brief list_quests get_quest add_quest complete_quest update_quest edit_steps";
/// Claude Code lists only the connectors that had loaded when it started, a different set each
/// run, so the usual ones are known here too; a name the user lacks does no harm.
const KNOWN_SERVERS: [(&str, &str); 7] = [
    (
        "claude_ai_Gmail",
        "search_threads get_thread get_message list_labels list_drafts get_draft create_draft \
         update_draft download_gmail_attachment",
    ),
    ("claude_ai_Google_Calendar", "list_calendars list_events get_event search_events suggest_time"),
    (
        "claude_ai_Google_Drive",
        "search_files read_file_content get_file_metadata list_recent_files download_file_content \
         list_shared_drives",
    ),
    ("claude_ai_Meetings", "list_meetings get_meeting get_meeting_action_items get_meeting_transcript"),
    ("claude_ai_Claude_Docs", "read query guide"),
    ("levern", LEVERN),
    ("claude_ai_Levern", LEVERN),
];

/// Every child gets this: no API key, so the subscription is used.
fn cmd(argv: Vec<String>, timeout_s: f64) -> Cmd {
    Cmd::new(argv).timeout(timeout_s).env_remove("ANTHROPIC_API_KEY").env_remove("ANTHROPIC_AUTH_TOKEN")
}

/// Ends the child when the user stops the job.
fn run(ctx: &ToolCtx, cmd: &Cmd) -> Res<ProcResult> {
    let done = ctx.core.proc.run_until(cmd, &ctx.cancel);
    if ctx.cancel.is_set() {
        bail!("Stopped.");
    }
    Ok(done)
}

/// The CLI. An app started at sign-in gets a bare PATH, so the install places are tried
/// (which() already covers Homebrew and /usr/local).
fn exe(ctx: &ToolCtx) -> Res<String> {
    if let Some(found) = ctx.core.proc.which("claude") {
        return Ok(found);
    }
    let name = format!("claude{}", std::env::consts::EXE_SUFFIX);
    let home = ctx.core.paths.user_home();
    [".local/bin", ".claude/local"]
        .iter()
        .map(|d| home.join(d).join(&name))
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
        .ok_or_else(|| user!("Claude Code is not installed on this PC."))
}

fn strings_of(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_owned)).collect()
}

/// Every MCP tool Claude Code has, from its start-up event. Cached for a day.
fn connector_tools(ctx: &ToolCtx, exe: &str) -> Res<BTreeSet<String>> {
    let file = ctx.core.paths.data_file("claude_tools.json");
    let cached = read_json(&file, json!({}), false)?;
    let mut all: BTreeSet<String> = strings_of(&cached["tools"]).into_iter().collect();
    let now = ctx.core.clock.unix();
    if now - cached["at"].as_f64().unwrap_or(0.0) >= 86_400.0 {
        // shortcut: Proc cannot stop at the first event, so this is one short "hi" turn a
        // day; upgrade if Proc gains a streaming call.
        let argv = [exe, "-p", "hi", "--output-format", "stream-json", "--verbose"];
        let done = run(ctx, &cmd(argv.map(str::to_owned).into(), 60.0))?;
        let init = done
            .text()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|e| e["type"] == "system" && e["subtype"] == "init");
        if let Some(init) = init {
            all.extend(strings_of(&init["tools"]).into_iter().filter(|t| t.starts_with("mcp__")));
        }
        // never shrinks: a slow connector is still allowed
        if !all.is_empty() {
            atomic_write_json(&file, &json!({"at": now, "tools": all}), 2)?;
        }
    }
    for (server, names) in KNOWN_SERVERS {
        all.extend(names.split_whitespace().map(|n| format!("mcp__{server}__{n}")));
    }
    Ok(all)
}

/// claude_allowed_tools when set; else read-only tools plus drafts and to-dos.
fn allowed(ctx: &ToolCtx, exe: &str) -> Res<Vec<String>> {
    let own: Vec<String> = match ctx.core.config.get("claude_allowed_tools") {
        Value::Array(a) => a.iter().map(plain).collect(),
        v => plain(&v).split(|c: char| c == ',' || c.is_whitespace()).map(str::to_owned).collect(),
    };
    let own: Vec<String> = own.into_iter().filter(|t| !t.is_empty()).collect();
    if !own.is_empty() {
        return Ok(own);
    }
    let safe = connector_tools(ctx, exe)?.into_iter().filter(|t| {
        let name = t.rsplit("__").next().unwrap_or("");
        READ_VERBS.iter().any(|v| name.starts_with(v)) || SAFE_WRITES.contains(&name)
    });
    Ok(READ_TOOLS.iter().map(|t| (*t).to_owned()).chain(safe).collect())
}

/// Run one request. Returns (answer, session id); the error is the sentence to say.
pub(crate) fn run_claude(
    ctx: &ToolCtx,
    request: &str,
    cwd: &Path,
    tools: Option<&[&str]>,
    resume: &str,
) -> Res<(String, String)> {
    let exe = exe(ctx)?;
    let tools = match tools {
        Some(t) => t.iter().map(|t| (*t).to_owned()).collect(),
        None => allowed(ctx, &exe)?,
    };
    // The prompt is positional: a request like "--settings=..." would be read as an option.
    let request = if request.starts_with('-') { format!(" {request}") } else { request.to_owned() };
    let mut argv: Vec<String> =
        [&exe, "-p", &request, "--output-format", "json", "--append-system-prompt"].map(str::to_owned).into();
    argv.extend([VOICE_RULES.to_owned(), "--allowedTools".to_owned()]);
    argv.extend(tools);
    let model = ctx.core.config.str("claude_model");
    if !model.is_empty() {
        argv.extend(["--model".to_owned(), model]);
    }
    if !resume.is_empty() {
        argv.extend(["--resume".to_owned(), resume.to_owned()]);
    }
    let done = run(ctx, &cmd(argv, TIMEOUT_S.into()).cwd(cwd))?;
    match done.code {
        127 => bail!("Claude Code is not installed on this PC."),
        124 => bail!("Claude did not finish within {} minutes.", TIMEOUT_S / 60),
        _ => {}
    }
    let stdout = done.text();
    let reply = stdout.trim().lines().last().and_then(|l| serde_json::from_str::<Value>(l).ok());
    let reply = match reply {
        Some(Value::Array(mut a)) => a.pop(),
        other => other,
    };
    let Some(reply) = reply.filter(Value::is_object) else {
        let said = if done.err.is_empty() { &stdout } else { &done.err };
        let last: String = said.trim().lines().last().unwrap_or("no output").chars().take(200).collect();
        bail!("Claude Code failed: {last}");
    };
    let result = plain(&reply["result"]);
    if reply["is_error"] == true || result.is_empty() {
        let mut why: String = result.chars().take(300).collect();
        if why.is_empty() {
            why = plain(&reply["subtype"]);
        }
        bail!("Claude could not do that: {}", if why.is_empty() { "unknown error" } else { &why });
    }
    Ok((result, plain(&reply["session_id"])))
}

fn workdir(ctx: &ToolCtx) -> PathBuf {
    let home = ctx.core.paths.user_home();
    let own = ctx.core.config.str("claude_workdir");
    match own.strip_prefix('~') {
        _ if own.is_empty() => home.to_owned(),
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => own.into(),
    }
}

fn ask_claude(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let state = ctx.core.paths.data_file("claude_session.json");
    let resume = if args.bool("new_conversation", false) {
        String::new()
    } else {
        plain(&read_json(&state, json!({}), false)?["session_id"])
    };
    let (text, session) = run_claude(ctx, &args.str("request"), &workdir(ctx), None, &resume)?;
    if !session.is_empty() {
        atomic_write_json(&state, &json!({"session_id": session}), 2)?;
    }
    Ok(format!("Claude says: {}", text.chars().take(1200).collect::<String>()))
}

pub(crate) fn register(reg: &mut Registry) {
    let tool = Tool::new(
        "ask_claude",
        "Hand a request to Claude (Claude Code on the user's own subscription). Call it whenever \
         the user names Claude; speech-to-text may write cloud, clod or Claud. Claude can read \
         their Gmail, Calendar, Drive, meetings and to-dos and draft emails. Takes 10 to 60 \
         seconds: say you have asked Claude, then read the answer when it arrives.",
        ask_claude,
    )
    .param("request", string("What to ask or tell Claude, in the user's words."))
    .param(
        "new_conversation",
        boolean("True to start a fresh Claude conversation instead of continuing the last one."),
    )
    .required(&["request"])
    .non_blocking()
    .scheduling(Scheduling::WhenIdle)
    .timeout(TIMEOUT_S.into());
    reg.add(tool);
}
