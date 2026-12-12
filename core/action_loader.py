"""Discovery and dispatch for the assistant's action modules.

Every file in ``actions/`` that is not prefixed with ``_`` may declare a single
``TOOL`` dict — ``name``, ``description``, ``parameters`` and a ``handler``
callable, plus optional ``behavior`` and ``scheduling`` hints. :func:`discover_actions`
imports each one, validates its declaration and returns an :class:`ActionRegistry`
that exposes the tool declarations to the model and runs a handler by name.
A handler receives the call ``parameters`` plus only the context keyword
arguments it actually declares, and every call passes the path-safety guard
before the handler runs.
"""
from __future__ import annotations

import importlib.util
import inspect
import re
import sys
import traceback
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable, Optional

from core.path_guard import is_heavenly_restricted, check_action_params

_CTX_KEYS = ("player", "speak", "response", "session_memory")


def _opt_upper(value, allowed) -> Optional[str]:
    """Return the upper-cased value if it is in ``allowed``, else None."""
    if not isinstance(value, str):
        return None
    up = value.strip().upper()
    return up if up in allowed else None


@dataclass
class ActionRecord:
    """Metadata, handler and validation state for one discovered action module."""
    name: str = ""
    description: str = ""
    parameters: dict = field(default_factory=dict)
    handler: Optional[Callable] = None
    behavior: Optional[str] = None
    scheduling: Optional[str] = None
    filename: str = ""
    valid: bool = False
    error: str = ""


def _is_heavenly_restricted_params(val) -> bool:
    """Return whether ``val`` is a restricted parameter schema (delegates to is_heavenly_restricted)."""
    return bool(is_heavenly_restricted(val))


def _call_handler(fn: Callable, parameters: dict, ctx: dict):
    """Invoke the handler passing only the context kwargs it actually declares."""
    try:
        sig = inspect.signature(fn)
        accepts = set(sig.parameters)
        has_var_kw = any(p.kind == inspect.Parameter.VAR_KEYWORD for p in sig.parameters.values())
    except (TypeError, ValueError):
        accepts, has_var_kw = set(), False
    kwargs = {k: ctx.get(k) for k in _CTX_KEYS if has_var_kw or k in accepts}
    return fn(parameters, **kwargs)


class ActionRegistry:
    """Registry of valid discovered actions: exposes tool declarations and dispatches calls."""

    def __init__(self, actions: dict[str, ActionRecord], logger: Optional[Callable[[str], None]] = None):
        """Store the valid actions mapping and the logger callback."""
        self._actions = actions
        self._log = logger or (lambda msg: None)

    def get_tool_declarations(self) -> list[dict]:
        """Return a tool declaration dict (name, description, parameters, optional behavior) per action."""
        decls = []
        for rec in self._actions.values():
            decl = {"name": rec.name, "description": rec.description, "parameters": rec.parameters}
            if rec.behavior:
                decl["behavior"] = rec.behavior
            decls.append(decl)
        return decls

    def has(self, name: str) -> bool:
        """Return True if an action with this name is registered."""
        return name in self._actions

    def scheduling(self, name: str) -> Optional[str]:
        """How this action's result should re-enter the conversation, if it said."""
        rec = self._actions.get(name)
        return rec.scheduling if rec else None

    def names(self) -> set[str]:
        """Return the set of registered action names."""
        return set(self._actions)

    def run(self, name: str, parameters: dict, ctx: dict):
        """Validate parameters and run the named action's handler."""
        rec = self._actions.get(name)
        if rec is None or rec.handler is None:
            return f"Unknown action: {name}"
        parameters = parameters or {}
        if is_heavenly_restricted(parameters):
            ok, msg = check_action_params(name, parameters)
            return msg
        ok, msg = check_action_params(name, parameters)
        if not ok:
            return msg
        try:
            return _call_handler(rec.handler, parameters, ctx or {})
        except Exception as e:
            self._log(f"Action '{name}' failed: {e}")
            return f"Sir, the {name} action failed: {e}"


def _validate(module, filename: str) -> ActionRecord:
    """Returns an ActionRecord; .valid=False + .error set on any problem. Never raises."""
    tool = getattr(module, "TOOL", None)
    if not isinstance(tool, dict):
        return ActionRecord(filename=filename, error="no TOOL dict")
    name = tool.get("name")
    handler = tool.get("handler")
    parameters = tool.get("parameters", {})
    if not isinstance(name, str) or not name:
        return ActionRecord(filename=filename, error="TOOL.name missing or not a string")
    if not callable(handler):
        return ActionRecord(name=name, filename=filename, error="TOOL.handler is not callable")
    if not isinstance(parameters, dict):
        return ActionRecord(name=name, filename=filename, error="TOOL.parameters is not a dict")
    return ActionRecord(
        name=name,
        description=str(tool.get("description", "")),
        parameters=parameters,
        handler=handler,
        behavior=tool.get("behavior"),
        scheduling=tool.get("scheduling"),
        filename=filename,
        valid=True,
    )


def _import_module(path: Path):
    mod_name = f"_action_{path.stem}"
    spec = importlib.util.spec_from_file_location(mod_name, path)
    if spec is None or spec.loader is None:
        raise ImportError(f"cannot load spec for {path}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[mod_name] = module
    spec.loader.exec_module(module)
    return module


def discover_actions(actions_dir, reserved_names=None, logger: Optional[Callable[[str], None]] = None) -> ActionRegistry:
    """Scans actions_dir for *.py files (skips files starting with '_')."""
    log = logger or (lambda msg: None)
    reserved = set(reserved_names or ())
    actions_dir = Path(actions_dir)
    found: dict[str, ActionRecord] = {}

    if not actions_dir.is_dir():
        log(f"Actions directory not found: {actions_dir}")
        return ActionRegistry(found, logger)

    for path in sorted(actions_dir.glob("*.py")):
        if path.name.startswith("_"):
            continue
        try:
            module = _import_module(path)
        except Exception as e:
            log(f"Skipped {path.name}: import failed ({e})")
            traceback.clear_frames(sys.exc_info()[2]) if sys.exc_info()[2] else None
            continue
        rec = _validate(module, path.name)
        if not rec.valid:
            if rec.error != "no TOOL dict":
                log(f"Skipped {path.name}: {rec.error}")
            continue
        if rec.name in reserved:
            log(f"Skipped {path.name}: name '{rec.name}' is reserved")
            continue
        if rec.name in found:
            log(f"Skipped {path.name}: duplicate action name '{rec.name}'")
            continue
        found[rec.name] = rec

    log(f"Loaded {len(found)} actions")
    return ActionRegistry(found, logger)


class ActionLoader:
    """Convenience class wrapper for action discovery."""

    def __init__(self, actions_dir=None, logger: Optional[Callable[[str], None]] = None):
        """Set the actions directory (defaults to the repo's actions/ folder) and logger."""
        if actions_dir is None:
            actions_dir = Path(__file__).resolve().parent.parent / "actions"
        self.actions_dir = Path(actions_dir)
        self.logger = logger

    def discover_actions(self, reserved_names=None) -> ActionRegistry:
        """Discover actions in ``actions_dir`` and return an ActionRegistry."""
        return discover_actions(self.actions_dir, reserved_names=reserved_names, logger=self.logger)
