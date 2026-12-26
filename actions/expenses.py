"""A spending log in ~/.alfred/expenses.json, with totals by period and category."""
from __future__ import annotations

from collections import defaultdict
from datetime import date, timedelta

from core import store


def _since(period: str, today: date) -> date:
    return {"today": today, "week": today - timedelta(days=today.weekday()), "month": today.replace(day=1),
            "year": today.replace(month=1, day=1)}.get(period, date.min)


def totals(period: str = "month", category: str = "", today: date | None = None) -> tuple[dict, dict, int]:
    """({currency: total}, {(category, currency): total}, number of entries)."""
    today = today or date.today()
    start = _since(period, today).isoformat()
    total, by_cat, n = defaultdict(float), defaultdict(float), 0
    for e in store.load("expenses", []):
        if start <= e["date"] <= today.isoformat() and (not category or e["category"] == category):
            total[e["currency"]] += e["amount"]
            by_cat[e["category"], e["currency"]] += e["amount"]
            n += 1
    return total, by_cat, n


def money(amounts: dict) -> str:
    return " and ".join(f"{v:,.2f} {c}".strip() for c, v in amounts.items())


def expenses(parameters: dict, player=None) -> str:
    p = parameters or {}
    action = str(p.get("action") or "summary").lower()
    category = str(p.get("category") or "").strip().lower()

    if action == "add":
        try:
            amount = round(float(str(p.get("amount") or 0).replace(",", "")), 2)
            day = date.fromisoformat(p["date"]) if p.get("date") else date.today()
        except ValueError:
            return "I need the amount as a number, and any date as YYYY-MM-DD."
        if not 0 < amount < 1e12:
            return "How much was it?"
        entry = {"date": day.isoformat(), "amount": amount, "category": category or "other",
                 "note": str(p.get("note") or "").strip()}

        def edit(log):
            # No currency said: the one used last time.
            entry["currency"] = str(p.get("currency") or (log[-1]["currency"] if log else "")).strip().upper()
            log.append(entry)

        store.change("expenses", [], edit, f"expense of {amount:g}")
        month, _, _ = totals("month")
        from actions.budgets import warning     # budgets builds on this module
        return f"Logged {amount:,.2f} {entry['currency']} for {entry['category']}. This month so far: {money(month) or 'nothing'}.{warning(entry['category'])}"

    if action == "remove_last":
        gone = store.change("expenses", [], lambda log: log.pop() if log else None, "remove last expense")
        return f"Removed {gone['amount']:,.2f} for {gone['category']}." if gone else "There is nothing to remove."

    if action == "summary":
        period = str(p.get("period") or "month").lower()
        if period not in ("today", "week", "month", "year", "all"):
            return "The period can be today, week, month, year or all."
        total, by_cat, n = totals(period, category)
        when = {"today": "today", "all": "in all"}.get(period, f"this {period}")
        if not n:
            return f"Nothing logged {when}{' for ' + category if category else ''}."
        lines = [f"{cat}: {v:,.2f} {cur}".strip() for (cat, cur), v in sorted(by_cat.items(), key=lambda kv: -kv[1])]
        text = f"Spent {when}: {money(total)} over {n} entries.\n" + "\n".join(lines)
        if player:
            player.show_content("Expenses", text)
        return text
    return "Unknown action. Use add, summary or remove_last."


TOOL = {
    "name": "expenses",
    "description": "Logs what the user spends and totals it: 'I spent 350 on lunch', 'how much this month', 'how much on fuel'.",
    "parameters": {"type": "OBJECT", "properties": {
        "action": {"type": "STRING", "description": "add | summary | remove_last"},
        "amount": {"type": "NUMBER"},
        "currency": {"type": "STRING", "description": "ISO code if the user said one or it is known; otherwise leave out."},
        "category": {"type": "STRING", "description": "One word: food, transport, fuel, rent, shopping, bills..."},
        "note": {"type": "STRING"},
        "date": {"type": "STRING", "description": "YYYY-MM-DD if not today."},
        "period": {"type": "STRING", "description": "For summary: today | week | month | year | all."},
    }, "required": ["action"]},
    "handler": expenses,
}
