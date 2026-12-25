"""Daily habits with streaks, kept in ~/.alfred/habits.json as {habit: [dates done]}."""
from __future__ import annotations

from datetime import date, timedelta

from core import store


def streak(days: list[str], today: date) -> int:
    """Days in a row up to today; a day not yet ticked today does not break it."""
    done = set(days)
    day = today if today.isoformat() in done else today - timedelta(days=1)
    n = 0
    while day.isoformat() in done:
        n, day = n + 1, day - timedelta(days=1)
    return n


def _match(data: dict, name: str) -> str | None:
    """The habit meant by `name`: itself, else the only one holding all its words."""
    words = set(name.split()) - {"my", "the", "a", "daily"}
    hits = [h for h in data if words and words <= set(h.split())]
    return name if name in data else hits[0] if len(hits) == 1 else None


def habits(parameters: dict) -> str:
    p = parameters or {}
    action = str(p.get("action") or "status").lower()
    name = str(p.get("habit") or "").strip().lower()
    today = date.today()

    if action == "status":
        data = store.load("habits", {})
        if not data:
            return "No habits yet. Say, for example, 'track a habit: reading'."
        return "\n".join(
            f"{h}: {'done today' if today.isoformat() in d else 'not yet today'}, streak {streak(d, today)}"
            for h, d in data.items())
    if action not in ("add", "done", "remove"):
        return "Unknown action. Use add, done, status or remove."
    if not name:
        return "Which habit?"
    day = today - timedelta(days=1) if p.get("yesterday") else today

    def edit(data):
        key = _match(data, name) if action == "done" else name if name in data else None
        if action == "remove":
            if key:
                del data[key]
            return key
        key = key or name
        days = data.setdefault(key, [])
        if action == "done" and day.isoformat() not in days:
            days.append(day.isoformat())
        return key, streak(days, today)

    result = store.change("habits", {}, edit, f"{action} habit {name}")
    if action == "remove":
        return f"Stopped tracking {result}." if result else f"I am not tracking '{name}'."
    key, n = result
    return f"Tracking '{key}'." if action == "add" else f"'{key}' ticked. Streak: {n} day{'' if n == 1 else 's'}."


TOOL = {
    "name": "habits",
    "description": "Tracks daily habits and streaks: 'track a habit: reading', 'I did my workout', 'how are my habits'.",
    "parameters": {"type": "OBJECT", "properties": {
        "action": {"type": "STRING", "description": "add | done | status | remove"},
        "habit": {"type": "STRING", "description": "Short name, e.g. 'workout'."},
        "yesterday": {"type": "BOOLEAN", "description": "With done: it was done yesterday."},
    }, "required": ["action"]},
    "handler": habits,
}
