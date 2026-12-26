"""Monthly spending limits in ~/.alfred/budgets.json, measured against the expenses log."""
from __future__ import annotations

from actions import expenses
from core import store


def _line(category: str, b: dict) -> tuple[float, str]:
    """(share used, 'food: 4,200.00 of 6,000.00 INR, 1,800.00 left')."""
    total, _, _ = expenses.totals("month", "" if category == "overall" else category)
    spent, limit = total.get(b["currency"], 0.0), b["amount"]
    left = limit - spent
    tail = f"{left:,.2f} left" if left >= 0 else f"{-left:,.2f} over"
    return spent / limit, f"{category}: {spent:,.2f} of {limit:,.2f} {b['currency']}".strip() + f", {tail}"


def warning(category: str) -> str:
    """What to add after logging an expense: the budgets it touches that are 80% used or more."""
    lines = [_line(c, b) for c, b in store.load("budgets", {}).items() if c in (category, "overall")]
    return "".join(f" Budget {text}." for used, text in lines if used >= 0.8)


def budgets(parameters: dict, player=None) -> str:
    p = parameters or {}
    action = str(p.get("action") or "status").lower()
    category = str(p.get("category") or "overall").strip().lower()

    if action == "set":
        try:
            amount = round(float(str(p.get("amount") or 0).replace(",", "")), 2)
        except ValueError:
            return "I need the limit as a number."
        if not 0 < amount < 1e12:
            return "What should the monthly limit be?"
        log = store.load("expenses", [])
        currency = str(p.get("currency") or (log[-1]["currency"] if log else "")).strip().upper()
        entry = {"amount": amount, "currency": currency}
        store.change("budgets", {}, lambda d: d.update({category: entry}), f"budget for {category}")
        return f"Set. This month, {_line(category, entry)[1]}."
    if action == "remove":
        gone = store.change("budgets", {}, lambda d: d.pop(category, None), f"remove budget for {category}")
        return f"Removed the budget for {category}." if gone else f"There is no budget for {category}."
    if action == "status":
        data = store.load("budgets", {})
        if not data:
            return "No budgets yet. Say, for example, 'keep food under 6,000 a month'."
        text = "This month:\n" + "\n".join(_line(c, b)[1] for c, b in data.items())
        if player:
            player.show_content("Budgets", text)
        return text
    return "Unknown action. Use set, status or remove."


TOOL = {
    "name": "budgets",
    "description": "Monthly spending limits, checked against the logged expenses: 'keep food under 6000 a month', 'am I within budget'.",
    "parameters": {"type": "OBJECT", "properties": {
        "action": {"type": "STRING", "description": "set | status | remove"},
        "category": {"type": "STRING", "description": "The same word as in expenses, e.g. 'food'. Leave out for all spending together."},
        "amount": {"type": "NUMBER", "description": "The limit per month."},
        "currency": {"type": "STRING", "description": "ISO code if the user said one."},
    }, "required": ["action"]},
    "handler": budgets,
}
