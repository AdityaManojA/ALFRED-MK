"""Regular payments (subscriptions, rent, bills) in ~/.alfred/subscriptions.json."""
from __future__ import annotations

from calendar import monthrange
from collections import defaultdict
from datetime import date, timedelta

from actions.expenses import money
from core import store

_PER_YEAR = {"week": 52, "month": 12, "quarter": 4, "year": 1}
_MONTHS = {"month": 1, "quarter": 3, "year": 12}


def next_due(first: date, every: str, today: date) -> date:
    """The first payment day on or after today. One on the 31st falls on the last day of a shorter month."""
    if first >= today:
        return first
    if every == "week":
        return today + timedelta(days=(first - today).days % 7)
    step = _MONTHS[every]
    n = ((today.year - first.year) * 12 + today.month - first.month) // step * step
    while True:
        year, month = divmod(first.year * 12 + first.month - 1 + n, 12)
        day = date(year, month + 1, min(first.day, monthrange(year, month + 1)[1]))
        if day >= today:
            return day
        n += step


def coming(days: int, today: date | None = None) -> list[tuple[int, str]]:
    """[(days away, text)] for the payments due within `days` days, soonest first."""
    today = today or date.today()
    out = []
    for title, s in store.load("subscriptions", {}).items():
        away = (next_due(date.fromisoformat(s["first"]), s["every"], today) - today).days
        if away <= days:
            out.append((away, f"{title} {money({s['currency']: s['amount']})}"))
    return sorted(out)


def subscriptions(parameters: dict, player=None) -> str:
    p = parameters or {}
    action = str(p.get("action") or "list").lower()
    title = str(p.get("title") or "").strip().lower()
    today = date.today()

    if action == "add":
        every = str(p.get("every") or "month").lower()
        try:
            amount = round(float(str(p.get("amount") or 0).replace(",", "")), 2)
            first = date.fromisoformat(p["next_payment"]) if p.get("next_payment") else None
        except ValueError:
            return "I need the amount as a number and the date as YYYY-MM-DD."
        if every not in _PER_YEAR:
            return "It can be paid every week, month, quarter or year."
        if not title or not first or not 0 < amount < 1e12:
            return "I need what it is, how much, and when the next payment is."

        def edit(data):
            last = next(reversed(data.values()), {})
            data[title] = {"amount": amount, "every": every, "first": first.isoformat(),
                           "currency": str(p.get("currency") or last.get("currency", "")).strip().upper()}

        store.change("subscriptions", {}, edit, f"payment {title}")
        return f"Noted: {title}, {amount:,.2f} every {every}, next on {next_due(first, every, today):%d %B}."
    if action == "remove":
        gone = store.change("subscriptions", {}, lambda d: d.pop(title, None), f"remove payment {title}")
        return f"Removed {title} from the list. This does not cancel it with the company." if gone else f"I have no payment called '{title}'."
    if action == "list":
        data = store.load("subscriptions", {})
        if not data:
            return "No regular payments yet. Say, for example, 'Netflix is 649 a month, next on the 5th'."
        monthly = defaultdict(float)
        for s in data.values():
            monthly[s["currency"]] += s["amount"] * _PER_YEAR[s["every"]] / 12
        rows = sorted((next_due(date.fromisoformat(s["first"]), s["every"], today), name, s) for name, s in data.items())
        rows = [f"{day:%d %b}: {name} {money({s['currency']: s['amount']})}, every {s['every']}" for day, name, s in rows]
        text = (f"About {money(monthly)} a month, {money({c: v * 12 for c, v in monthly.items()})} a year.\n" + "\n".join(rows))
        if player:
            player.show_content("Regular payments", text)
        return text
    return "Unknown action. Use add, list or remove."


TOOL = {
    "name": "subscriptions",
    "description": (
        "Keeps track of regular payments: subscriptions, rent, insurance, bills ('Netflix is 649 a month', 'what do my "
        "subscriptions cost', 'which bills are due'). It only keeps the list; it never pays or cancels anything."
    ),
    "parameters": {"type": "OBJECT", "properties": {
        "action": {"type": "STRING", "description": "add | list | remove"},
        "title": {"type": "STRING", "description": "e.g. 'netflix'."},
        "amount": {"type": "NUMBER"},
        "currency": {"type": "STRING", "description": "ISO code if said or known; otherwise leave out."},
        "every": {"type": "STRING", "description": "week | month | quarter | year. Default month."},
        "next_payment": {"type": "STRING", "description": "YYYY-MM-DD. Ask if the user did not say."},
    }, "required": ["action"]},
    "handler": subscriptions,
}
