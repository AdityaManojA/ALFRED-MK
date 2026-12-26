"""protocol_engine: named routines, each an ordered list of tool calls.

YAML shape (legacy): <name>: {description, triggers: [...], steps: [{tool, parameters,
sleep_ms}]}. Files come from paths.protocols_files(), later files override earlier ones.
New routines are saved only to the data-root file, and only after the on-screen Yes.
"""
from __future__ import annotations

import datetime as dt
import json
import re
import threading
from pathlib import Path
from typing import Any, Callable

from alfred import AlfredError, log, paths, store
from alfred.tools import A, B, S, ToolContext, arg_str, choice, tool

REFUSED = ("terminal_admin", "powershell_admin")    # legacy steps that ran commands as admin
MAX_SLEEP_MS = 2000
_FAILED = ("unknown tool", "missing:", "tool '", "error", "i could not", "i cannot",
           "i am not allowed", "could not", "that failed")
_lock = threading.Lock()                            # read-modify-write of the user file
_log = log.get(__name__)


def _yaml() -> Any:
    try:
        import yaml
    except ImportError:
        raise AlfredError("Routines need the PyYAML package, which is not installed.") from None
    return yaml


def _read(path: Path) -> dict[str, dict]:
    try:
        data = _yaml().safe_load(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        return {}
    except (OSError, ValueError, _yaml().YAMLError) as exc:
        _log.warning("routine file %s skipped: %s", path.name, exc)
        return {}
    return {str(k): v for k, v in data.items() if isinstance(v, dict)} \
        if isinstance(data, dict) else {}


def _user_files() -> list[Path]:
    """The files a routine may be saved to or deleted from; the save target is first."""
    root = paths.data_root()
    target = root / "config" / "protocols.yaml"
    return [target] + [p for p in paths.protocols_files()
                       if p != target and p.is_relative_to(root)]


def load() -> dict[str, dict]:
    merged: dict[str, dict] = {}
    for path in paths.protocols_files():
        merged.update(_read(path))
    return merged


def _change(edit: Callable[[Path, dict], bool]) -> None:
    """Run edit(path, routines) on each user file; write back the ones it changed."""
    with _lock:
        for path in _user_files():
            data = _read(path)
            if edit(path, data):
                store.atomic_write_text(path, _yaml().safe_dump(
                    data, default_flow_style=False, sort_keys=False, allow_unicode=True))


def _slug(name: str) -> str:
    return re.sub(r"[^a-z0-9]+", "_", name.lower()).strip("_")


def _find(routines: dict[str, dict], text: str) -> str:
    """Routine key for a name or one of its trigger phrases. '' when none."""
    want = _slug(text)
    for key, body in routines.items():
        triggers = body.get("triggers") or []
        if want and want in (_slug(key), *(_slug(str(t)) for t in triggers)):
            return key
    return ""


def _steps(raw: Any) -> list[tuple[str, dict, int]]:
    """Validated (tool, parameters, sleep_ms). Raises before anything has run."""
    if isinstance(raw, str):
        try:
            raw = json.loads(raw)
        except ValueError:
            raw = None
    if not isinstance(raw, list) or not raw:
        raise AlfredError("A routine needs at least one step.")
    out = []
    for n, step in enumerate(raw, 1):
        step = step if isinstance(step, dict) else {}
        name = str(step.get("tool") or step.get("action") or "").strip()
        params = step.get("parameters") or step.get("params") or {}
        if not name or not isinstance(params, dict):
            raise AlfredError(f"Step {n} needs a tool name and its parameters.")
        if name.lower() in REFUSED:
            raise AlfredError(f"Step {n} runs an administrator command, which routines "
                              "may not do.")
        if name.lower() == "protocol_engine":
            raise AlfredError(f"Step {n} calls another routine, which is not allowed.")
        try:
            pause = int(float(step.get("sleep_ms") or 0))
        except (TypeError, ValueError):
            pause = 0
        out.append((name, params, min(max(pause, 0), MAX_SLEEP_MS)))
    return out


def _fill(obj: Any, values: dict[str, str]) -> Any:
    """Replace {name} in every string of a nested structure."""
    if isinstance(obj, str):
        for key, value in values.items():
            obj = obj.replace("{" + key + "}", value)
        return obj
    if isinstance(obj, dict):
        return {k: _fill(v, values) for k, v in obj.items()}
    return [_fill(v, values) for v in obj] if isinstance(obj, list) else obj


def _failed(text: str) -> bool:
    # shortcut: call_tool returns only text, so failure is read from how it starts;
    # upgrade when the contract hands back a status.
    low = text.strip().lower()
    return low.startswith(_FAILED) or low.endswith("is not available on this system.")


def _execute(args: dict, ctx: ToolContext, routines: dict[str, dict], key: str) -> str:
    if ctx.call_tool is None:
        raise AlfredError("Routines cannot run right now.")
    steps = _steps(routines[key].get("steps"))
    now = dt.datetime.now()
    given = args.get("variables")
    values = {"date": now.strftime("%Y-%m-%d"), "time": now.strftime("%H:%M:%S"),
              "timestamp": now.strftime("%Y%m%d_%H%M%S"),
              **{str(k): str(v) for k, v in (given if isinstance(given, dict) else {}).items()}}
    said: list[str] = []
    for n, (name, params, pause) in enumerate(steps, 1):
        if name == "sleep":                  # legacy pseudo-step {tool: sleep, seconds: n}
            try:
                pause = min(int(float(params.get("seconds") or 0) * 1000), MAX_SLEEP_MS)
            except (TypeError, ValueError):
                pause = 0
        else:
            try:
                result = str(ctx.call_tool(name, _fill(params, values)) or "Done.")
            except Exception as exc:         # a step must not take the routine's caller down
                result = f"Error: {exc}"
            if "[CONFIRMATION_PENDING]" in result:
                return result                # the rest waits for the user's click; say so
            if _failed(result):
                return f"Routine '{key}' stopped at step {n}, {name}: {result[:300]}"
            said.append(result[:150])
        if pause and ctx.cancel.wait(pause / 1000) or ctx.cancel.is_set():
            return f"Routine '{key}' was cancelled after step {n}."
    return f"Routine '{key}' finished, {len(steps)} steps. {' '.join(said)}"[:600]


def _create(args: dict, ctx: ToolContext) -> str:
    key = _slug(arg_str(args, "protocol_name"))
    if not key:
        raise AlfredError("What should the routine be called?")
    steps = [{"tool": name, "parameters": params, **({"sleep_ms": pause} if pause else {})}
             for name, params, pause in _steps(args.get("steps"))]
    raw = args.get("triggers")
    if isinstance(raw, str):
        raw = [t.strip() for t in raw.strip("[]").replace('"', "").split(",")]
    triggers = [str(t) for t in raw or [] if str(t).strip()] or [key.replace("_", " ")]
    body = {"description": arg_str(args, "description"), "triggers": triggers, "steps": steps}
    target = _user_files()[0]

    def save() -> str:
        def edit(path: Path, data: dict) -> bool:
            if path == target:
                data[key] = body
                return True
            return data.pop(key, None) is not None       # an older copy would shadow this one
        _change(edit)
        return f"Routine '{key}' saved with {len(steps)} steps."
    # Always confirmed: a saved routine runs tools later without the user watching.
    detail = "\n".join(f"{n}. {s['tool']} {json.dumps(s['parameters'], ensure_ascii=False)}"
                       for n, s in enumerate(steps, 1))
    return ctx.confirm(f"routine_create:{key}", f"Save routine: {key}", detail, save)


def _delete(ctx: ToolContext, key: str) -> str:
    if not any(key in _read(p) for p in _user_files()):
        raise AlfredError(f"'{key}' is a built-in routine and cannot be removed.")

    def remove() -> str:
        _change(lambda path, data: data.pop(key, None) is not None)
        return f"Routine '{key}' removed." if key not in load() else \
            f"Your version of '{key}' is removed; the built-in one is back."
    return ctx.confirm(f"routine_delete:{key}", f"Delete routine: {key}",
                       "The routine is removed for good.", remove)


@tool(name="protocol_engine",
      description="Routines, workflows, protocols and macros: one phrase runs several tools "
                  "in order. Use it when the user names a routine or says one of its trigger "
                  "phrases, or wants to create, list or delete one. Creating and deleting ask "
                  "on screen first. action: execute | create | list | match_trigger | delete",
      params={"action": S("execute | create | list | match_trigger | delete"),
              "protocol_name": S("Name or trigger phrase of the routine."),
              "variables": {"type": "OBJECT",
                            "description": "Optional values for {name} placeholders in steps."},
              "steps": A("For create: the steps in order, each with 'tool' (string), "
                         "'parameters' (object) and optional 'sleep_ms' (integer).",
                         items={"type": "OBJECT"}),
              "triggers": A("For create: phrases that start this routine."),
              "description": S("For create: what the routine does."),
              "ask_confirmation": B("Ignored: creating always asks on screen.")},
      required=["action"])
def protocol_engine(args: dict, ctx: ToolContext) -> str:
    action = choice(args, "action", ("execute", "run", "create", "create_workflow", "list",
                                     "list_protocols", "match_trigger", "delete", "remove"),
                    "execute")
    if action.startswith("create"):
        return _create(args, ctx)
    routines = load()
    if action.startswith("list"):
        if not routines:
            return "There are no routines yet."
        ctx.show("Routines", "\n".join(
            f"{k} ({len(v.get('steps') or [])} steps): {v.get('description') or ''}"
            for k, v in routines.items()))
        return f"{len(routines)} routines: {', '.join(k.replace('_', ' ') for k in routines)}."
    asked = next((arg_str(args, k) for k in ("protocol_name", "name", "target", "text", "trigger")
                  if arg_str(args, k)), "")
    key = _find(routines, asked)
    if not key:
        raise AlfredError(f"There is no routine called '{asked}'." if asked else "Which routine?")
    if action == "match_trigger":
        body = routines[key]
        return (f"That matches the routine '{key}', {len(body.get('steps') or [])} steps: "
                f"{body.get('description') or 'no description'}")
    if action in ("delete", "remove"):
        return _delete(ctx, key)
    return _execute(args, ctx, routines, key)
