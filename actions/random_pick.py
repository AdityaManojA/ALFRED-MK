"""Fair chance: coins, dice, numbers, picking from a list, dividing into teams."""
from __future__ import annotations

from secrets import SystemRandom

_rng = SystemRandom()


def random_pick(parameters: dict) -> str:
    p = parameters or {}
    kind = str(p.get("kind") or "choose").lower()
    options = [str(o).strip() for o in p.get("options") or [] if o is not None and str(o).strip()]
    try:
        count = int(p.get("count") or 1)
        low, high = int(p.get("low") or 1), int(p.get("high") or (6 if kind == "dice" else 100))
    except (TypeError, ValueError):
        return "I need whole numbers for that."
    if not 1 <= count <= 100:
        return "Between 1 and 100 at a time."

    if kind == "coin":
        return ", ".join(_rng.choice(("heads", "tails")) for _ in range(count)) + "."
    if kind in ("dice", "number"):
        if kind == "dice":
            low = 1
        if low > high:
            low, high = high, low
        rolls = [_rng.randint(low, high) for _ in range(count)]
        return ", ".join(map(str, rolls)) + (f". Total {sum(rolls)}." if kind == "dice" and count > 1 else ".")
    if kind not in ("choose", "order", "teams"):
        return "Unknown kind. Use coin, dice, number, choose, order or teams."
    if len(options) < 2:
        return "Between which options?"
    _rng.shuffle(options)
    if kind == "order":
        return ", ".join(options) + "."
    if count > len(options):
        return f"There are only {len(options)} to pick from."
    if kind == "teams":
        return "\n".join(f"Team {i + 1}: {', '.join(options[i::count])}" for i in range(count))
    return ", ".join(options[:count]) + "."


TOOL = {
    "name": "random_pick",
    "description": "Real chance, never make a result up: 'flip a coin', 'roll two dice', 'pick one of these', 'who goes first', 'split us into two teams'.",
    "parameters": {"type": "OBJECT", "properties": {
        "kind": {"type": "STRING", "description": "coin | dice | number | choose | order | teams"},
        "options": {"type": "ARRAY", "items": {"type": "STRING"}, "description": "choose, order, teams: the names or options."},
        "count": {"type": "INTEGER", "description": "How many coins, dice, picks or teams. Default 1."},
        "low": {"type": "INTEGER", "description": "number: the lowest. Default 1."},
        "high": {"type": "INTEGER", "description": "number: the highest (default 100). dice: the sides (default 6)."},
    }, "required": ["kind"]},
    "handler": random_pick,
}
