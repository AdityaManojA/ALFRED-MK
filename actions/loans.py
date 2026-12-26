"""Who owes whom, in ~/.alfred/loans.json. A positive amount is owed to the user."""
from __future__ import annotations

from collections import defaultdict
from datetime import date

from core import store


def _balances(log: list[dict]) -> dict:
    out = defaultdict(float)
    for e in log:
        out[e["person"], e["currency"]] += e["amount"]
    return {k: round(v, 2) for k, v in out.items() if round(v, 2)}


def _say(person: str, currency: str, v: float) -> str:
    amount = f"{abs(v):,.2f} {currency}".strip()
    return f"{person} owes you {amount}" if v > 0 else f"You owe {person} {amount}"


def loans(parameters: dict, player=None) -> str:
    p = parameters or {}
    action = str(p.get("action") or "list").lower()
    person = str(p.get("person") or "").strip().title()
    currency = str(p.get("currency") or "").strip().upper()
    try:
        amount = round(float(str(p.get("amount") or 0).replace(",", "")), 2)
    except ValueError:
        return "I need the amount as a number."

    if action == "list":
        rows = [_say(who, cur, v) for (who, cur), v in _balances(store.load("loans", [])).items() if not person or who == person]
        text = "\n".join(rows) or (f"Nothing is open with {person}." if person else "Nobody owes anybody anything.")
        if player and rows:
            player.show_content("Money owed", text)
        return text
    if action not in ("they_owe", "i_owe", "settle"):
        return "Unknown action. Use they_owe, i_owe, settle or list."
    if not person:
        return "With whom?"
    if not 0 <= amount < 1e12 or (action != "settle" and not amount):
        return "How much?"

    def edit(log):
        cur = currency or (log[-1]["currency"] if log else "")
        change = amount if action == "they_owe" else -amount
        if action == "settle":
            open_ = {c: v for (who, c), v in _balances(log).items() if who == person and currency in ("", c)}
            if len(open_) != 1:
                return "Which currency?" if open_ else f"Nothing is open with {person}."
            (cur, left), = open_.items()
            if amount > abs(left):
                return f"That is more than what is open: {_say(person, cur, left)}."
            change = -left if not amount else -amount if left > 0 else amount
        log.append({"date": date.today().isoformat(), "person": person, "currency": cur, "amount": change,
                    "note": str(p.get("note") or "").strip()})
        now = _balances(log).get((person, cur))
        return f"Noted. {_say(person, cur, now)} now." if now else f"Noted. You and {person} are even."

    return store.change("loans", [], edit, f"loan with {person}")


TOOL = {
    "name": "loans",
    "description": (
        "Remembers money between the user and other people: 'I lent Rahul 500', 'I owe Priya for dinner', 'Rahul paid "
        "me back', 'who owes me money'. It only keeps the record; it never moves money."
    ),
    "parameters": {"type": "OBJECT", "properties": {
        "action": {"type": "STRING", "description": "they_owe | i_owe | settle (paid back, either way) | list"},
        "person": {"type": "STRING"},
        "amount": {"type": "NUMBER", "description": "With settle: leave out when all of it was paid."},
        "currency": {"type": "STRING", "description": "ISO code if the user said one."},
        "note": {"type": "STRING", "description": "What it was for."},
    }, "required": ["action"]},
    "handler": loans,
}
