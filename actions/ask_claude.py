"""ask_claude: hand a request to Claude through Claude Code (`claude -p`), on the user's
Claude subscription (Pro/Max login), never the paid API: ANTHROPIC_API_KEY is removed from
the child's environment so Claude Code cannot fall back to API billing.

Claude runs with Claude Code's normal permission rules plus `claude_allowed_tools` from
api_keys.json. Headless, anything it would have to ask about is refused, not done: a
misheard voice command cannot send mail or run commands unless the user allowed that tool.

api_keys.json (all optional):
    "claude_workdir":       folder Claude works in (default: your home folder)
    "claude_allowed_tools": the exact tool list, replacing the default: read-only tools of every
                            connector Claude Code has, plus Gmail drafts and Levern quests
    "claude_model":         e.g. "sonnet" (default: Claude Code's own default)
"""

from __future__ import annotations

import json
import os
import shutil
import sys
import subprocess
import time
from pathlib import Path

_STATE = Path(__file__).resolve().parent.parent / "data" / "claude_session.json"
_TIMEOUT_S = 300
_DEFAULT_TOOLS = ["Read", "Glob", "Grep", "WebSearch", "WebFetch"]
_VOICE_RULES = (
    "The user is speaking to you through ALFRED, a voice assistant, and your reply will be "
    "read aloud. Do what they ask if your tools allow it. Reply in at most three short, plain "
    "sentences: no markdown, lists, code or links. If a tool you need was not allowed, say "
    "which one in a few words. When they ask about status, updates, progress, your activities, "
    "your chats or what you are working on, they mean their Claude Code sessions: answer from "
    "the digest of recent sessions below (and read a transcript under ~/.claude/projects for "
    "more), not from their to-do app, unless they name it. Their email, calendar and to-dos "
    "are in the connectors."
)


_PROJECTS = Path.home() / ".claude" / "projects"


def _text_of(msg: dict) -> str:
    """The plain text of a transcript message (no tool calls or results)."""
    c = (msg or {}).get("content")
    if isinstance(c, str):
        return c
    if isinstance(c, list):
        return " ".join(b.get("text", "") for b in c if isinstance(b, dict) and b.get("type") == "text")
    return ""


def recent_sessions(limit: int = 5, skip: Path | None = None) -> str:
    """A short digest of the user's latest Claude Code sessions (the desktop app's Code tab and
    the terminal), read from their transcripts: the project, how long ago, the last request and
    the last reply. ALFRED's own `claude -p` runs (in `skip`) are left out."""
    try:
        files = sorted(_PROJECTS.glob("*/*.jsonl"), key=lambda f: f.stat().st_mtime, reverse=True)
    except OSError:
        return ""
    skip_dir = None
    if skip is not None:
        skip_dir = "".join(ch if ch.isalnum() else "-" for ch in str(skip))
    out = []
    for f in files:
        if len(out) >= limit:
            break
        if skip_dir and f.parent.name == skip_dir:
            continue
        try:
            with open(f, "rb") as fh:
                fh.seek(max(0, f.stat().st_size - 400_000))
                lines = fh.read().decode("utf-8", "replace").splitlines()[1:]
        except OSError:
            continue
        asked = said = title = ""
        for line in reversed(lines):
            try:
                d = json.loads(line)
            except ValueError:
                continue
            t = d.get("type")
            if not title and t in ("summary", "ai-title", "custom-title"):
                title = d.get("summary") or d.get("title") or d.get("customTitle") or ""
            if t == "assistant" and not said:
                said = _text_of(d.get("message")).strip()
            elif t == "user" and not asked and not d.get("isMeta"):
                txt = _text_of(d.get("message")).strip()
                if txt and not txt.startswith("<"):
                    asked = txt
            if asked and said and title:
                break
        if not said:                    # nothing done in it yet ("hi")
            continue
        mins = int((time.time() - f.stat().st_mtime) / 60)
        ago = f"{mins} min ago" if mins < 120 else f"{mins // 60} h ago"
        name = f.parent.name
        project = "a chat" if "scratch-workspaces" in name else name.split("-Projects-")[-1]
        out.append(f"- {project} ({ago}){': ' + title if title else ''}\n"
                   f"  last asked: {asked[:300]}\n  last reply: {said[:500]}")
    return "\n".join(out)


def _config() -> dict:
    try:
        from memory.config_manager import load_api_keys
        return load_api_keys()
    except Exception:
        return {}


def _last_session() -> str | None:
    try:
        return json.loads(_STATE.read_text(encoding="utf-8")).get("session_id")
    except (OSError, ValueError):
        return None


def _save_session(session_id: str) -> None:
    try:
        _STATE.parent.mkdir(parents=True, exist_ok=True)
        _STATE.write_text(json.dumps({"session_id": session_id}), encoding="utf-8")
    except OSError:
        pass


_TOOLS_CACHE = _STATE.with_name("claude_tools.json")
_READ_VERBS = ("get_", "list_", "search_", "read_", "query", "download_", "follow_", "suggest_",
               "view_", "guide")
# Private and undoable: a draft is not sent, a quest is only in the user's own list
_SAFE_WRITES = {"create_draft", "update_draft", "add_quest", "complete_quest", "edit_steps",
                "update_quest"}


# Claude Code lists only the connectors that finished loading by the time it starts, a different
# set each run, so the claude.ai connectors' tools are known here too (filtered like the rest
# by default_tools); a name the user does not have does no harm
_KNOWN_SERVERS = {
    "claude_ai_Gmail": "search_threads get_thread get_message list_labels list_drafts get_draft "
                       "create_draft update_draft download_gmail_attachment",
    "claude_ai_Google_Calendar": "list_calendars list_events get_event search_events suggest_time",
    "claude_ai_Google_Drive": "search_files read_file_content get_file_metadata list_recent_files "
                              "download_file_content list_shared_drives",
    "claude_ai_Meetings": "list_meetings get_meeting get_meeting_action_items get_meeting_transcript",
    "claude_ai_Claude_Docs": "read query guide",
    "levern": "get_brief list_quests get_quest add_quest complete_quest update_quest edit_steps",
    "claude_ai_Levern": "get_brief list_quests get_quest add_quest complete_quest update_quest edit_steps",
}
_KNOWN = [f"mcp__{srv}__{n}" for srv, names in _KNOWN_SERVERS.items() for n in names.split()]


def _exe() -> str:
    """The Claude Code CLI. Apps started at sign-in (a macOS LaunchAgent) get a bare PATH, so the
    usual install places are checked too."""
    found = shutil.which("claude")
    if found:
        return found
    name = "claude.exe" if sys.platform == "win32" else "claude"
    for d in (Path.home() / ".local" / "bin", Path.home() / ".claude" / "local",
              Path("/opt/homebrew/bin"), Path("/usr/local/bin")):
        if (d / name).is_file():
            return str(d / name)
    return str(Path.home() / ".local" / "bin" / name)


def connector_tools(env: dict | None = None) -> list[str]:
    """Every MCP tool Claude Code has (the user's claude.ai connectors and local servers).
    Claude Code lists them as it starts, before any model call: read that, stop it. Cached a day."""
    known: list[str] = []
    try:
        cached = json.loads(_TOOLS_CACHE.read_text(encoding="utf-8"))
        known = cached["tools"]
        if time.time() - cached["at"] < 86400:
            return sorted(set(known) | set(_KNOWN))
    except (OSError, ValueError, KeyError):
        pass
    tools: list[str] = []
    try:
        p = subprocess.Popen([_exe(), "-p", "hi", "--output-format", "stream-json", "--verbose"],
                             stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, stdin=subprocess.DEVNULL,
                             text=True, encoding="utf-8", errors="replace", env=env,
                             creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
        try:
            for line in p.stdout:
                try:
                    ev = json.loads(line)
                except ValueError:
                    continue
                if ev.get("type") == "system" and ev.get("subtype") == "init":
                    tools = [t for t in ev.get("tools", []) if t.startswith("mcp__")]
                    break
        finally:
            p.kill()
    except OSError:
        return sorted(set(known) | set(_KNOWN))
    tools = sorted(set(tools) | set(known))      # never shrinks: a slow connector is still allowed
    if tools:
        try:
            _TOOLS_CACHE.write_text(json.dumps({"at": time.time(), "tools": tools}), encoding="utf-8")
        except OSError:
            pass
    return sorted(set(tools) | set(_KNOWN))


def default_tools(mcp_tools: list[str]) -> list[str]:
    """Read-only tools, plus drafts and to-dos: nothing that sends, deletes or shares."""
    picked = []
    for t in mcp_tools:
        name = t.rsplit("__", 1)[-1]
        if name.startswith(_READ_VERBS) or name in _SAFE_WRITES:
            picked.append(t)
    return _DEFAULT_TOOLS + picked


def build_command(request: str, cfg: dict, resume: str | None, mcp_tools: list[str] = ()) -> list[str]:
    """The claude -p command line for one request."""
    exe = _exe()
    tools = cfg.get("claude_allowed_tools") or default_tools(list(mcp_tools))
    rules = _VOICE_RULES
    digest = recent_sessions(skip=Path(cfg.get("claude_workdir") or Path.home()))
    if digest:
        rules += "\n\nRecent Claude Code sessions, newest first:\n" + digest
    cmd = [exe, "-p", request, "--output-format", "json",
           "--append-system-prompt", rules, "--allowedTools", *tools]
    if cfg.get("claude_model"):
        cmd += ["--model", str(cfg["claude_model"])]
    if resume:
        cmd += ["--resume", resume]
    return cmd


def ask_claude(parameters: dict, **_kwargs) -> str:
    request = str(parameters.get("request") or "").strip()
    if not request:
        return "Nothing to ask Claude."
    cfg = _config()
    resume = None if parameters.get("new_conversation") else _last_session()
    env = {k: v for k, v in os.environ.items() if k not in ("ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN")}
    workdir = Path(cfg.get("claude_workdir") or Path.home())
    try:
        mcp = [] if cfg.get("claude_allowed_tools") else connector_tools(env)
        proc = subprocess.run(build_command(request, cfg, resume, mcp), cwd=workdir, env=env,
                              capture_output=True, text=True, encoding="utf-8", errors="replace",
                              timeout=_TIMEOUT_S, stdin=subprocess.DEVNULL,
                              creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
    except FileNotFoundError:
        return "Claude Code is not installed on this PC."
    except subprocess.TimeoutExpired:
        return f"Claude did not finish within {_TIMEOUT_S // 60} minutes."
    try:
        out = json.loads(proc.stdout.strip().splitlines()[-1])
    except (ValueError, IndexError):
        err = (proc.stderr or proc.stdout or "no output").strip().splitlines()
        return f"Claude Code failed: {err[-1][:200] if err else 'no output'}"
    if out.get("session_id"):
        _save_session(out["session_id"])
    text = str(out.get("result") or "").strip()
    if out.get("is_error") or not text:
        return f"Claude could not do that: {text[:300] or out.get('subtype', 'unknown error')}"
    return f"Claude says: {text[:1200]}"


TOOL = {
    "name": "ask_claude",
    "description": (
        "Hand a request to Claude (Claude Code on the user's own Claude subscription) and get its "
        "answer. Call it whenever the user names Claude (\"ask Claude…\", \"tell Claude to…\", "
        "\"have Claude…\"); speech-to-text may write the name as cloud, clod or Claud. Do not "
        "answer such a request yourself or with another tool. Claude can read the user's Gmail, "
        "Calendar, Drive, Docs, Sheets, meetings and Levern to-dos, and draft emails. Pass the "
        "request in their words, with anything it refers to (for example the clipboard's "
        "contents, which you fetch first). "
        "It takes 10 to 60 seconds: say briefly that you have asked Claude, then read Claude's "
        "answer when it arrives. Follow-ups continue the same Claude conversation unless "
        "new_conversation is true."
    ),
    "parameters": {
        "type": "OBJECT",
        "properties": {
            "request": {"type": "STRING", "description": "What to ask or tell Claude, in the user's words."},
            "new_conversation": {"type": "BOOLEAN",
                                 "description": "True to start a fresh Claude conversation instead of continuing the last one."},
        },
        "required": ["request"],
    },
    "handler": ask_claude,
    "behavior": "NON_BLOCKING",
    "scheduling": "WHEN_IDLE",
}
