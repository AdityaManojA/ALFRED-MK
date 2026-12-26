"""Birthdays, anniversaries and deadlines in ~/.alfred/dates.json, and sums with dates."""
from __future__ import annotations

from datetime import date, timedelta

from core import store


def _next(entry: dict, today: date) -> date:
    """The coming occurrence; for a one-off, its own day even when past. 29 February falls on the 28th."""
    first = date.fromisoformat(entry["date"])
    if not entry["yearly"]:
        return first
    for year in (today.year, today.year + 1):
        try:
            day = first.replace(year=year)
        except ValueError:
            day = date(year, 2, 28)
        if day >= today:
            break
    return day


def _when(days: int) -> str:
    return {0: "today", 1: "tomorrow", -1: "yesterday"}.get(days, f"in {days} days" if days > 0 else f"{-days} days ago")


def coming(days: int, today: date | None = None) -> list[tuple[int, str]]:
    """[(days away, text)] for everything within `days` days, soonest first."""
    today = today or date.today()
    out = []
    for e in store.load("dates", []):
        day = _next(e, today)
        away = (day - today).days
        if 0 <= away <= days:
            years = day.year - int(e["date"][:4])
            turns = f" ({years} years)" if e["yearly"] and e["year_known"] and years else ""
            out.append((away, f"{e['title']}{turns}"))
    return sorted(out)


def important_dates(parameters: dict, player=None) -> str:
    p = parameters or {}
    action = str(p.get("action") or "upcoming").lower()
    title = str(p.get("title") or "").strip()
    raw = str(p.get("date") or "").strip()
    today = date.today()
    try:
        # A birthday is often given without its year. 2000 is a leap year, so 02-29 is accepted.
        day = date.fromisoformat(raw if len(raw) > 5 else f"2000-{raw}") if raw else None
        other = date.fromisoformat(p["other_date"]) if p.get("other_date") else today
        plus = int(p.get("days") or 0)
        if action == "count":
            if plus:
                end = (day or today) + timedelta(days=plus)
                return f"{end:%A, %d %B %Y}."
            if not day or len(raw) <= 5:
                return "Which date? I need it with its year."
            first, last = sorted((day, other))
            n = (last - first).days
            return f"{n} days ({n // 7} weeks and {n % 7} days) between {first:%d %B %Y} and {last:%A, %d %B %Y}."
    except (ValueError, OverflowError):
        return "I need dates as YYYY-MM-DD, or MM-DD for a birthday without its year."

    if action == "add":
        if not title or not day:
            return "What is the occasion, and on which date?"
        yearly = p.get("yearly") is not False or len(raw) <= 5
        entry = {"title": title, "date": day.isoformat(), "yearly": yearly, "year_known": len(raw) > 5}

        def edit(data):
            data[:] = [e for e in data if e["title"].lower() != title.lower()] + [entry]

        store.change("dates", [], edit, f"date {title}")
        nxt = _next(entry, today)
        return f"Noted: {title}, {nxt:%A, %d %B %Y}, {_when((nxt - today).days)}."
    if action == "remove":
        def drop(data):
            hits = [e for e in data if e["title"].lower() == title.lower()]
            data[:] = [e for e in data if e not in hits]
            return hits

        return f"Removed {title}." if store.change("dates", [], drop, f"remove {title}") else f"I have no date called '{title}'."
    if action == "upcoming":
        rows = [f"{text}: {_when(away)}" for away, text in coming(366) if title.lower() in text.lower()]
        if not rows:
            return "No dates are coming up" + (f" for '{title}'." if title else ".")
        text = "\n".join(rows[:15])
        if player:
            player.show_content("Important dates", text)
        return text
    return "Unknown action. Use add, upcoming, remove or count."


TOOL = {
    "name": "important_dates",
    "description": (
        "Remembers birthdays, anniversaries and deadlines ('Mum's birthday is 3 May', 'whose birthday is next'), and "
        "counts with dates ('how many days until 20 June', 'what day is 90 days from now')."
    ),
    "parameters": {"type": "OBJECT", "properties": {
        "action": {"type": "STRING", "description": "add | upcoming | remove | count"},
        "title": {"type": "STRING", "description": "e.g. \"Mum's birthday\"."},
        "date": {"type": "STRING", "description": "YYYY-MM-DD, or MM-DD when the year is not known. For count: the date asked about."},
        "yearly": {"type": "BOOLEAN", "description": "False for a one-off such as a deadline or passport expiry. Default true."},
        "other_date": {"type": "STRING", "description": "count: the second date, if not today."},
        "days": {"type": "INTEGER", "description": "count: days to add to the date (or to today); negative goes back."},
    }, "required": ["action"]},
    "handler": important_dates,
}
