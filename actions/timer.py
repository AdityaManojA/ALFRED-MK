"""Named countdown timers and a stopwatch. Reminders at a clock time are schedule_task's job."""
from __future__ import annotations

import threading
import time

# shortcut: timers live in memory and end with the app; move to core/scheduler if they must survive a restart.
_timers: dict[str, tuple[threading.Timer, float]] = {}
_watch: list[float] = []          # [start] while the stopwatch runs
_lock = threading.Lock()


def spoken(seconds: float) -> str:
    s = max(0, round(seconds))
    parts = [(s // 3600, "hour"), (s % 3600 // 60, "minute"), (s % 60, "second")]
    return " ".join(f"{n} {unit}{'' if n == 1 else 's'}" for n, unit in parts if n) or "0 seconds"


def timer(parameters: dict, player=None) -> str:
    p = parameters or {}
    action = str(p.get("action") or "start").lower()
    label = str(p.get("label") or "").strip().lower()

    if action == "start":
        try:
            seconds = float(p.get("seconds") or 0)
        except (TypeError, ValueError):
            seconds = 0
        if not 1 <= seconds <= 86400:
            return "A timer needs a length between one second and 24 hours."

        with _lock:
            key = label or "timer"
            n = 2
            while key in _timers:
                key, n = f"{label or 'timer'} {n}", n + 1

            def ring():
                with _lock:
                    if _timers.get(key, (None,))[0] is not t:
                        return
                    del _timers[key]
                if player:
                    player.show_toast(f"Time's up: {key}")
                    player.announce(f"The {key} timer is finished." if label else "The timer is finished.")

            t = threading.Timer(seconds, ring)
            t.daemon = True
            _timers[key] = (t, time.monotonic() + seconds)
            t.start()
        return f"Started '{key}' for {spoken(seconds)}."

    if action == "cancel":
        every = label == "all" or str(p.get("all", "")).lower() == "true"
        label = "" if label == "all" else label
        with _lock:
            keys = [k for k in _timers if not label or label in k]
            if not keys:
                return "No such timer is running."
            if len(keys) > 1 and label not in keys and not every:
                return f"Several are running: {', '.join(keys)}. Which one?"
            for k in ([label] if label in keys else keys):
                _timers.pop(k)[0].cancel()
        return "Cancelled."

    if action == "status":
        now = time.monotonic()
        with _lock:
            lines = [f"{k}: {spoken(end - now)} left" for k, (_, end) in _timers.items()]
            if _watch:
                lines.append(f"stopwatch: {spoken(now - _watch[0])}")
        return "; ".join(lines) or "No timers are running."

    if action == "stopwatch_start":
        with _lock:
            _watch[:] = [time.monotonic()]
        return "Stopwatch started."
    if action == "stopwatch_stop":
        with _lock:
            if not _watch:
                return "The stopwatch is not running."
            return f"Stopped at {spoken(time.monotonic() - _watch.pop())}."
    return "Unknown action. Use start, cancel, status, stopwatch_start or stopwatch_stop."


TOOL = {
    "name": "timer",
    "description": (
        "Countdown timers (several at once, each with a label) and a stopwatch. Use for 'set a timer for "
        "ten minutes', 'pasta timer', 'how long is left'. Use schedule_task for reminders with a message "
        "or a clock time."
    ),
    "parameters": {"type": "OBJECT", "properties": {
        "action": {"type": "STRING", "description": "start | cancel | status | stopwatch_start | stopwatch_stop"},
        "seconds": {"type": "NUMBER", "description": "Length in seconds, for start."},
        "label": {"type": "STRING", "description": "Short name such as 'pasta'."},
        "all": {"type": "BOOLEAN", "description": "With cancel: cancel every timer."},
    }, "required": ["action"]},
    "handler": timer,
}
