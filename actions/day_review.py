"""The evening counterpart of daily_brief: what got done, what is open, what tomorrow holds."""
from __future__ import annotations

from datetime import date, timedelta

from actions import expenses
from core import store
from core.registry import lookup


def _calendar(day: date) -> list[str]:
    try:
        from plugins.calendar_sync import _load_events
        return [f"{e.get('time', '')} {e.get('title', '')}".strip() for e in _load_events() if e.get("date") == day.isoformat()]
    except Exception:
        return []


def day_review(parameters: dict, player=None) -> str:
    today, tomorrow = date.today(), date.today() + timedelta(days=1)
    lines = []

    todo = store.load("lists", {}).get("to-do", [])
    done, still = [t["text"] for t in todo if t["done"]], [t["text"] for t in todo if not t["done"]]
    if done:
        lines.append(f"Ticked off the to-do list: {', '.join(done)}")
    if still:
        lines.append(f"Still open: {', '.join(still[:8])}" + (f" and {len(still) - 8} more" if len(still) > 8 else ""))

    kept = store.load("habits", {})
    if kept:
        left = [h for h, d in kept.items() if today.isoformat() not in d]
        lines.append(f"Habits: {len(kept) - len(left)} of {len(kept)} done" + (f"; not yet: {', '.join(left)}" if left else ""))

    spent, _, n = expenses.totals("today")
    if n:
        lines.append(f"Spent today: {expenses.money(spent)}")

    if had := _calendar(today):
        lines.append(f"Today's calendar: {'; '.join(had)}")
    ahead = _calendar(tomorrow)
    engine = lookup("scheduler_engine")
    for task in engine.list_tasks() if engine else []:
        if task.get("status") == "pending" and str(task.get("trigger_time", "")).startswith(tomorrow.isoformat()):
            ahead.append(f"{task['trigger_time'][11:16]} {task.get('payload', {}).get('message') or task.get('name', '')}")
    lines.append(f"Tomorrow: {'; '.join(sorted(ahead)) if ahead else 'nothing planned'}")

    text = "\n".join(lines)
    if player:
        player.show_content("Your day", text)
    return text


TOOL = {
    "name": "day_review",
    "description": (
        "Reviews the user's day: tasks done and open, habits, spending, and what is planned tomorrow. Use for "
        "'how was my day', 'wrap up my day', 'evening review'. The morning briefing is daily_brief."
    ),
    "parameters": {"type": "OBJECT", "properties": {}},
    "handler": day_review,
}
