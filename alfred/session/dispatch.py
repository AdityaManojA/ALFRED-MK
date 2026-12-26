"""Dispatcher: runs tool calls and cuts tool-call loops (rules D1-D8 in CONTRACTS.md)."""
from __future__ import annotations

import json
import threading
import time
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any, Callable

from alfred import log as _log

if TYPE_CHECKING:
    from alfred.api import ToolCall
    from alfred.tools import ToolContext, ToolResult
    from alfred.tunables import Tunables

log = _log.get(__name__)

NO_TOOL = "[ALREADY_DONE] No tool is needed for this. Just say it to the user."
TOO_MANY = ("[ALREADY_DONE] Too many tool calls for one request. "
            "Answer the user with what you have.")


@dataclass(frozen=True)
class ToolReply:
    text: str
    scheduling: str | None
    result: "ToolResult | None"
    executed: bool


def _norm(v: Any) -> Any:
    if isinstance(v, str):
        return v.strip().lower()
    if isinstance(v, dict):
        return {str(k): _norm(x) for k, x in v.items() if x is not None}
    if isinstance(v, (list, tuple)):
        return [_norm(x) for x in v]
    return v


class Dispatcher:
    def __init__(self, registry: Any, make_ctx: "Callable[[], ToolContext]", t: "Tunables",
                 *, clock: Callable[[], float] | None = None,
                 on_late_result: "Callable[[str, str], None] | None" = None) -> None:
        self._registry = registry
        self._make_ctx = make_ctx
        self._t = t
        self._clock = clock or time.monotonic
        self._on_late = on_late_result
        self._lock = threading.Lock()
        self._epoch: int | None = None
        self._ledger: dict[str, list] = {}      # key -> [times run, last result text]
        self._count = 0                         # executed calls this epoch
        self._streak = 0
        self._live: dict[str, "ToolContext"] = {}
        self._precancelled: set[str] = set()    # cancelled while still queued in the pool

    def run(self, call: "ToolCall", *, epoch: int, tools_allowed: bool = True) -> ToolReply:
        """Blocking; the session calls it in the tool pool. Never raises."""
        try:
            return self._run(call, epoch, tools_allowed)
        except Exception as e:
            log.exception("dispatch of %s failed", call.name)
            return self._skip(f"Tool '{call.name}' failed: {e}", None)

    def cancel(self, call_id: str) -> None:
        with self._lock:
            ctx = self._live.get(call_id)
            if ctx is None:                     # not started yet: it must never start
                if len(self._precancelled) > 256:
                    self._precancelled.clear()
                self._precancelled.add(call_id)
        if ctx is not None:
            ctx.cancel.set()

    def suppressed_streak(self) -> int:
        return self._streak

    def reset_streak(self) -> None:
        with self._lock:
            self._streak = 0

    def _skip(self, text: str, scheduling: str | None) -> ToolReply:
        with self._lock:
            self._streak += 1                                               # D8
        return ToolReply(text, scheduling, None, False)

    def _run(self, call: "ToolCall", epoch: int, tools_allowed: bool) -> ToolReply:
        name = call.name
        spec = self._registry.get(name)
        if spec is None:                                                    # D1
            return self._skip(f"Unknown tool: {name}", None)
        if not tools_allowed:                                               # D2
            return self._skip(NO_TOOL, "SILENT")
        key = name if spec.once_per_request else name + json.dumps(
            _norm(call.args if isinstance(call.args, dict) else {}), sort_keys=True, default=str)
        with self._lock:
            if call.id in self._precancelled:   # the session never answers a cancelled call
                self._precancelled.discard(call.id)
                return ToolReply("Cancelled.", "SILENT", None, False)
            if epoch != self._epoch:                                        # D3
                self._epoch, self._ledger, self._count = epoch, {}, 0
            entry = self._ledger.get(key)
            if self._count >= self._t.calls_per_epoch:                      # D4
                refusal: tuple[str, str | None] | None = (TOO_MANY, None)
            elif entry is not None and entry[0] >= max(spec.repeat, 1):     # D5
                refusal = (f"[ALREADY_DONE] {name} already ran for this request. "
                           f"Result: {entry[1][:300]}", "SILENT")
            else:
                refusal = None
                if entry is None:
                    entry = self._ledger[key] = [0, "It is still running."]
                entry[0] += 1
                self._count += 1
                self._streak = 0                                            # D8
        if refusal is not None:
            log.info("suppressed %s (epoch %s): %s", name, epoch, refusal[0][:60])
            return self._skip(*refusal)

        from alfred.tools import ToolResult
        try:
            ctx = self._make_ctx()
        except Exception as e:
            entry[1] = f"Tool '{name}' failed: {e}"     # what a repeat is told, not "still running"
            raise
        box: list[ToolResult] = []
        gave_up: list[bool] = []
        done = threading.Event()
        started = self._clock()
        with self._lock:
            self._live[call.id] = ctx

        def work() -> None:
            try:
                res = self._registry.call(name, call.args, ctx, cap=self._t.result_cap_chars)
            except BaseException as e:      # registry.call never raises; belt and braces
                res = ToolResult(f"Tool '{name}' failed: {e}")
            with self._lock:
                entry[1] = res.text
                self._live.pop(call.id, None)
                box.append(res)
                late = bool(gave_up)
            done.set()
            log.debug("tool %s took %.2f s", name, self._clock() - started)
            if late and self._on_late is not None and not ctx.cancel.is_set():
                try:
                    self._on_late(name, res.text)
                except Exception:
                    log.exception("late result of %s was not delivered", name)

        threading.Thread(target=work, name=f"tool-{name}", daemon=True).start()     # D6
        done.wait(spec.timeout_s)
        with self._lock:
            if not box:
                gave_up.append(True)
                return ToolReply(f"Still working on {name}. I will tell you when it is done.",
                                 spec.scheduling, None, True)
        res = box[0]
        return ToolReply(res.text, "SILENT" if res.silent else spec.scheduling, res, True)  # D7
