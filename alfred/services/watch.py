"""The one watch service: daily news topics and screen watches. One loop timer, no tick."""
from __future__ import annotations

import datetime as dt
import hashlib
import math
import re
import threading
import time
from typing import Any, Callable

from alfred import AlfredError, log
from alfred.bus import Toast, WatchChanged

FIRST_TOPIC_S = 300.0       # first topic round after start
TOPIC_EVERY_S = 1800.0
USER_QUIET_S = 45.0         # no topic round this soon after the user spoke
MAX_SCREEN = 3
MIN_INTERVAL_S = 30.0
MAX_INTERVAL_S = 3600.0
DEFAULT_INTERVAL_S = 60.0
MAX_FAILURES = 3            # failed checks in a row before a screen watch is given up

_log = log.get(__name__)
# legacy ran model-supplied shell commands as a watch target ("run '<cmd>'", "command
# <cmd>"); those are refused. Nothing here ever runs one: the refusal only keeps the reply honest.
_SHELL = re.compile(r"^\s*((run|execute)\s+((the|a)\s+)?((shell\s+)?command\b|['\"`])"
                    r"|(shell\s+)?command\b(?!\s+(prompt|line|palette|centre|center)\b))", re.I)
_CHECK = (
    "You are checking a screenshot for a watch the user asked for.\n"
    "Goal: {goal}\n{context}\n"
    'Answer with JSON only: {{"state": "waiting" | "reached" | "failed", "note": "one short '
    'sentence saying what the screen shows"}}. Use "reached" only when the screenshot clearly '
    'shows the goal has happened, "failed" only when it clearly shows it can no longer happen '
    "(an error, a crash, a cancelled job), otherwise \"waiting\"."
)


def slug(topic: str) -> str:
    """Legacy key of a topic: lower-case, non-alphanumerics to '_', 40 characters."""
    return re.sub(r"[^a-z0-9]+", "_", topic.lower().strip())[:40].strip("_")


def _hash(title: str) -> str:
    return hashlib.md5(title.encode("utf-8", errors="ignore")).hexdigest()[:12]


def _key(text: str) -> str:
    """slug(), or a hash for text with no ASCII letters or digits (Hindi, Japanese, ...)."""
    return slug(text) or (f"t_{_hash(text.lower())}" if text.strip() else "")


class Watcher:
    """Implements alfred.api.Watch. Topic data lives in the memory file under 'monitors'
    ({slug: {topic, added, last_check, last_hash}}); screen watches live in memory only."""

    def __init__(self, *, bus: Any = None, services: Any = None,
                 clock: Callable[[], float] = time.time) -> None:
        self._bus, self._services, self._clock = bus, services, clock
        self._lock = threading.RLock()
        self._loop: Any = None
        self._handle: Any = None
        self._topics_due: float | None = None
        self._screens: list[dict] = []      # {"goal", "interval", "due" (None in flight), "fails"}

    # ---- lifecycle and the one timer -------------------------------------------
    def start(self, loop: Any) -> None:
        self._loop = loop
        self._topics_due = self._clock() + FIRST_TOPIC_S
        loop.call_soon_threadsafe(self._arm)

    def stop(self) -> None:
        loop, self._loop, self._topics_due = self._loop, None, None
        if loop is not None:
            loop.call_soon_threadsafe(self._disarm)

    def _disarm(self) -> None:
        if self._handle is not None:
            self._handle.cancel()
            self._handle = None

    def _arm(self) -> None:
        self._disarm()
        loop = self._loop
        if loop is None:
            return
        with self._lock:
            dues = [w["due"] for w in self._screens if w["due"] is not None]
            if self._topics_due is not None:
                dues.append(self._topics_due)
        if dues:
            self._handle = loop.call_at(loop.time() + max(0.0, min(dues) - self._clock()),
                                        self._fire)

    def _fire(self) -> None:
        self._handle = None
        loop, now, topics = self._loop, self._clock(), False
        if loop is None:
            return
        with self._lock:
            if self._topics_due is not None and self._topics_due <= now:
                self._topics_due = now + TOPIC_EVERY_S
                topics = self._quiet()
            due = [w for w in self._screens if w["due"] is not None and w["due"] <= now]
            for w in due:
                w["due"] = None
        for w in due:
            loop.run_in_executor(None, self._guarded, self._check_screen, w)
        if topics:
            loop.run_in_executor(None, self._guarded, self.check_topics)
        self._arm()

    def _guarded(self, fn: Callable[..., Any], *args: Any) -> None:
        try:
            fn(*args)
        except Exception:           # an executor future nobody awaits would hide it
            _log.exception("watch check failed")
            if log.strict():
                raise

    def _quiet(self) -> bool:
        session = getattr(self._services, "session", None)
        return (session is not None and not session.is_busy()
                and session.seconds_since_user() >= USER_QUIET_S)

    def _say(self, text: str, **kw: Any) -> None:
        session = getattr(self._services, "session", None)
        if session is not None:
            session.say(text, **kw)
        elif self._bus is not None:
            self._bus.publish(Toast(text))

    def _changed(self) -> None:
        with self._lock:
            goals = [w["goal"] for w in self._screens]
        if self._bus is not None:
            self._bus.publish(WatchChanged(len(goals), "; ".join(goals)))
        if self._loop is not None:
            self._loop.call_soon_threadsafe(self._arm)

    # ---- news topics -------------------------------------------------------------
    def _monitors(self) -> dict:
        return self._services.need("memory").section("monitors", {})

    def topics(self) -> list[str]:
        return [str(m.get("topic", key)) if isinstance(m, dict) else key
                for key, m in self._monitors().items()]

    def add_topic(self, topic: str) -> str:
        topic = " ".join(str(topic).split())
        key = _key(topic)
        if not key:
            raise AlfredError("Which topic should I monitor?")
        with self._lock:
            monitors = self._monitors()
            if isinstance(monitors.get(key), dict):
                return f"Already monitoring {monitors[key].get('topic', topic)}."
            monitors[key] = {"topic": topic, "last_check": "", "last_hash": "",
                             "added": dt.date.fromtimestamp(self._clock()).isoformat()}
            self._services.memory.set_section("monitors", monitors)
        return f"Now monitoring {topic}. I check once a day and speak up when the news changes."

    def remove_topic(self, topic: str) -> str:
        want = " ".join(str(topic).lower().split())
        if not want:
            raise AlfredError("Which topic should I stop monitoring?")
        with self._lock:
            monitors = self._monitors()
            key = _key(want) if _key(want) in monitors else next(
                (k for k, m in monitors.items()
                 if isinstance(m, dict) and want in str(m.get("topic", "")).lower()), "")
            if not key:
                return f"I am not monitoring {topic}."
            gone = monitors.pop(key)
            self._services.memory.set_section("monitors", monitors)
        return f"Stopped monitoring {gone.get('topic', key) if isinstance(gone, dict) else key}."

    def check_topics(self) -> list[str]:
        """Blocking. Checks every topic not yet checked today, speaks and returns the alerts.
        A failed search leaves the topic for the next round; a first check never alerts."""
        memory = getattr(self._services, "memory", None)
        search = getattr(self._services, "search", None)
        if memory is None or search is None:
            return []
        today = dt.date.fromtimestamp(self._clock()).isoformat()
        found: dict[str, list] = {}
        for key, m in memory.section("monitors", {}).items():
            if isinstance(m, dict) and m.get("last_check") != today:
                try:
                    found[key] = search.news(str(m.get("topic", key)), 5) or []
                except Exception as e:
                    _log.warning("news check for %s failed: %s", key, e)
        alerts: list[str] = []
        with self._lock:                    # re-read: a topic may have been added or removed
            monitors = memory.section("monitors", {})
            for key, items in found.items():
                m = monitors.get(key)
                if not isinstance(m, dict):
                    continue
                m["last_check"] = today
                top = items[0] if items and isinstance(items[0], dict) else {}
                title = str(top.get("title", "")).strip()
                if not title:
                    continue
                old, m["last_hash"] = m.get("last_hash", ""), _hash(title)
                if old and old != m["last_hash"]:
                    source = str(top.get("source", "")).strip()
                    text = f"News on {m.get('topic', key)}: {title}" + (
                        f" ({source})." if source else ".")
                    alerts.append(text)
                    self._say(text, key=f"monitor_{key}", ttl_s=3600.0)
            if found:
                memory.set_section("monitors", monitors)
        return alerts

    # ---- screen watches ----------------------------------------------------------
    def watch_screen(self, goal: str, interval_s: float = DEFAULT_INTERVAL_S) -> str:
        goal = " ".join(str(goal).split())
        if not goal:
            raise AlfredError("What should I keep an eye on?")
        if _SHELL.search(goal):
            raise AlfredError("I do not run commands as a watch. Tell me what to look for "
                              "on the screen.")
        interval = float(interval_s or DEFAULT_INTERVAL_S)
        interval = min(max(interval if math.isfinite(interval) else DEFAULT_INTERVAL_S,
                           MIN_INTERVAL_S), MAX_INTERVAL_S)
        with self._lock:
            if any(w["goal"].lower() == goal.lower() for w in self._screens):
                return f"I am already watching for: {goal}."
            if len(self._screens) >= MAX_SCREEN:
                raise AlfredError(f"I can keep {MAX_SCREEN} screen watches at most. "
                                  "Stop one first.")
            self._screens.append({"goal": goal, "interval": interval, "fails": 0,
                                  "due": self._clock() + interval})
        self._changed()
        return f"Watching the screen for: {goal}. I look every {interval:.0f} seconds."

    def stop_screen(self, name: str = "") -> int:
        """Stops the watches whose description contains name; all of them for ''."""
        want = " ".join(str(name).lower().split())
        with self._lock:
            keep = [w for w in self._screens if want and want not in w["goal"].lower()]
            gone = len(self._screens) - len(keep)
            self._screens = keep
        if gone:
            self._changed()
        return gone

    def stop_all(self) -> int:
        return self.stop_screen("")

    def pace(self, factor: float) -> str:
        """quieter = pace(2), louder = pace(0.5): scales how often the screen is checked."""
        with self._lock:
            if not self._screens:
                return "No screen watch is running."
            now = self._clock()
            for w in self._screens:
                w["interval"] = min(max(w["interval"] * factor, MIN_INTERVAL_S), MAX_INTERVAL_S)
                if w["due"] is not None:
                    w["due"] = min(w["due"], now + w["interval"]) if factor < 1 else \
                        now + w["interval"]
            fastest = min(w["interval"] for w in self._screens)
        self._changed()
        return f"I now look at the screen every {fastest:.0f} seconds."

    def summary(self) -> str:
        with self._lock:
            screens = [f"{w['goal']} (every {w['interval']:.0f} seconds)" for w in self._screens]
        try:
            topics = self.topics()
        except AlfredError:
            topics = []
        parts = ([f"Watching the screen for: {'; '.join(screens)}."] if screens else []) + \
                ([f"Monitoring news on: {', '.join(topics)}."] if topics else [])
        return " ".join(parts) or "Nothing is being watched."

    def _check_screen(self, w: dict) -> None:
        """Blocking: one capture and one model verdict for one watch."""
        state, note = "", ""
        try:
            shot = self._services.need("vision").screen()
            verdict = self._services.need("llm").json(
                _CHECK.format(goal=w["goal"], context=shot.context),
                parts=[(shot.jpeg, "image/jpeg")])
            if isinstance(verdict, dict):
                state = str(verdict.get("state", "")).lower() or "waiting"
                note = str(verdict.get("note", "")).strip()
            else:
                note = "The check gave no answer."
        except AlfredError as e:
            note = str(e)
        except Exception:               # a watch must never be left waiting on a dead check
            _log.exception("screen check failed")
            note = "The check failed."
        with self._lock:
            if not any(x is w for x in self._screens):
                return                      # stopped while the check ran
            w["fails"] = 0 if state else w["fails"] + 1
            done = state in ("reached", "failed") or w["fails"] >= MAX_FAILURES
            if done:
                self._screens = [x for x in self._screens if x is not w]
            else:
                w["due"] = self._clock() + w["interval"]
        if done and state:
            self._say(f"Goal: {w['goal']}. Status: {state}. {note} This watch has ended.",
                      tag="SCREEN MONITOR CHECK", key=f"watch_{_key(w['goal'])}", ttl_s=600.0)
        elif done:
            self._say(f"I stopped watching for {w['goal']}: I could not check the screen. {note}",
                      key=f"watch_{_key(w['goal'])}", ttl_s=600.0)
        self._changed()
