"""Unprompted speech: check-ins, the morning brief trigger and system alerts.

Each behaviour is off unless its config flag is on, and a disabled one arms no timer.
"""
from __future__ import annotations

import datetime as dt
from typing import Any, Callable

from alfred import log, store
from alfred.bus import ConfigChanged, StateChanged
from alfred.tunables import Tunables

LIMITS = {"cpu": 90.0, "ram": 90.0, "temp": 85.0}
CPU_STREAK = 3          # consecutive hot samples before a CPU alert: one spike is not news
ALERT_QUIET_S = 10.0    # no alert right after the user spoke
_FOCUS = (
    "Ask how one of their current projects or goals is going, or offer a tip for it.",
    "Mind the time of day and their wellbeing: a break, water, sleep, something timely.",
    "Offer something interesting or useful based on what you know about them.",
)
_log = log.get("services.proactive")


def sample() -> dict[str, float]:
    """One reading without waiting: CPU and RAM percent, and temperature where known."""
    import psutil
    out = {"cpu": float(psutil.cpu_percent(interval=None)),
           "ram": float(psutil.virtual_memory().percent)}
    try:
        temps = getattr(psutil, "sensors_temperatures", dict)() or {}
    except Exception:
        temps = {}
    hottest = [e.current for entries in temps.values() for e in entries if e.current]
    if hottest:
        out["temp"] = float(max(hottest))
    return out


class Proactive:
    def __init__(self, *, config: Any, session: Any, bus: Any = None,
                 tunables: Tunables | None = None,
                 now: Callable[[], dt.datetime] = dt.datetime.now,
                 sampler: Callable[[], dict[str, float]] = sample) -> None:
        self._config, self._session, self._bus = config, session, bus
        self._t = tunables or Tunables()
        self._now, self._sampler = now, sampler
        self._loop: Any = None
        self._timers: dict[str, Any] = {}
        self._unsubs: list[Callable[[], None]] = []
        self._last_checkin: float | None = None
        self._rotation = 0
        self._last_alert: dict[str, float] = {}
        self._cpu_hot = 0
        self._brief_day = ""

    @property
    def sample_s(self) -> float:
        # the 60 s sampling period, tied to the cooldown so Tunables.fast() scales it too
        return self._t.alert_cooldown_s / 5

    def start(self, loop: Any) -> None:
        self._loop = loop
        if self._bus is not None:
            post = loop.call_soon_threadsafe
            self._unsubs = [
                self._bus.subscribe(ConfigChanged, lambda e: self._refresh(), post=post),
                self._bus.subscribe(StateChanged, self._on_state, post=post)]
        loop.call_soon_threadsafe(self._refresh)

    def stop(self) -> None:
        for unsub in self._unsubs:
            unsub()
        self._unsubs = []
        loop, self._loop = self._loop, None
        if loop is not None:
            loop.call_soon_threadsafe(self._cancel, "checkin")
            loop.call_soon_threadsafe(self._cancel, "alerts")

    # ---- timers (loop thread) ---------------------------------------------------
    def _cancel(self, name: str) -> None:
        handle = self._timers.pop(name, None)
        if handle is not None:
            handle.cancel()

    def _arm(self, name: str, delay: float, fn: Callable[[], None]) -> None:
        self._cancel(name)
        if self._loop is not None:
            self._timers[name] = self._loop.call_at(self._loop.time() + delay, fn)

    def _refresh(self) -> None:
        """Arm what is enabled and not armed; cancel what was switched off."""
        if not self._config.flag("proactive_checkins"):
            self._cancel("checkin")
        elif "checkin" not in self._timers and self._session.is_awake():
            self._arm("checkin", self._checkin_wait() or self.sample_s, self._checkin)
        if not self._config.flag("system_alerts"):
            self._cancel("alerts")
            self._cpu_hot = 0
        elif "alerts" not in self._timers and self._session.is_awake():
            self._arm("alerts", self.sample_s, self._alerts)

    def _on_state(self, event: StateChanged) -> None:
        if event.state == "idle":
            self._morning_brief()
        self._refresh()

    def _may_speak(self, quiet_s: float) -> bool:
        s = self._session
        return (s.is_awake() and not s.is_busy() and s.state() not in ("speaking", "offline")
                and s.seconds_since_user() >= quiet_s)

    def _send(self, text: str, **kw: Any) -> bool:
        try:
            self._session.say(text, needs_awake=True, **kw)
            return True
        except Exception:
            _log.exception("proactive prompt failed")
            return False

    # ---- check-ins ----------------------------------------------------------------
    def _checkin_wait(self) -> float:
        """Seconds until a check-in is allowed by the silence window and the cooldown."""
        wait = self._t.checkin_silence_s - self._session.seconds_since_user()
        if self._last_checkin is not None and self._loop is not None:
            wait = max(wait, self._last_checkin + self._t.checkin_cooldown_s - self._loop.time())
        return max(0.0, wait)

    def _checkin(self) -> None:
        self._timers.pop("checkin", None)
        if not self._config.flag("proactive_checkins") or not self._session.is_awake():
            return                       # _refresh re-arms on the next wake or config change
        wait = self._checkin_wait()
        if wait <= 0 and self._may_speak(self._t.checkin_silence_s):
            if self._send(self._checkin_text(), tag="PROACTIVE_CHECK", key="checkin"):
                self._last_checkin = self._loop.time()   # only a sent one costs the cooldown
                self._rotation += 1
            wait = self._checkin_wait()
        self._arm("checkin", wait or self.sample_s, self._checkin)

    def _checkin_text(self) -> str:
        now = self._now()
        period = next(name for end, name in ((6, "late night"), (12, "morning"), (18, "afternoon"),
                                             (23, "evening"), (24, "late night")) if now.hour < end)
        return (f"The user has been quiet for a while. It is {now:%A %H:%M} ({period}). "
                f"{_FOCUS[self._rotation % len(_FOCUS)]} Use the language they speak, one or "
                "two sentences, no tools. Say nothing if nothing is worth saying.")

    # ---- morning brief ------------------------------------------------------------
    def _morning_brief(self) -> None:
        if not self._config.flag("morning_brief_enabled") or not self._session.is_awake():
            return
        today = self._now().date().isoformat()
        if self._brief_day == today:     # asked on every idle: read the file once a day only
            return
        if store.load("proactive", {}).get("brief_date") == today:
            self._brief_day = today
            return
        if self._send(f"This is the first wake of the day; it is {self._now():%H:%M}. Greet the "
                      "user, call daily_brief once and tell them the result in a few short "
                      "sentences.", tag="STARTUP_BRIEFING", key="morning_brief",
                      tools_allowed=True, ttl_s=600):
            self._brief_day = today
            store.change("proactive", {}, lambda d: d.update(brief_date=today))

    # ---- system alerts --------------------------------------------------------------
    def _alerts(self) -> None:
        self._timers.pop("alerts", None)
        if not self._config.flag("system_alerts") or not self._session.is_awake():
            self._cpu_hot = 0
            return                       # _refresh re-arms on the next wake or config change
        try:
            self._check(self._sampler())
        except Exception:
            _log.exception("system sample failed")
        self._arm("alerts", self.sample_s, self._alerts)

    def _check(self, reading: dict[str, float]) -> None:
        self._cpu_hot = self._cpu_hot + 1 if reading.get("cpu", 0.0) >= LIMITS["cpu"] else 0
        hot = [k for k in ("cpu", "ram", "temp") if reading.get(k, 0.0) >= LIMITS[k]
               and (k != "cpu" or self._cpu_hot >= CPU_STREAK)]
        now = self._loop.time()
        due = [k for k in hot
               if now - self._last_alert.get(k, -1e12) >= self._t.alert_cooldown_s]
        if not due or not self._may_speak(ALERT_QUIET_S):
            return
        names = {"cpu": "Processor load is at {:.0f} percent", "ram": "Memory use is at "
                 "{:.0f} percent", "temp": "The processor is at {:.0f} degrees"}
        text = ". ".join(names[k].format(reading[k]) for k in due) + "."
        if self._send(text, tag="SYSTEM_ALERT", key="system_alert"):
            for k in due:
                self._last_alert[k] = now
