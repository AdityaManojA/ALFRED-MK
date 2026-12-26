"""Goals with a number to reach (save 50,000, read 12 books) in ~/.alfred/goals.json."""
from __future__ import annotations

from datetime import date

from core import store


def _num(v: float) -> str:
    return f"{v:,.2f}".rstrip("0").rstrip(".")


def _line(title: str, g: dict, today: date) -> str:
    out = f"{title}: {_num(g['done'])} of {_num(g['aim'])} {g['unit']}".strip() + f" ({g['done'] / g['aim']:.0%})"
    left = g["aim"] - g["done"]
    if left <= 0:
        return out + ", reached"
    if g["by"]:
        days = (date.fromisoformat(g["by"]) - today).days
        out += f", {_num(left / max(days / 7, 1))} a week to make it by {g['by']}" if days > 0 else f", was due {g['by']}"
    return out


def goals(parameters: dict, player=None) -> str:
    p = parameters or {}
    action = str(p.get("action") or "status").lower()
    title = str(p.get("title") or "").strip().lower()
    today = date.today()

    if action == "status":
        data = store.load("goals", {})
        if not data:
            return "No goals yet. Say, for example, 'my goal is to read 12 books by December'."
        text = "\n".join(_line(t, g, today) for t, g in data.items())
        if player:
            player.show_content("Goals", text)
        return text
    if action not in ("set", "progress", "remove"):
        return "Unknown action. Use set, progress, status or remove."
    if not title:
        return "Which goal?"
    if action == "remove":
        gone = store.change("goals", {}, lambda d: d.pop(title, None), f"remove goal {title}")
        return f"Removed the goal '{title}'." if gone else f"There is no goal called '{title}'."
    try:
        amount = float(str(p.get("amount") or 0).replace(",", ""))
        by = date.fromisoformat(p["by"]).isoformat() if p.get("by") else ""
    except ValueError:
        return "I need the amount as a number and the date as YYYY-MM-DD."
    if not 0 < abs(amount) < 1e15 or (action == "set" and amount < 0):
        return "How much?"

    def edit(data):
        if action == "set":
            old = data.get(title, {})
            data[title] = {"aim": amount, "done": old.get("done", 0), "by": by or old.get("by", ""),
                           "unit": str(p.get("unit") or old.get("unit", "")).strip()}
        elif title not in data:
            return f"There is no goal called '{title}'. You have: {', '.join(data) or 'none'}."
        else:
            data[title]["done"] = max(0, round(data[title]["done"] + amount, 2))
        return _line(title, data[title], today) + "."

    return store.change("goals", {}, edit, f"{action} goal {title}")


TOOL = {
    "name": "goals",
    "description": (
        "Goals with a number to reach and the progress towards them: 'my goal is to save 50000 by June', 'I read "
        "another book', 'how are my goals'. For something done every day use habits."
    ),
    "parameters": {"type": "OBJECT", "properties": {
        "action": {"type": "STRING", "description": "set | progress | status | remove"},
        "title": {"type": "STRING", "description": "Short and always the same, e.g. 'read books'."},
        "amount": {"type": "NUMBER", "description": "set: the number to reach. progress: how much to add (negative corrects)."},
        "unit": {"type": "STRING", "description": "e.g. 'books', 'INR', 'km'."},
        "by": {"type": "STRING", "description": "YYYY-MM-DD, if there is a deadline."},
    }, "required": ["action"]},
    "handler": goals,
}
