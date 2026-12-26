"""A log of body figures (weight, sleep, water, mood) in ~/.alfred/health.json. No medical advice."""
from __future__ import annotations

from collections import defaultdict
from datetime import date, datetime, timedelta

from core import store

_ADD_UP = {"water", "steps", "calories", "coffee", "protein"}       # counted per day; the rest are readings


def _num(v: float) -> str:
    return f"{v:,.2f}".rstrip("0").rstrip(".")


def _summary(metric: str, log: list[dict], days: int, today: date) -> str:
    start = (today - timedelta(days=days - 1)).isoformat()
    rows = [e for e in log if e["at"] >= start]
    if not rows:
        return f"{metric}: nothing in the last {days} days"
    unit = rows[-1]["unit"]
    if metric in _ADD_UP:
        per_day = defaultdict(float)
        for e in rows:
            per_day[e["at"][:10]] += e["value"]
        average = sum(per_day.values()) / len(per_day)
        return (f"{metric}: {_num(per_day.get(today.isoformat(), 0))} {unit}".rstrip()
                + f" today, {_num(average)} on average over {len(per_day)} logged days")
    values = [e["value"] for e in rows]
    out = f"{metric}: {_num(values[-1])} {unit}".rstrip() + f" on {rows[-1]['at'][:10]}"
    if len(values) > 1:
        out += f", average {_num(sum(values) / len(values))}, change {values[-1] - values[0]:+,.1f} since {rows[0]['at'][:10]}"
    return out


def health_log(parameters: dict, player=None) -> str:
    p = parameters or {}
    action = str(p.get("action") or "summary").lower()
    metric = str(p.get("metric") or "").strip().lower()
    today = date.today()

    if action == "add":
        try:
            value = float(str(p.get("value")).replace(",", ""))
        except ValueError:
            return "I need the figure as a number."
        if not metric or not 0 <= value < 1e7:
            return "What did you measure, and what was it?"

        def edit(data):
            log = data.setdefault(metric, [])
            unit = str(p.get("unit") or (log[-1]["unit"] if log else "")).strip().lower()
            if log and unit != log[-1]["unit"]:
                return f"You log {metric} in {log[-1]['unit'] or 'plain numbers'}. Give it to me in that, so the figures can be compared."
            log.append({"at": datetime.now().isoformat(timespec="minutes"), "value": value, "unit": unit})
            return "Logged. " + _summary(metric, log, 30, today) + "."

        return store.change("health", {}, edit, f"{metric} {value:g}")
    if action == "remove_last":
        gone = store.change("health", {}, lambda d: d[metric].pop() if d.get(metric) else None, f"remove last {metric}")
        return f"Removed {_num(gone['value'])} from {metric}." if gone else f"Nothing is logged for '{metric}'."
    if action == "summary":
        try:
            days = min(max(int(p.get("days") or 30), 1), 3650)
        except ValueError:
            days = 30
        data = {m: log for m, log in store.load("health", {}).items() if log and metric in ("", m)}
        if not data:
            return f"Nothing is logged{' for ' + metric if metric else ''} yet."
        text = "\n".join(_summary(m, log, days, today) for m, log in data.items())
        if player:
            player.show_content("Health log", text)
        return text
    return "Unknown action. Use add, summary or remove_last."


TOOL = {
    "name": "health_log",
    "description": (
        "Logs body figures and shows how they develop: weight, sleep hours, water, steps, mood from 1 to 10. 'I weigh "
        "74 kilos', 'I drank two glasses of water', 'how did I sleep this week'. Records only; give no medical advice from it."
    ),
    "parameters": {"type": "OBJECT", "properties": {
        "action": {"type": "STRING", "description": "add | summary | remove_last"},
        "metric": {"type": "STRING", "description": "One word: weight, sleep, water, steps, mood..."},
        "value": {"type": "NUMBER"},
        "unit": {"type": "STRING", "description": "kg, hours, glasses... Always the same for a metric."},
        "days": {"type": "INTEGER", "description": "summary: how far back. Default 30."},
    }, "required": ["action"]},
    "handler": health_log,
}
