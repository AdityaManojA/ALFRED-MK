"""Tracker tools: habits, goals, health_log, flashcards. Data in ~/.alfred/<store>.json."""
from __future__ import annotations

from collections import defaultdict
from datetime import date, datetime, timedelta

from alfred import store
from alfred.tools import (A, B, I, N, S, ToolContext, ToolError, arg_bool, arg_int, arg_num,
                          arg_str, choice, tool)

_WAIT = (0, 1, 3, 7, 16, 35, 90)   # days until a card returns, after that many right in a row
_ADD_UP = {"water", "steps", "calories", "coffee", "protein"}   # summed per day; rest are readings


def _num(v: float) -> str:
    return f"{v:,.2f}".rstrip("0").rstrip(".")


# ---- habits: {habit: ["YYYY-MM-DD", ...]} ----
def streak(days: list[str], today: date) -> int:
    """Days in a row up to today; a day not yet ticked today does not break it."""
    done = set(days)
    day = today if today.isoformat() in done else today - timedelta(days=1)
    n = 0
    while day.isoformat() in done:
        n, day = n + 1, day - timedelta(days=1)
    return n


def _habit(data: dict, name: str) -> str:
    """The habit meant by `name`: itself, else the only one holding all its words."""
    if name in data:
        return name
    words = set(name.split()) - {"my", "the", "a", "daily"}
    hits = [h for h in data if words and words <= set(h.split())]
    if len(hits) > 1:
        raise ToolError(f"Which habit do you mean: {', '.join(hits)}?")
    return hits[0] if hits else name


@tool(
    name="habits",
    description="Tracks daily habits and streaks: 'track a habit: reading', 'I did my "
                "workout', 'how are my habits'.",
    params={
        "action": S("add | done | status | remove"),
        "habit": S("Short name, e.g. 'workout'."),
        "yesterday": B("With done: it was done yesterday."),
    },
    required=["action"],
)
def habits(args: dict, ctx: ToolContext) -> str:
    action = choice(args, "action", ("add", "done", "status", "remove"), "status")
    name = arg_str(args, "habit").lower()
    today = date.today()
    if action == "status":
        data = store.load("habits", {})
        if not data:
            return "No habits yet. Say, for example, 'track a habit: reading'."
        return "\n".join(
            f"{h}: {'done today' if today.isoformat() in d else 'not yet today'}, "
            f"streak {streak(d, today)}" for h, d in data.items())
    if not name:
        return "Which habit?"
    day = (today - timedelta(days=1) if arg_bool(args, "yesterday") else today).isoformat()

    def edit(data: dict) -> tuple[str | None, int]:
        if action == "remove":
            return (name if data.pop(name, None) is not None else None), 0
        key = _habit(data, name) if action == "done" else name
        days = data.setdefault(key, [])
        if action == "done" and day not in days:
            days.append(day)
        return key, streak(days, today)

    key, n = store.change("habits", {}, edit, f"{action} habit {name}")
    if action == "remove":
        return f"Stopped tracking {key}." if key else f"There is no habit called '{name}'."
    if action == "add":
        return f"Tracking '{key}'."
    return f"'{key}' ticked. Streak: {n} day{'' if n == 1 else 's'}."


# ---- goals: {title: {"aim", "done", "by", "unit"}} ----
def _goal_line(title: str, g: dict, today: date) -> str:
    out = (f"{title}: {_num(g['done'])} of {_num(g['aim'])} {g['unit']}".strip()
           + f" ({g['done'] / g['aim']:.0%})")
    left = g["aim"] - g["done"]
    if left <= 0:
        return out + ", reached"
    if g["by"]:
        days = (date.fromisoformat(g["by"]) - today).days
        out += (f", {_num(left / max(days / 7, 1))} a week to make it by {g['by']}"
                if days > 0 else f", was due {g['by']}")
    return out


@tool(
    name="goals",
    description="Goals with a number to reach and the progress towards them: 'my goal is to "
                "save 50000 by June', 'I read another book', 'how are my goals'. For "
                "something done every day use habits.",
    params={
        "action": S("set | progress | status | remove"),
        "title": S("Short and always the same, e.g. 'read books'."),
        "amount": N("set: the number to reach. progress: how much to add (negative corrects)."),
        "unit": S("e.g. 'books', 'INR', 'km'."),
        "by": S("YYYY-MM-DD, if there is a deadline."),
    },
    required=["action"],
)
def goals(args: dict, ctx: ToolContext) -> str:
    action = choice(args, "action", ("set", "progress", "status", "remove"), "status")
    title = arg_str(args, "title").lower()
    today = date.today()
    if action == "status":
        data = store.load("goals", {})
        if not data:
            return "No goals yet. Say, for example, 'my goal is to read 12 books by December'."
        text = "\n".join(_goal_line(t, g, today) for t, g in data.items())
        ctx.show("Goals", text)
        return text
    if not title:
        return "Which goal?"
    if action == "remove":
        gone = store.change("goals", {}, lambda d: d.pop(title, None), f"remove goal {title}")
        return f"Removed the goal '{title}'." if gone else f"There is no goal called '{title}'."
    amount = arg_num(args, "amount")
    try:
        by = date.fromisoformat(arg_str(args, "by")).isoformat() if arg_str(args, "by") else ""
    except ValueError:
        raise ToolError("I need the date as YYYY-MM-DD.") from None
    if not 0 < abs(amount) < 1e15 or (action == "set" and amount < 0):
        return "How much?"

    def edit(data: dict) -> str:
        if action == "set":
            old = data.get(title, {})
            data[title] = {"aim": amount, "done": old.get("done", 0),
                           "by": by or old.get("by", ""),
                           "unit": arg_str(args, "unit") or old.get("unit", "")}
        elif title not in data:
            return f"There is no goal called '{title}'. You have: {', '.join(data) or 'none'}."
        else:
            data[title]["done"] = max(0, round(data[title]["done"] + amount, 2))
        return _goal_line(title, data[title], today) + "."

    return store.change("goals", {}, edit, f"{action} goal {title}")


# ---- health: {metric: [{"at": ISO minutes, "value": float, "unit": str}]} ----
def _health_line(metric: str, log: list[dict], days: int, today: date) -> str:
    start = (today - timedelta(days=days - 1)).isoformat()
    rows = [e for e in log if e["at"] >= start]
    if not rows:
        return f"{metric}: nothing in the last {days} days"
    unit = rows[-1]["unit"]
    if metric in _ADD_UP:
        per_day: dict[str, float] = defaultdict(float)
        for e in rows:
            per_day[e["at"][:10]] += e["value"]
        average = sum(per_day.values()) / len(per_day)
        return (f"{metric}: {_num(per_day.get(today.isoformat(), 0))} {unit}".rstrip()
                + f" today, {_num(average)} on average over {len(per_day)} logged days")
    values = [e["value"] for e in rows]
    out = f"{metric}: {_num(values[-1])} {unit}".rstrip() + f" on {rows[-1]['at'][:10]}"
    if len(values) > 1:
        out += (f", average {_num(sum(values) / len(values))}, change "
                f"{values[-1] - values[0]:+,.1f} since {rows[0]['at'][:10]}")
    return out


@tool(
    name="health_log",
    description="Logs body figures and shows how they develop: weight, sleep hours, water, "
                "steps, mood from 1 to 10. 'I weigh 74 kilos', 'I drank two glasses of "
                "water', 'how did I sleep this week'. Records only; give no medical advice "
                "from it.",
    params={
        "action": S("add | summary | remove_last"),
        "metric": S("One word: weight, sleep, water, steps, mood..."),
        "value": N(),
        "unit": S("kg, hours, glasses... Always the same for a metric."),
        "days": I("summary: how far back. Default 30."),
    },
    required=["action"],
)
def health_log(args: dict, ctx: ToolContext) -> str:
    action = choice(args, "action", ("add", "summary", "remove_last"), "summary")
    metric = arg_str(args, "metric").lower()
    today = date.today()
    if action == "add":
        value = arg_num(args, "value", -1.0)
        if not metric or not 0 <= value < 1e7:
            return "What did you measure, and what was it?"

        def edit(data: dict) -> str:
            log = data.setdefault(metric, [])
            unit = (arg_str(args, "unit") or (log[-1]["unit"] if log else "")).lower()
            if log and unit != log[-1]["unit"]:
                return (f"{metric} is logged in {log[-1]['unit'] or 'plain numbers'}. Give the "
                        "figure in that, so the entries can be compared.")
            log.append({"at": datetime.now().isoformat(timespec="minutes"), "value": value,
                        "unit": unit})
            return "Logged. " + _health_line(metric, log, 30, today) + "."

        return store.change("health", {}, edit, f"{metric} {value:g}")
    if action == "remove_last":
        gone = store.change("health", {}, lambda d: d[metric].pop() if d.get(metric) else None,
                            f"remove last {metric}")
        if not gone:
            return f"Nothing is logged for '{metric}'."
        return f"Removed {_num(gone['value'])} from {metric}."
    days = min(max(arg_int(args, "days", 30), 1), 3650)
    data = {m: log for m, log in store.load("health", {}).items() if log and metric in ("", m)}
    if not data:
        return f"Nothing is logged{' for ' + metric if metric else ''} yet."
    text = "\n".join(_health_line(m, log, days, today) for m, log in data.items())
    ctx.show("Health log", text)
    return text


# ---- flashcards: {deck: [{"q", "a", "box": int, "due": "YYYY-MM-DD"}]} ----
@tool(
    name="flashcards",
    description="Study cards that return after a day, then three, then a week: 'make ten "
                "flashcards about the French Revolution', 'quiz me'. Ask one card at a time, "
                "judge the user's reply yourself, then call answer, which gives the next card.",
    params={
        "action": S("add | quiz | answer | decks | remove"),
        "deck": S("The subject, e.g. 'french revolution'. Always give it with add."),
        "cards": A("add: the cards.", {"type": "OBJECT", "properties": {
            "question": S(), "answer": S()}, "required": ["question", "answer"]}),
        "question": S("answer: the question that was asked, word for word."),
        "correct": B("answer: whether the user got it right."),
    },
    required=["action"],
)
def flashcards(args: dict, ctx: ToolContext) -> str:
    action = choice(args, "action", ("add", "quiz", "answer", "decks", "remove"), "decks")
    deck = arg_str(args, "deck").lower()
    today = date.today().isoformat()
    data = store.load("flashcards", {})
    if action == "decks":
        return "\n".join(
            f"{d}: {len(c)} cards, {sum(x['due'] <= today for x in c)} to practise today"
            for d, c in data.items()) or "No cards yet. Say, for example, 'make cards on cells'."
    if action == "add":
        raw = args.get("cards")
        cards = [{"q": arg_str(c, "question"), "a": arg_str(c, "answer"), "box": 0,
                  "due": today}
                 for c in (raw if isinstance(raw, list) else []) if isinstance(c, dict)]
        cards = [c for c in cards if c["q"] and c["a"]]
        if not cards:
            return "I need at least one card with a question and an answer."
        deck = deck or "general"

        def edit(d: dict) -> tuple[int, int]:
            have = d.setdefault(deck, [])
            known = {h["q"].lower() for h in have}
            fresh = [c for c in cards if c["q"].lower() not in known]
            have.extend(fresh)
            return len(fresh), len(have)

        new, total = store.change("flashcards", {}, edit, f"cards in {deck}")
        return f"Added {new} card{'' if new == 1 else 's'} to '{deck}', now {total}."
    if deck not in data:
        if deck or len(data) != 1:
            return f"Which deck? You have: {', '.join(data) or 'none'}."
        deck, = data
    if action == "remove":
        if not arg_str(args, "deck"):
            return "Which deck should I remove?"
        store.change("flashcards", {}, lambda d: d.pop(deck), f"remove deck {deck}")
        return f"Removed the deck '{deck}'."
    said = ""
    if action == "answer":
        if "correct" not in args:
            return "Was the answer correct?"
        right, asked = arg_bool(args, "correct"), arg_str(args, "question").lower()

        def mark(d: dict) -> bool:
            card = next((c for c in d[deck] if c["q"].lower() == asked), None)
            if card is None:
                return False
            card["box"] = min(card["box"] + 1, len(_WAIT) - 1) if right else 0
            card["due"] = (date.today() + timedelta(days=_WAIT[card["box"]])).isoformat()
            # A missed card goes to the back, so it returns today but not straight away.
            d[deck].remove(card)
            d[deck].append(card)
            return True

        if not store.change("flashcards", {}, mark, "flashcard answer"):
            return "That question is not in the deck. Repeat it exactly as it was given."
        said, data = "Noted. ", store.load("flashcards", {})
    due = [c for c in data[deck] if c["due"] <= today]
    if not due:
        nxt = min((c["due"] for c in data[deck]), default="never")
        return f"{said}Nothing left to practise in '{deck}' today. The next card is due {nxt}."
    return (f"{said}{len(due)} to go. Question: {due[0]['q']} | "
            f"Answer, not yet told to the user: {due[0]['a']}")
