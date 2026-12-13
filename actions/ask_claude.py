"""ask_claude: hand a request to Claude through Claude Code (`claude -p`), on the user's
Claude subscription (Pro/Max login), never the paid API: ANTHROPIC_API_KEY is removed from
the child's environment so Claude Code cannot fall back to API billing.

Claude runs with Claude Code's normal permission rules plus `claude_allowed_tools` from
api_keys.json. Headless, anything it would have to ask about is refused, not done: a
misheard voice command cannot send mail or run commands unless the user allowed that tool.

api_keys.json (all optional):
    "claude_workdir":       folder Claude works in (default: your home folder)
    "claude_allowed_tools": e.g. ["Read", "Glob", "Grep", "WebSearch", "WebFetch", "mcp__levern__*"]
    "claude_model":         e.g. "sonnet" (default: Claude Code's own default)
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
from pathlib import Path

_STATE = Path(__file__).resolve().parent.parent / "data" / "claude_session.json"
_TIMEOUT_S = 300
_DEFAULT_TOOLS = ["Read", "Glob", "Grep", "WebSearch", "WebFetch"]
_VOICE_RULES = (
    "The user is speaking to you through ALFRED, a voice assistant, and your reply will be "
    "read aloud. Do what they ask if your tools allow it. Reply in at most three short, plain "
    "sentences: no markdown, lists, code or links. If a tool you need was not allowed, say "
    "which one in a few words."
)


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


def build_command(request: str, cfg: dict, resume: str | None) -> list[str]:
    """The claude -p command line for one request."""
    exe = shutil.which("claude") or str(Path.home() / ".local" / "bin" / "claude.exe")
    tools = cfg.get("claude_allowed_tools") or _DEFAULT_TOOLS
    cmd = [exe, "-p", request, "--output-format", "json",
           "--append-system-prompt", _VOICE_RULES, "--allowedTools", *tools]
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
        proc = subprocess.run(build_command(request, cfg, resume), cwd=workdir, env=env,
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
        "answer. Use ONLY when the user explicitly says to ask, tell or have Claude do something "
        "(\"ask Claude…\", \"tell Claude to…\", \"have Claude…\"). Pass their request in their words. "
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
