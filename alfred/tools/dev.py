"""ask_claude, code_helper, dev_agent.

ask_claude and dev_agent run the Claude Code CLI (`claude -p`) on the user's Claude
subscription, never the paid API: the API key variables are removed from the child's
environment. Headless, anything outside --allowedTools is refused by Claude Code itself.
"""
from __future__ import annotations

import json
import os
import re
import shlex
import sys
import time
from pathlib import Path

from alfred import AlfredError, guard, paths, proc, store
from alfred.tools import B, I, S, ToolContext, arg_bool, arg_int, arg_str, choice, tool

TIMEOUT_S = 300
READ_TOOLS = ["Read", "Glob", "Grep", "WebSearch", "WebFetch"]
BUILD_TOOLS = ["Read", "Glob", "Grep", "Write", "Edit"]      # no Bash: nothing is installed or run
VOICE_RULES = (
    "The user is speaking to you through a voice assistant, and your reply will be read "
    "aloud. Do what they ask if your tools allow it. Reply in at most three short, plain "
    "sentences: no markdown, lists, code or links. If a tool you need was not allowed, say "
    "which one in a few words. Their email, calendar and to-dos are in the connectors."
)
_READ_VERBS = ("get_", "list_", "search_", "read_", "query", "download_", "follow_",
               "suggest_", "view_", "guide")
# Private and undoable: a draft is not sent, a quest is only in the user's own list
_SAFE_WRITES = {"create_draft", "update_draft", "add_quest", "complete_quest", "edit_steps",
                "update_quest"}
# Claude Code lists only the connectors that had loaded when it started, a different set
# each run, so the usual ones are known here too; a name the user lacks does no harm
_KNOWN_SERVERS = {
    "claude_ai_Gmail": "search_threads get_thread get_message list_labels list_drafts "
                       "get_draft create_draft update_draft download_gmail_attachment",
    "claude_ai_Google_Calendar": "list_calendars list_events get_event search_events "
                                 "suggest_time",
    "claude_ai_Google_Drive": "search_files read_file_content get_file_metadata "
                              "list_recent_files download_file_content list_shared_drives",
    "claude_ai_Meetings": "list_meetings get_meeting get_meeting_action_items "
                          "get_meeting_transcript",
    "claude_ai_Claude_Docs": "read query guide",
    "levern": "get_brief list_quests get_quest add_quest complete_quest update_quest edit_steps",
    "claude_ai_Levern": "get_brief list_quests get_quest add_quest complete_quest update_quest "
                        "edit_steps",
}
_SYSTEM_DIRS = ("/opt/homebrew/bin", "/usr/local/bin")
_INTERPRETERS = {".py": [sys.executable], ".js": ["node"], ".ts": ["ts-node"], ".sh": ["bash"],
                 ".ps1": ["powershell", "-File"], ".rb": ["ruby"], ".php": ["php"]}
_EXTENSIONS = {"python": ".py", "javascript": ".js", "typescript": ".ts", "bash": ".sh",
               "shell": ".sh", "ruby": ".rb", "php": ".php", "html": ".html", "css": ".css",
               "go": ".go", "rust": ".rs", "java": ".java", "c": ".c", "c++": ".cpp",
               "swift": ".swift", "sql": ".sql", "powershell": ".ps1"}
_MAX_EDIT_CHARS = 60_000


# ---- the Claude Code runner ---------------------------------------------------
def _exe() -> str:
    """The CLI. An app started at sign-in gets a bare PATH, so the install places are tried."""
    found = proc.which("claude")
    if found:
        return found
    name = "claude.exe" if sys.platform == "win32" else "claude"
    home = Path.home()
    for d in (home / ".local" / "bin", home / ".claude" / "local", *map(Path, _SYSTEM_DIRS)):
        if (d / name).is_file():
            return str(d / name)
    raise AlfredError("Claude Code is not installed on this PC.")


def _connector_tools(exe: str, env: dict[str, str]) -> list[str]:
    """Every MCP tool Claude Code has, from its start-up event. Cached for a day."""
    cache_file = paths.data_file("claude_tools.json")
    cached = store.read_json(cache_file, {})
    known = [t for t in cached.get("tools", []) if isinstance(t, str)]
    builtin = [f"mcp__{srv}__{n}" for srv, names in _KNOWN_SERVERS.items() for n in names.split()]
    if time.time() - float(cached.get("at") or 0) < 86400:
        return sorted({*known, *builtin})
    # shortcut: proc.run cannot stop at the first event, so this is one short "hi" turn a
    # day; upgrade if proc gains a streaming call.
    done = proc.run([exe, "-p", "hi", "--output-format", "stream-json", "--verbose"],
                    timeout=60, env=env)
    found: list[str] = []
    for line in done.out.splitlines():
        try:
            ev = json.loads(line)
        except ValueError:
            continue
        if isinstance(ev, dict) and ev.get("type") == "system" and ev.get("subtype") == "init":
            found = [t for t in ev.get("tools", []) if str(t).startswith("mcp__")]
            break
    tools = sorted({*found, *known})     # never shrinks: a slow connector is still allowed
    if tools:
        store.atomic_write_json(cache_file, {"at": time.time(), "tools": tools})
    return sorted({*tools, *builtin})


def _allowed(ctx: ToolContext, exe: str, env: dict[str, str]) -> list[str]:
    """claude_allowed_tools when set; else read-only tools plus drafts and to-dos."""
    own = ctx.config.get("claude_allowed_tools")
    if own:
        return re.split(r"[,\s]+", own.strip()) if isinstance(own, str) else [str(t) for t in own]
    safe = [t for t in _connector_tools(exe, env)
            if t.rsplit("__", 1)[-1].startswith(_READ_VERBS)
            or t.rsplit("__", 1)[-1] in _SAFE_WRITES]
    return READ_TOOLS + safe


def _claude(ctx: ToolContext, request: str, *, cwd: Path, tools: list[str] | None = None,
            resume: str = "") -> tuple[str, str]:
    """Run one request. Returns (answer, session id); raises AlfredError with the sentence."""
    exe = _exe()
    env = {k: v for k, v in os.environ.items()
           if k not in ("ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN")}
    argv = [exe, "-p", request, "--output-format", "json", "--append-system-prompt",
            VOICE_RULES, "--allowedTools", *(tools or _allowed(ctx, exe, env))]
    model = ctx.config.get("claude_model")
    if model:
        argv += ["--model", str(model)]
    if resume:
        argv += ["--resume", resume]
    done = proc.run(argv, timeout=TIMEOUT_S, env=env, cwd=str(cwd))
    if done.code == 127:
        raise AlfredError("Claude Code is not installed on this PC.")
    if done.code == 124:
        raise AlfredError(f"Claude did not finish within {TIMEOUT_S // 60} minutes.")
    try:
        out = json.loads(done.out.strip().splitlines()[-1])
        out = out[-1] if isinstance(out, list) else out
        out["result"] = str(out.get("result") or "").strip()
    except (ValueError, IndexError, AttributeError, TypeError):
        last = (done.err or done.out or "").strip().splitlines()
        raise AlfredError(f"Claude Code failed: {last[-1][:200] if last else 'no output'}") \
            from None
    if out.get("is_error") or not out["result"]:
        why = out["result"][:300] or out.get("subtype") or "unknown error"
        raise AlfredError(f"Claude could not do that: {why}")
    return out["result"], str(out.get("session_id") or "")


@tool(name="ask_claude",
      description="Hand a request to Claude (Claude Code on the user's own subscription). Call "
                  "it whenever the user names Claude; speech-to-text may write cloud, clod or "
                  "Claud. Claude can read their Gmail, Calendar, Drive, meetings and to-dos "
                  "and draft emails. Takes 10 to 60 seconds: say you have asked Claude, then "
                  "read the answer when it arrives.",
      params={"request": S("What to ask or tell Claude, in the user's words."),
              "new_conversation": B("True to start a fresh Claude conversation instead of "
                                    "continuing the last one.")},
      required=["request"], blocking=False, scheduling="WHEN_IDLE", timeout_s=TIMEOUT_S)
def ask_claude(args: dict, ctx: ToolContext) -> str:
    state = paths.data_file("claude_session.json")
    resume = "" if arg_bool(args, "new_conversation") else \
        str(store.read_json(state, {}).get("session_id") or "")
    workdir = Path(str(ctx.config.get("claude_workdir") or Path.home())).expanduser()
    text, session_id = _claude(ctx, arg_str(args, "request"), cwd=workdir, resume=resume)
    if session_id:
        store.atomic_write_json(state, {"session_id": session_id})
    return f"Claude says: {text[:1200]}"


@tool(name="dev_agent",
      description="Build a small software project: Claude Code writes the files into a new "
                  "folder under Documents, Alfred Projects. Nothing is installed or run. "
                  "Takes a minute or more: say it has started, then read the result. "
                  "action: build",
      params={"action": S("build (the default)"),
              "tool_name": S("Unused."), "error_trace": S("Unused."), "script_path": S("Unused."),
              "auto_approve": B("Unused."),
              "description": S("What the project should do."),
              "language": S("Programming language (default: python)."),
              "project_name": S("Optional project folder name."),
              "timeout": I("Unused.")},
      blocking=False, timeout_s=TIMEOUT_S)
def dev_agent(args: dict, ctx: ToolContext) -> str:
    action = arg_str(args, "action", "build").lower()
    if action in ("heal", "repair", "fix_error", "apply_patch", "approve_patch"):
        raise AlfredError("Self-repair is not available. Ask Claude to look at the error.")
    if action != "build":
        raise AlfredError(f"Unknown action '{action}'. Use: build.")
    what = arg_str(args, "description")
    if not what:
        raise AlfredError("What should the project do?")
    name = re.sub(r"[^a-z0-9]+", "_", (arg_str(args, "project_name") or what).lower())
    name = name.strip("_")[:40].strip("_") or "project"
    folder = guard.check_write(Path.home() / "Documents" / "Alfred Projects" / name)
    folder.mkdir(parents=True, exist_ok=True)
    request = (f"Build this project in the current folder, in {arg_str(args, 'language', 'python')}"
               f": {what}\nWrite every file it needs, with a short README that says how to "
               "run it. Do not install or run anything.")
    text, _ = _claude(ctx, request, cwd=folder, tools=BUILD_TOOLS)
    return f"The project is in Documents, Alfred Projects, {name}. Claude says: {text[:1000]}"


# ---- code_helper ----------------------------------------------------------------
def _generate(ctx: ToolContext, prompt: str) -> str:
    """Code from the model, without the markdown fence it likes to add."""
    text = ctx.services.need("llm").text(prompt, tier="smart", timeout_s=60.0).strip()
    fenced = re.search(r"```[^\n]*\n(.*?)```", text, re.S)
    code = (fenced.group(1) if fenced else text).strip()
    if not code:
        raise AlfredError("I could not generate that code right now.")
    return code + "\n"


def _save(ctx: ToolContext, path: Path, code: str) -> str:
    """Write generated code; an existing file is replaced only after the on-screen Yes."""
    def write() -> str:
        store.atomic_write_text(path, code)
        ctx.show(path.name, code)
        return f"Saved {path.name} in {path.parent.name}."
    if path.exists():
        return ctx.confirm(f"code_overwrite:{path}", f"Overwrite {path.name}",
                           f"Replace {path} with newly generated code.", write)
    return write()


def _existing(args: dict) -> Path:
    raw = arg_str(args, "file_path")
    if not raw:
        raise AlfredError("Which file?")
    path = guard.check_read(raw)
    if not path.is_file():
        raise AlfredError(f"I could not find {path.name}.")
    return path


def _write(args: dict, ctx: ToolContext) -> str:
    what = arg_str(args, "description")
    if not what:
        raise AlfredError("What should the code do?")
    language = arg_str(args, "language", "python").lower()
    target = arg_str(args, "output_path") or "alfred_code" + _EXTENSIONS.get(language, ".txt")
    path = guard.check_write(target)        # relative names land on the Desktop
    return _save(ctx, path, _generate(ctx, f"Write a complete {language} file that does this: "
                                           f"{what}\nReturn only the code."))


def _edit(args: dict, ctx: ToolContext, change: str = "") -> str:
    path = guard.check_write(_existing(args))
    change = change or arg_str(args, "description") or arg_str(args, "instruction")
    if not change:
        raise AlfredError("What should I change in it?")
    old = path.read_text(encoding="utf-8", errors="replace")
    if len(old) > _MAX_EDIT_CHARS:           # never rewrite a file the model saw only part of
        raise AlfredError("That file is too large for me to edit safely.")
    return _save(ctx, path, _generate(ctx, f"Change this file as asked: {change}\nReturn the "
                                           f"whole new file and only the code.\n\n{old}"))


def _explain(args: dict, ctx: ToolContext) -> str:
    code = arg_str(args, "code")
    if not code and arg_str(args, "file_path"):
        code = _existing(args).read_text(encoding="utf-8", errors="replace")
    if not code:
        raise AlfredError("Give me the code or the file to look at.")
    focus = arg_str(args, "description")
    answer = ctx.services.need("llm").text(
        "Explain this code in three to six plain spoken sentences, no markdown."
        + (f" Focus on: {focus}." if focus else "") + f"\n\n{code[:8000]}",
        tier="smart", timeout_s=60.0).strip()
    if not answer:
        raise AlfredError("I could not explain that right now.")
    return answer[:600]


def _run(args: dict, ctx: ToolContext) -> str:
    path = _existing(args)
    interpreter = _INTERPRETERS.get(path.suffix.lower())
    if interpreter is None:
        raise AlfredError(f"I do not know how to run {path.suffix or 'that kind of'} files.")
    try:
        extra = shlex.split(arg_str(args, "args"))
    except ValueError:
        raise AlfredError("I could not read those arguments.") from None
    limit = min(max(arg_int(args, "timeout", 30), 1), 120)
    done = proc.run([*interpreter, str(path), *extra], timeout=limit, cwd=str(path.parent))
    if done.code == 127:
        raise AlfredError(f"{interpreter[0]} is not installed.")
    if done.code == 124:
        raise AlfredError(f"{path.name} did not finish within {limit} seconds.")
    output = (done.out if done.ok else done.err or done.out).strip()
    if output:
        ctx.show(f"Output of {path.name}", output[:4000])
    tail = " ".join(output[-300:].split())
    if done.ok:
        return f"{path.name} ran without errors." + (f" Output: {tail}" if tail else "")
    return f"{path.name} exited with code {done.code}." + (f" {tail}" if tail else "")


def _auto(args: dict, ctx: ToolContext) -> str:
    """Pick the action from what was given, without a model call."""
    what, has_file = arg_str(args, "description").lower(), bool(arg_str(args, "file_path"))
    if has_file and (not what or re.match(r"(run|execute|start)\b", what)):
        return _run(args, ctx) if what else _explain(args, ctx)
    if has_file and what:
        return _edit(args, ctx)
    return _explain(args, ctx) if arg_str(args, "code") else _write(args, ctx)


@tool(name="code_helper",
      description="Write, edit, explain or run a code file. Files are saved on the Desktop "
                  "unless output_path says otherwise; replacing an existing file asks on "
                  "screen first. action: write | edit | explain | run | build | auto",
      params={"action": S("write | edit | explain | run | build | auto (default: auto)"),
              "description": S("What the code should do or what change to make."),
              "language": S("Programming language (default: python)."),
              "output_path": S("Where to save the file."),
              "file_path": S("Path to an existing file for edit, explain or run."),
              "code": S("Raw code to explain."),
              "args": S("Command-line arguments for run."),
              "timeout": I("Run timeout in seconds (default 30, at most 120).")},
      required=["action"], blocking=False, timeout_s=200.0)
def code_helper(args: dict, ctx: ToolContext) -> str:
    action = choice(args, "action", ("write", "edit", "explain", "run", "build", "optimize",
                                     "screen_debug", "auto"), "auto")
    if action == "optimize":
        return _edit(args, ctx, "Make it faster and clearer without changing what it does.")
    return {"write": _write, "build": _write, "edit": _edit, "explain": _explain,
            "screen_debug": _explain, "run": _run, "auto": _auto}[action](args, ctx)
