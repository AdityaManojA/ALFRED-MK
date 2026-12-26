"""Reminders ledger: one JSON file, one armed loop timer, no tick."""
from __future__ import annotations

import datetime as dt
import json
import threading
import uuid
from pathlib import Path
from typing import Any, Callable

from alfred import AlfredError, log, paths, store
from alfred.bus import RemindersChanged

GRACE_S = 3600.0     # a task missed by more than this is marked missed, not spoken
RECHECK_S = 300.0    # loop time stands still while the machine sleeps: re-read the wall clock
_log = log.get("services.scheduler")


def _due(task: dict) -> dt.datetime | None:
    try:
        return dt.datetime.fromisoformat(task["trigger_time"])
    except (KeyError, TypeError, ValueError):
        return None


def _message(task: dict) -> str:
    payload = task.get("payload")
    return str(payload.get("message") or "") if isinstance(payload, dict) else str(payload or "")


class TaskScheduler:
    """Implements alfred.api.Scheduler. add/cancel/tasks are safe from any thread;
    firing happens on the loop given to start()."""

    def __init__(self, *, session: Any = None, platform: Any = None, bus: Any = None,
                 confirm: Any = None, now: Callable[[], dt.datetime] = dt.datetime.now,
                 path: Path | None = None) -> None:
        self._session, self._platform, self._bus, self._confirm = session, platform, bus, confirm
        self._now = now
        self._path = path
        self._loop: Any = None
        self._handle: Any = None
        self._published: tuple[int, str] | None = None
        self._lock = threading.Lock()

    @property
    def path(self) -> Path:
        return self._path or paths.data_file("schedule.json")

    # ---- Scheduler protocol -------------------------------------------------
    def add(self, name: str, when: dt.datetime, *, recurrence: str = "once",
            action_type: str = "speak", payload: Any = "") -> dict:
        """payload: the message, or for a macro a JSON object (text or dict) with
        target_app, target_tab, paste_text, hit_run."""
        if recurrence not in ("once", "daily"):
            raise AlfredError("A task repeats once or daily.")
        if action_type not in ("speak", "reminder", "macro"):
            raise AlfredError(f"Unknown task type '{action_type}'.")
        if isinstance(payload, str):
            if action_type == "macro":
                try:
                    payload = json.loads(payload)
                except ValueError:
                    payload = None
            else:
                payload = {"message": payload}
        if not isinstance(payload, dict):
            raise AlfredError("That task has no usable details.")
        if when.tzinfo is not None:       # the ledger holds local wall-clock times
            when = when.astimezone().replace(tzinfo=None)
        task = {"id": uuid.uuid4().hex, "name": str(name or "task"),
                "trigger_time": when.isoformat(), "recurrence": recurrence,
                "action_type": action_type, "payload": payload, "status": "pending",
                "warned": False, "acknowledged": False}
        self._edit(lambda tasks: tasks.append(task))
        self._changed()
        return dict(task)

    def cancel(self, id_or_name: str) -> int:
        want = str(id_or_name or "").strip().lower()
        if not want:
            return 0

        def edit(tasks: list) -> int:
            hits = [t for t in tasks if t.get("status") == "pending" and (
                t.get("id") == want or want in str(t.get("name", "")).lower()
                or want in _message(t).lower())]
            for t in hits:
                t["status"] = "cancelled"
            return len(hits)
        count = self._edit(edit)
        if count:
            self._changed()
        return count

    def tasks(self, *, active_only: bool = True) -> list[dict]:
        found = [t for t in store.load_file(self.path, []) if isinstance(t, dict)
                 and (not active_only or t.get("status") == "pending")]
        return sorted(found, key=lambda t: str(t.get("trigger_time", "")))

    def due_on(self, day: dt.date) -> list[dict]:
        out = []
        for t in self.tasks():
            due = _due(t)
            if due and (due.date() == day or (t.get("recurrence") == "daily" and due.date() < day)):
                out.append(t)
        return out

    # ---- loop side ------------------------------------------------------------
    def start(self, loop: Any) -> None:
        """Fires what came due while the app was closed, then arms the next task."""
        self._loop = loop
        loop.call_soon_threadsafe(self._fire)

    def stop(self) -> None:
        loop, self._loop = self._loop, None
        if loop is not None:
            loop.call_soon_threadsafe(self._disarm)

    def _edit(self, edit: Callable[[list], Any]) -> Any:
        return store.change_file(self.path, [], edit)

    def _changed(self) -> None:
        loop = self._loop
        if loop is not None:
            loop.call_soon_threadsafe(self._arm)
        else:
            self._publish()

    def _disarm(self) -> None:
        if self._handle is not None:
            self._handle.cancel()
            self._handle = None

    def _arm(self) -> None:
        """Exactly one timer, for the earliest pending task. Loop thread only."""
        self._disarm()
        loop = self._loop
        dues = [d for d in map(_due, self.tasks()) if d]
        if loop is not None and dues:
            delay = max(0.0, (min(dues) - self._now()).total_seconds())
            self._handle = loop.call_at(loop.time() + min(delay, RECHECK_S), self._fire)
        self._publish()

    def _publish(self) -> None:
        if self._bus is None:
            return
        pending = self.tasks()
        text = ""
        if pending:
            due = _due(pending[0])
            text = f"{_message(pending[0]) or pending[0].get('name', '')} at " \
                   f"{due:%H:%M}" if due else str(pending[0].get("name", ""))
        with self._lock:
            if self._published == (len(pending), text):
                return
            self._published = (len(pending), text)
        self._bus.publish(RemindersChanged(len(pending), text))

    def _fire(self) -> None:
        now = self._now()
        fired: list[tuple[dict, dt.datetime]] = []

        def edit(tasks: list) -> None:
            for t in tasks:
                if not isinstance(t, dict) or t.get("status") != "pending":
                    continue
                due = _due(t)
                if due is None:
                    t.update(status="failed", error="Invalid trigger time.")
                    continue
                if due > now:
                    continue
                on_time = (now - due).total_seconds() <= GRACE_S
                if on_time:
                    fired.append((dict(t), due))
                if t.get("recurrence") == "daily":
                    while due <= now:
                        due += dt.timedelta(days=1)
                    t.update(trigger_time=due.isoformat(), warned=False, acknowledged=False)
                else:
                    t["status"] = "done" if on_time else "missed"
        try:
            self._edit(edit)
        except Exception:      # a bad ledger must not kill the timer chain
            _log.exception("scheduler pass failed")
        for task, due in fired:
            try:
                self._run(task, due, now)
            except Exception:  # one failing reminder must not silence the ones after it
                _log.exception("scheduled task %s failed", task.get("id"))
        try:
            self._arm()
        except Exception:
            _log.exception("scheduler could not re-arm")

    def _run(self, task: dict, due: dt.datetime, now: dt.datetime) -> None:
        if task.get("action_type") == "macro":
            self._macro(task)
            return
        text = _message(task) or str(task.get("name", ""))
        late = (now - due).total_seconds() > 120
        self._say(f"Missed reminder from {due:%H:%M}: {text}" if late else f"Reminder: {text}",
                  task["id"])
        if self._platform is not None and self._loop is not None:
            # notify may launch a process; keep it off the loop thread
            self._loop.run_in_executor(None, self._notify, text)

    def _say(self, text: str, key: str) -> None:
        if self._session is not None:
            self._session.say(text, key=key, ttl_s=600)

    def _notify(self, text: str) -> None:
        try:
            self._platform.notify("Reminder", text)
        except Exception as e:    # a platform without notifications raises PlatformError
            _log.debug("notify failed: %s", e)

    def _macro(self, task: dict) -> None:
        """A macro types into another app: it runs only after a click on Yes."""
        p = task.get("payload") if isinstance(task.get("payload"), dict) else {}
        target = str(p.get("target_tab") or p.get("target_app") or "")
        text = str(p.get("paste_text") or "")

        def run() -> str:
            if not target or not text:
                return self._fail(task, "The scheduled macro has no target or no text.")
            if self._platform is None or not self._platform.focus_window(target):
                return self._fail(task, f"I could not bring {target} to the front.")
            self._platform.paste_text(text)
            if p.get("hit_run", True):
                self._platform.press("enter")
            return f"Pasted the scheduled text into {target}."

        if self._confirm is None:
            answer = "it needs the on-screen confirmation, which is not available."
        else:
            answer = self._confirm.request(f"macro:{task['id']}", f"Run the scheduled macro in "
                                           f"{target or 'an app'}", text[:300], run)
            if answer.startswith("[CONFIRMATION_PENDING]"):
                self._say(f"The scheduled macro for {target or 'an app'} is due. "
                          "It waits for Yes or No on screen.", task["id"])
                return
        self._say(self._fail(task, f"The scheduled macro did not run: {answer}"), task["id"])

    def _fail(self, task: dict, error: str) -> str:
        def edit(tasks: list) -> None:
            for t in tasks:
                if isinstance(t, dict) and t.get("id") == task["id"]:
                    t["error"] = error
                    if t.get("recurrence") != "daily":
                        t["status"] = "failed"
        self._edit(edit)
        return error
