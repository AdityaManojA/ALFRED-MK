"""Focus sessions: one loop timer, drift nudges from frontmost-app callbacks, no polling."""
from __future__ import annotations

import datetime as dt
import math
import re
import threading
import time
from typing import Any, Callable

from alfred import log, paths, store
from alfred.bus import FocusChanged, Toast

DEFAULT_MIN = 25
MAX_MIN = 180
EXTEND_MIN = 10
SNOOZE_S = 300.0            # legacy 15 s was shorter than the nudge gap, so it did nothing
NAG_S, NAG_MIN_S, NAG_MAX_S = 30.0, 10.0, 120.0     # cooldown between nudges
RECHECK_S = 300.0           # loop time stands still while the machine sleeps
IDLE = "No focus session is running."

_log = log.get(__name__)
_SEP = re.compile(r"\s+[-|·—–:]\s+")


def _tab(title: str) -> str:
    """The site part of a window title ('Video - YouTube' -> 'youtube'): page titles change
    inside one tab, their last segment rarely does."""
    return _SEP.split(title.strip())[-1].lower()


def _is_self(app: str) -> bool:
    a = app.lower()
    return "alfred" in a or a.startswith("python")


def _minutes(seconds: float) -> int:
    return max(0, math.ceil(seconds / 60.0 - 1e-9))


def _plural(n: int, word: str) -> str:
    return f"{n} {word}" if n == 1 else f"{n} {word}s"


class FocusSessions:
    """Implements alfred.api.Focus. State file ~/.alfred/focus_state.json keeps the legacy
    shape {active, task, started_at, ends_at, duration_minutes}; finished sessions are added
    to data/focus_ledger.json. Every public method is thread-safe."""

    def __init__(self, *, bus: Any = None, services: Any = None, platform: Any = None,
                 clock: Callable[[], float] = time.time) -> None:
        self._bus, self._services, self._platform, self._clock = bus, services, platform, clock
        self._lock = threading.RLock()
        self._loop: Any = None
        self._handle: Any = None
        self._unsub: Callable[[], None] | None = None
        self._s: dict | None = None
        self._harsh = False
        self._nag_s = NAG_S

    # ---- lifecycle and the one timer -------------------------------------------
    def start(self, loop: Any) -> None:
        """Called at boot: picks up a session that was running when the app last closed."""
        self._loop = loop
        try:
            saved = store.load("focus_state", {})
            ends = float(saved.get("ends_at") or 0)
            paused = max(0.0, float(saved.get("paused_left") or 0))
            with self._lock:
                if saved.get("active") and self._s is None:
                    if paused or ends > self._clock():
                        s = self._begin(str(saved.get("task", "")), paused or ends - self._clock(),
                                        float(saved.get("started_at") or self._clock()))
                        s["paused_left"] = paused or None
                        s["planned_s"] = float(saved.get("duration_minutes") or 0) * 60.0 \
                            or s["planned_s"]
                        self._save(s)
                    else:
                        self._save(None)
        except Exception:
            _log.exception("focus state could not be restored")
        loop.call_soon_threadsafe(self._arm)

    def stop(self) -> None:
        """Shutdown: drops the timer only, so a running session survives a restart."""
        loop, self._loop = self._loop, None
        if loop is not None:
            loop.call_soon_threadsafe(self._disarm)

    def _disarm(self) -> None:
        if self._handle is not None:
            self._handle.cancel()
            self._handle = None

    def _arm(self) -> None:
        self._disarm()
        loop = self._loop
        with self._lock:
            s = self._s
            if loop is None or s is None or s["paused_left"] is not None:
                return
            due = min(s["ends_at"], self._nudge_due(s))
        self._handle = loop.call_at(
            loop.time() + min(max(0.0, due - self._clock()), RECHECK_S), self._tick)

    def _tick(self) -> None:
        self._handle = None
        with self._lock:
            s, now = self._s, self._clock()
            if s is not None and s["paused_left"] is None:
                if now >= s["ends_at"]:
                    self._finish(s, now)
                elif now >= self._nudge_due(s):
                    self._nudge(s, now)
        self._arm()

    def _rearm(self) -> None:
        if self._loop is not None:
            self._loop.call_soon_threadsafe(self._arm)

    # ---- helpers (lock held) -----------------------------------------------------
    def _say(self, text: str, **kw: Any) -> None:
        session = getattr(self._services, "session", None)
        if session is not None:
            session.say(text, **kw)
        elif self._bus is not None:
            self._bus.publish(Toast(text))

    def _front(self) -> tuple[str, str]:
        try:
            app, title = self._platform.frontmost()
            return str(app or ""), str(title or "")
        except Exception:
            return "", ""

    def _left(self, s: dict) -> float:
        left = s["paused_left"]
        return max(0.0, s["ends_at"] - self._clock() if left is None else left)

    def _save(self, s: dict | None) -> None:
        state = {"active": False} if s is None else {
            "active": True, "task": s["label"], "started_at": s["started_at"],
            "ends_at": self._clock() + self._left(s),
            "duration_minutes": round(s["planned_s"] / 60),
            # not in the legacy shape: lets a paused session come back paused after a restart
            **({} if s["paused_left"] is None else {"paused_left": s["paused_left"]})}
        store.change("focus_state", {}, lambda d: (d.clear(), d.update(state)))
        if self._bus is not None:
            self._bus.publish(FocusChanged(False) if s is None else FocusChanged(
                True, s["label"], state["ends_at"], s["paused_left"] is not None))

    def _begin(self, label: str, seconds: float, started_at: float) -> dict:
        self._s = s = {
            "label": label, "planned_s": seconds, "started_at": started_at,
            "ends_at": self._clock() + seconds, "paused_left": None,
            "app": "", "tab": "", "lock_tab": False, "where": "",
            "drifting": False, "drift_since": 0.0, "drift_s": 0.0, "drifts": 0,
            "last_nudge": -1e9, "snooze_until": 0.0, "excused": False}
        if self._unsub is None and self._platform is not None:
            try:
                self._unsub = self._platform.on_frontmost_changed(self._on_front)
            except Exception:           # the timer still works without drift detection
                _log.exception("frontmost changes are not available")
        return s

    def _close(self) -> None:
        self._s = None
        unsub, self._unsub = self._unsub, None
        if unsub is not None:
            unsub()
        self._save(None)

    def _end_drift(self, s: dict, now: float) -> None:
        if s["drifting"]:
            s["drift_s"] += max(0.0, now - s["drift_since"])
            s["drifting"] = False

    def _nudge_due(self, s: dict) -> float:
        if not s["drifting"] or s["excused"]:
            return math.inf
        return max(s["last_nudge"] + self._nag_s, s["snooze_until"])

    def _nudge(self, s: dict, now: float) -> None:
        s["last_nudge"] = now
        left = _plural(_minutes(self._left(s)), "minute")
        if self._harsh:
            text = f"{s['where']} is not {s['label'] or 'the job'}. Back to work, {left} left."
        else:
            text = (f"You have drifted to {s['where']}. {left} of focus"
                    f"{' on ' + s['label'] if s['label'] else ''} remain.")
        self._say(text, key="focus_nudge", ttl_s=self._nag_s)

    def _finish(self, s: dict, now: float) -> None:
        self._end_drift(s, now)
        planned, drifts = int(s["planned_s"]), s["drifts"]
        on_target = max(0, planned - int(s["drift_s"]))
        day = dt.date.fromtimestamp(now).isoformat()

        def edit(d: dict) -> int:
            d["clean_streak"] = 0 if drifts else int(d.get("clean_streak", 0)) + 1
            d["best_clean_streak"] = max(int(d.get("best_clean_streak", 0)), d["clean_streak"])
            for key, add in (("total_sessions", 1), ("total_planned_seconds", planned),
                             ("total_on_target_seconds", on_target),
                             ("total_drift_count", drifts)):
                d[key] = int(d.get(key, 0)) + add
            bucket = d.setdefault("daily_buckets", {}).setdefault(
                day, {"sessions": 0, "on_target_s": 0, "drift_count": 0})
            bucket["sessions"] += 1
            bucket["on_target_s"] += on_target
            bucket["drift_count"] += drifts
            return d["clean_streak"]

        self._close()
        streak = 0
        try:
            streak = store.change_file(paths.data_file("focus_ledger.json"), {}, edit)
        except Exception:
            _log.exception("focus ledger could not be written")
        text = (f"The focus session{' on ' + s['label'] if s['label'] else ''} is over: "
                f"{_plural(round(planned / 60), 'minute')}, {round(on_target / 60)} on target, "
                f"{_plural(drifts, 'drift')}.")
        self._say(text + (f" Clean streak: {streak}." if streak else ""),
                  key="focus_end", ttl_s=600.0)

    def _on_front(self, app: str, title: str) -> None:
        """Platform callback, any thread. An unknown app and Alfred's own window count as
        on target."""
        with self._lock:
            s, now = self._s, self._clock()
            if s is None or s["paused_left"] is not None or not app:
                return
            if _is_self(app):
                on = True
            elif not s["app"]:              # deferred lock: the first real app is the target
                s["app"], on = app, True
                s["tab"] = _tab(title) if s["lock_tab"] else ""
                self._say(f"Focus is locked on {app}.", key="focus_lock", ttl_s=60.0)
            else:
                on = app.lower() == s["app"].lower() and (not s["tab"] or _tab(title) == s["tab"])
            if on:
                self._end_drift(s, now)
                s["excused"] = False
            else:
                s["where"] = app
                if not s["drifting"]:
                    s["drifting"], s["drift_since"] = True, now
                    s["drifts"] += 1
                if now >= self._nudge_due(s):
                    self._nudge(s, now)
        self._rearm()

    # ---- commands (each returns a sentence) --------------------------------------
    def _do(self, fn: Callable[[dict], str]) -> str:
        with self._lock:
            if self._s is None:
                return IDLE
            out = fn(self._s)
        self._rearm()
        return out

    def begin(self, minutes: float = DEFAULT_MIN, label: str = "", *,
              lock_tab: bool = False) -> str:
        minutes = min(max(1, int(minutes)) if minutes and minutes > 0 else DEFAULT_MIN, MAX_MIN)
        label = " ".join(str(label).split())
        with self._lock:
            if self._s is not None:
                return "A focus session is already running. " + self.describe()
            s = self._begin(label, minutes * 60.0, self._clock())
            s["lock_tab"] = lock_tab
            app, title = self._front()
            if app and not _is_self(app):
                s["app"], s["tab"] = app, _tab(title) if lock_tab else ""
            self._save(s)
        self._rearm()
        where = f"Locked on {app}." if s["app"] else "I will lock on the next app you switch to."
        return (f"Focus session started: {_plural(minutes, 'minute')}"
                f"{' on ' + label if label else ''}. {where}")

    def lock(self, *, tab: bool = True) -> str:
        def run(s: dict) -> str:
            app, title = self._front()
            if not app or _is_self(app):
                return "Switch to the window you want to stay in and ask again."
            self._end_drift(s, self._clock())
            s["app"], s["lock_tab"], s["tab"] = app, tab, _tab(title) if tab else ""
            return f"Locked on {app}{', this tab' if tab else ''}."
        return self._do(run)

    def pause(self) -> str:
        def run(s: dict) -> str:
            if s["paused_left"] is None:
                self._end_drift(s, self._clock())
                s["paused_left"] = self._left(s)
                self._save(s)
            return f"Focus paused with {_plural(_minutes(s['paused_left']), 'minute')} left."
        return self._do(run)

    def resume(self) -> str:
        def run(s: dict) -> str:
            if s["paused_left"] is not None:
                s["ends_at"], s["paused_left"] = self._clock() + s["paused_left"], None
                self._save(s)
                self._on_front(*self._front())      # app switches were not followed while paused
            return f"Focus resumed. {_plural(_minutes(self._left(s)), 'minute')} left."
        return self._do(run)

    def extend(self, minutes: float = EXTEND_MIN) -> str:
        def run(s: dict) -> str:
            add = min((int(minutes) if minutes and minutes > 0 else EXTEND_MIN) * 60.0,
                      max(0.0, MAX_MIN * 60.0 - self._left(s)))
            s["planned_s"] += add
            s["ends_at" if s["paused_left"] is None else "paused_left"] += add
            self._save(s)
            return (f"Added {_plural(round(add / 60), 'minute')}. "
                    f"{_plural(_minutes(self._left(s)), 'minute')} left.")
        return self._do(run)

    def end(self) -> str:
        """Ends the session early. An abandoned session is not written to the ledger."""
        def run(s: dict) -> str:
            left = _minutes(self._left(s))
            self._close()
            return f"Focus session stopped with {_plural(left, 'minute')} left."
        return self._do(run)

    def snooze(self, seconds: float = SNOOZE_S) -> str:
        seconds = float(seconds) if seconds and seconds > 0 else SNOOZE_S

        def run(s: dict) -> str:
            s["snooze_until"] = self._clock() + seconds
            return (f"No nudges for {_plural(round(seconds / 60), 'minute')}." if seconds >= 60
                    else f"No nudges for {seconds:.0f} seconds.")
        return self._do(run)

    def excuse(self, reason: str = "") -> str:
        def run(s: dict) -> str:
            s["excused"] = True             # cleared when the user is back on target
            return "Noted. No nudges until you are back" + (f" from {reason}." if reason else ".")
        return self._do(run)

    def set_tone(self, harsh: bool) -> str:
        self._harsh = bool(harsh)
        return "Nudges will be blunt." if harsh else "Nudges will be gentle."

    def set_nag(self, seconds: float) -> str:
        self._nag_s = min(max(float(seconds or NAG_S), NAG_MIN_S), NAG_MAX_S)
        self._rearm()
        return f"I will nudge at most every {self._nag_s:.0f} seconds."

    # ---- queries -----------------------------------------------------------------
    def status(self) -> dict:
        with self._lock:
            s = self._s
            if s is None:
                return {"active": False, "label": "", "minutes_left": 0, "paused": False}
            return {"active": True, "label": s["label"], "minutes_left": _minutes(self._left(s)),
                    "paused": s["paused_left"] is not None, "drifting": s["drifting"],
                    "drifts": s["drifts"]}

    def describe(self) -> str:
        st = self.status()
        if not st["active"]:
            return IDLE
        return (f"{_plural(st['minutes_left'], 'minute')} left"
                f"{' on ' + st['label'] if st['label'] else ''}"
                f"{', paused' if st['paused'] else ''}. {_plural(st['drifts'], 'drift')} so far.")
