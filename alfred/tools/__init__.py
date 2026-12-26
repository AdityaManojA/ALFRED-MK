"""Tool registry. The only API a tool file needs."""
from __future__ import annotations

import importlib
import logging
import pkgutil
import re
import sys
import threading
from dataclasses import dataclass, field
from typing import Any, Callable

from alfred import AlfredError

ToolError = AlfredError
SCHEDULING = ("WHEN_IDLE", "SILENT", "INTERRUPT")
_NAME = re.compile(r"^[a-zA-Z_][a-zA-Z0-9_]{0,63}$")
_log = logging.getLogger("alfred.tools")


# ---- schema helpers (Gemini function-declaration dialect, upper-case types) ----
def S(description: str = "") -> dict:
    return {"type": "STRING", "description": description}


def N(description: str = "") -> dict:
    return {"type": "NUMBER", "description": description}


def I(description: str = "") -> dict:  # noqa: E743
    return {"type": "INTEGER", "description": description}


def B(description: str = "") -> dict:
    return {"type": "BOOLEAN", "description": description}


def A(description: str = "", items: dict | None = None) -> dict:
    return {"type": "ARRAY", "items": items or {"type": "STRING"}, "description": description}


# ---- argument helpers (the model sends loose types; never trust them) ----
def arg_str(args: dict, key: str, default: str = "") -> str:
    v = args.get(key)
    return default if v is None else str(v).strip()


def arg_num(args: dict, key: str, default: float = 0.0) -> float:
    v = args.get(key)
    if v is None or v == "":
        return default
    try:
        return float(str(v).replace(",", ""))
    except ValueError:
        raise ToolError(f"'{v}' is not a number.") from None


def arg_int(args: dict, key: str, default: int = 0) -> int:
    return int(arg_num(args, key, float(default)))


def arg_bool(args: dict, key: str, default: bool = False) -> bool:
    v = args.get(key)
    if v is None:
        return default
    if isinstance(v, str):
        return v.strip().lower() in ("true", "1", "yes", "on")
    return bool(v)


def choice(args: dict, key: str, allowed: tuple[str, ...], default: str = "") -> str:
    """Lower-cased value of args[key], which must be one of allowed."""
    v = arg_str(args, key, default).lower().replace(" ", "_").replace("-", "_")
    if v not in allowed:
        raise ToolError(f"Unknown {key} '{v}'. Use one of: {', '.join(allowed)}.")
    return v


@dataclass(frozen=True)
class ToolResult:
    text: str
    silent: bool = False        # reply goes with SILENT scheduling; the model stays quiet
    quiet_s: float = 0.0        # hold app prompts back this long afterwards (music just started)
    image: bytes | None = None  # JPEG shown to the model right after the tool response
    image_note: str = ""        # e.g. "[IMAGE SOURCE: SCREEN CAPTURE]"
    then: str = ""              # "" | "sleep" | "shutdown" | "clear_chat": after the reply


@dataclass
class ToolContext:
    config: Any                 # alfred.config.Config
    bus: Any                    # alfred.bus.Bus
    services: Any               # alfred.api.Services
    platform: Any               # alfred.platform.Platform
    confirm_gate: Any = None    # alfred.confirm.Confirm
    log: logging.Logger = _log
    cancel: threading.Event = field(default_factory=threading.Event)
    attached_file: str = ""     # last file the user dropped on the window
    call_tool: Callable[[str, dict], str] | None = None  # run another tool (routines only)

    def say(self, text: str, *, key: str = "") -> None:
        """Speak later, when the conversation is idle. Never interrupts."""
        session = getattr(self.services, "session", None)
        if session is not None:
            session.say(text, key=key)
        else:
            self.toast(text)

    def show(self, title: str, text: str) -> None:
        from alfred.bus import ShowContent
        self.bus.publish(ShowContent(title, text))

    def toast(self, text: str, level: str = "info") -> None:
        from alfred.bus import Toast
        self.bus.publish(Toast(text, level))

    def confirm(self, key: str, title: str, detail: str, run: Callable[[], str]) -> str:
        """Park a destructive action behind the on-screen Yes/No. Return this value
        from the tool unchanged."""
        if self.confirm_gate is None:
            return "I cannot do that without the on-screen confirmation."
        return self.confirm_gate.request(key, title, detail, run)


@dataclass(frozen=True)
class ToolSpec:
    name: str
    description: str
    params: dict[str, dict]
    required: tuple[str, ...]
    fn: Callable[[dict, ToolContext], "str | ToolResult"]
    blocking: bool = True                # False -> declared NON_BLOCKING
    scheduling: str | None = None        # one of SCHEDULING
    platforms: tuple[str, ...] = ()      # sys.platform values; empty = everywhere
    timeout_s: float = 30.0              # after this the reply is "Still working on ..."
    repeat: int = 1                      # identical calls allowed per user request
    once_per_request: bool = False       # loop-guard key is the name alone
    declare_behavior: bool = False       # True when legacy sent an explicit "behavior"

    def declaration(self) -> dict:
        d: dict[str, Any] = {
            "name": self.name,
            "description": self.description,
            "parameters": {"type": "OBJECT", "properties": dict(self.params),
                           "required": list(self.required)},
        }
        if not self.blocking:
            d["behavior"] = "NON_BLOCKING"
        elif self.declare_behavior:
            d["behavior"] = "BLOCKING"
        return d


class Registry:
    def __init__(self) -> None:
        self._specs: dict[str, ToolSpec] = {}

    def add(self, spec: ToolSpec) -> None:
        if not _NAME.match(spec.name):
            raise ValueError(f"bad tool name: {spec.name!r}")
        if spec.name in self._specs:
            raise ValueError(f"duplicate tool: {spec.name}")
        if spec.scheduling not in (None, *SCHEDULING):
            raise ValueError(f"{spec.name}: bad scheduling {spec.scheduling!r}")
        if set(spec.required) - set(spec.params):
            raise ValueError(f"{spec.name}: required names a missing parameter")
        self._specs[spec.name] = spec

    def get(self, name: str) -> ToolSpec | None:
        return self._specs.get(name)

    def names(self) -> list[str]:
        return sorted(self._specs)

    def declarations(self, platform: str = sys.platform) -> list[dict]:
        return [s.declaration() for _, s in sorted(self._specs.items())
                if not s.platforms or platform in s.platforms]

    def call(self, name: str, args: Any, ctx: ToolContext, *, cap: int = 4000) -> ToolResult:
        """Run one tool. Never raises. No loop guard here: that is the Dispatcher."""
        spec = self._specs.get(name)
        if spec is None:
            return ToolResult(f"Unknown tool: {name}")
        if spec.platforms and sys.platform not in spec.platforms:
            return ToolResult(f"{name} is not available on this system.")
        args = {k: v for k, v in (args if isinstance(args, dict) else {}).items()
                if v is not None}
        missing = [k for k in spec.required if k not in args or args[k] == ""]
        if missing:
            return ToolResult(f"Missing: {', '.join(missing)}.")
        try:
            out = spec.fn(args, ctx)
        except AlfredError as e:
            return ToolResult(str(e) or f"{name} could not do that.")
        except Exception as e:  # a tool must never take the session down
            ctx.log.exception("tool %s failed", name)
            return ToolResult(f"Tool '{name}' failed: {e}")
        if isinstance(out, ToolResult):
            text = (out.text or "Done.")[:cap]
            return out if text == out.text else ToolResult(
                text, out.silent, out.quiet_s, out.image, out.image_note, out.then)
        return ToolResult(str(out).strip()[:cap] if out else "Done.")


registry = Registry()


def tool(*, name: str, description: str, params: dict[str, dict] | None = None,
         required: list[str] | tuple[str, ...] = (), blocking: bool = True,
         scheduling: str | None = None, platforms: tuple[str, ...] = (),
         timeout_s: float = 30.0, repeat: int = 1, once_per_request: bool = False,
         declare_behavior: bool = False) -> Callable:
    """Register fn(args, ctx) as a tool. The function is returned unchanged."""
    def wrap(fn: Callable[[dict, ToolContext], "str | ToolResult"]) -> Callable:
        registry.add(ToolSpec(name, description, dict(params or {}), tuple(required), fn,
                              blocking, scheduling, platforms, timeout_s, repeat,
                              once_per_request, declare_behavior))
        return fn
    return wrap


def discover(package: str = "alfred.tools") -> list[str]:
    """Import every module of the package in sorted order. A module that fails is
    logged and skipped. Returns the names of the failed modules."""
    failed: list[str] = []
    pkg = importlib.import_module(package)
    for info in sorted(pkgutil.iter_modules(pkg.__path__), key=lambda i: i.name):
        if info.name.startswith("_"):
            continue
        try:
            importlib.import_module(f"{package}.{info.name}")
        except Exception:
            _log.exception("tool module %s failed to load", info.name)
            failed.append(info.name)
    return failed
