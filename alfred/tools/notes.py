"""Note tools: lists, journal, snippets, intel_notes, important_dates."""
from __future__ import annotations

import re
from datetime import date, datetime, timedelta

from alfred import paths, store
from alfred.tools import (A, B, I, S, ToolContext, ToolError, arg_bool, arg_int, arg_str,
                          choice, tool)

_MAX_NOTES = 200


# ---- lists: {list_name: [{"text": str, "done": bool}]} ----
def _find(entries: list[dict], wanted: str) -> dict | None:
    """The entry meant by `wanted`: the exact text, else the only one containing it."""
    wanted = wanted.lower()
    for e in entries:
        if e["text"].lower() == wanted:
            return e
    hits = [e for e in entries if wanted in e["text"].lower()]
    return hits[0] if len(hits) == 1 else None


@tool(
    name="lists",
    description="Keeps the user's lists: to-do, shopping, packing or any named list. Use for "
                "'add milk to my shopping list', 'what's on my to-do list', 'I finished the "
                "report'. For something with a time use schedule_task.",
    params={
        "action": S("add | show | done | remove | clear_done"),
        "list_name": S("Which list, e.g. 'shopping'. Default 'to-do'."),
        "items": A("Items to add, tick off or remove."),
    },
    required=["action"],
    repeat=5,
)
def lists(args: dict, ctx: ToolContext) -> str:
    action = choice(args, "action", ("add", "show", "done", "remove", "clear_done"), "show")
    name = arg_str(args, "list_name", "to-do").lower().removesuffix(" list").strip() or "to-do"
    if name in ("todo", "to do", "tasks"):
        name = "to-do"
    raw = args.get("items") or []
    items = [str(i).strip() for i in ([raw] if isinstance(raw, str) else raw)
             if i is not None and str(i).strip()]

    if action == "show":
        data = store.load("lists", {})
        entries = data.get(name)
        if not entries:
            others = ", ".join(n for n, e in data.items() if e)
            return f"The {name} list is empty." + (
                f" Lists with something on them: {others}." if others else "")
        text = "\n".join(f"{'[done] ' if e['done'] else ''}{e['text']}" for e in entries)
        ctx.show(f"{name} list".capitalize(), text)
        return f"{name} list:\n{text}"
    if action == "clear_done":
        def clear(data: dict) -> int:
            entries = data.get(name, [])
            if entries:
                data[name] = [e for e in entries if not e["done"]]
            return len(entries) - len(data.get(name, []))
        n = store.change("lists", {}, clear, f"clear done items from {name}")
        return f"Removed {n} finished items from the {name} list."
    if not items:
        return "Which item?"

    def edit(data: dict) -> tuple[list[str], list[str], int]:
        fresh = name not in data
        entries = data.setdefault(name, [])
        hit, missed = [], []
        for text in items:
            if action == "add":
                if not any(e["text"].lower() == text.lower() and not e["done"] for e in entries):
                    entries.append({"text": text, "done": False})
                hit.append(text)
                continue
            pool = [e for e in entries if not e["done"]] if action == "done" else entries
            entry = _find(pool, text)
            if entry is None:
                missed.append(text)
            elif action == "done":
                entry["done"] = True
            else:
                entries.remove(entry)
            if entry is not None:
                hit.append(entry["text"])
        left = sum(not e["done"] for e in entries)
        if fresh and not entries:
            del data[name]      # a miss on an unknown list must not create it
        return hit, missed, left

    hit, missed, left = store.change("lists", {}, edit, f"{action} on the {name} list")
    verb = {"add": "Added", "done": "Ticked off", "remove": "Removed"}[action]
    out = f"{verb}: {', '.join(hit)}. " if hit else ""
    if missed:
        out += f"No single match on the {name} list for: {', '.join(missed)}. Which one? "
    return out + f"{left} open on the {name} list."


# ---- journal: [{"at": ISO minutes, "text": str}] ----
@tool(
    name="journal",
    description="The user's private diary: 'dear diary', 'write in my journal that...', 'what "
                "did I write last Friday', 'when did I write about the trip'. Notes and links "
                "for work go to intel_notes.",
    params={
        "action": S("write | read"),
        "text": S("write: the entry in the user's own words, complete. read: words to look for."),
        "date": S("read: YYYY-MM-DD. Without date or text the last five entries."),
    },
    required=["action"],
)
def journal(args: dict, ctx: ToolContext) -> str:
    action = choice(args, "action", ("write", "read"), "read")
    text = arg_str(args, "text")
    if action == "write":
        if not text:
            return "What should I write?"
        store.change("journal", [], lambda log: log.append(
            {"at": datetime.now().isoformat(timespec="minutes"), "text": text}), "journal entry")
        return "Written in your journal."
    log = store.load("journal", [])
    if arg_str(args, "date"):
        day = _iso(arg_str(args, "date")).isoformat()
        log = [e for e in log if e["at"].startswith(day)]
    words = text.lower().split()
    log = [e for e in log if all(w in e["text"].lower() for w in words)]
    if not log:
        return "There is no such entry in your journal."
    out = "\n\n".join(f"{datetime.fromisoformat(e['at']):%A, %d %B %Y, %H:%M}\n{e['text']}"
                      for e in log[-5:])
    ctx.show("Journal", out)
    return out


# ---- snippets: {title: text} ----
def _clipboard(text: str | None = None) -> str:
    """Read the clipboard, or write `text` to it."""
    try:
        import pyperclip
        if text is None:
            return pyperclip.paste() or ""
        pyperclip.copy(text)
        return text
    except Exception:
        raise ToolError("I could not reach the clipboard.") from None


@tool(
    name="snippets",
    description="Saves texts the user needs often and puts them on the clipboard: 'save my "
                "address as...', 'copy my address', 'save what I copied as invoice footer'. "
                "Not for passwords. Older clipboard contents are clipboard_manager.",
    params={
        "action": S("save | copy | list | remove"),
        "title": S("Its short name, e.g. 'address'."),
        "text": S("save: the exact text."),
        "from_clipboard": B("save: take the text from the clipboard instead."),
    },
    required=["action"],
)
def snippets(args: dict, ctx: ToolContext) -> str:
    action = choice(args, "action", ("save", "copy", "list", "remove"), "list")
    title = arg_str(args, "title").replace("_", " ").strip().lower()
    data = store.load("snippets", {})
    if action == "list":
        return f"Saved texts: {', '.join(data)}." if data else "No saved texts yet."
    if not title:
        return "Which text?"
    if action == "save":
        text = _clipboard() if arg_bool(args, "from_clipboard") else str(args.get("text") or "")
        if not text.strip():
            return "What is the text?"
        store.change("snippets", {}, lambda d: d.update({title: text}), f"text '{title}'")
        return f"{'Replaced' if title in data else 'Saved'} '{title}'."
    hits = [title] if title in data else [t for t in data if title in t]
    if len(hits) != 1:
        return f"No single match for '{title}'. Saved texts: {', '.join(data) or 'none'}."
    if action == "copy":
        _clipboard(data[hits[0]])
        return f"'{hits[0]}' is on the clipboard, ready to paste."
    if hits[0] != title:
        return f"Did you mean '{hits[0]}'? Say its full name to remove it."
    store.change("snippets", {}, lambda d: d.pop(title), f"remove text '{title}'")
    return f"Removed '{title}'."


# ---- intel_notes: config/intel_notes.json [{"title","content","type","time","date"}] ----
def _note_type(content: str, explicit: str) -> str:
    if explicit.lower() in ("note", "link", "data", "code"):
        return explicit.lower()
    c = content.strip()
    if re.search(r"https?://\S+", c):
        return "link"
    if c.startswith(("```", "{", "[")) or "\n    " in c:
        return "code" if "```" in c else "data"
    return "data" if ":" in c and len(c.splitlines()) > 2 else "note"


@tool(
    name="intel_notes",
    description="Saves a note, link, code snippet or reference data to the user's notes when "
                "they ask to note or keep something, and lists or clears those notes.",
    params={
        "action": S("add | list | clear. Default add."),
        "title": S("Short title for the entry."),
        "content": S("The note text, link, code or data. With list or clear: 'all'."),
        "note_type": S("note | link | data | code. Detected from the content if left out."),
    },
    required=["content"],
)
def intel_notes(args: dict, ctx: ToolContext) -> str:
    action = choice(args, "action", ("add", "list", "clear"), "add")
    path = paths.intel_notes_file()
    if action == "list":
        notes = [n for n in store.load_file(path, []) if isinstance(n, dict)]
        if not notes:
            return "There are no notes."
        text = "\n".join(f"{n.get('title', 'Untitled')} ({n.get('type', 'note')}, "
                         f"{n.get('date', '')})" for n in notes[-10:])
        ctx.show("Notes", "\n\n".join(f"{n.get('title', 'Untitled')}\n{n.get('content', '')}"
                                      for n in notes[-10:]))
        return f"{len(notes)} notes, newest last:\n{text}"
    if action == "clear":
        count = len(store.load_file(path, []))
        if not count:
            return "There are no notes."

        def run() -> str:
            store.change_file(path, [], lambda d: d.clear(), "clear all notes")
            return "All notes cleared."
        return ctx.confirm("clear_notes", "Clear all notes",
                           f"{count} saved notes will be removed.", run)
    content, title = arg_str(args, "content"), arg_str(args, "title")
    first = content.splitlines()[0] if content else ""
    title = title or first[:40] + ("..." if len(first) > 40 else "")
    kind, now = _note_type(content, arg_str(args, "note_type")), datetime.now()
    entry = {"title": title, "content": content, "type": kind,
             "time": f"{now:%H:%M:%S}", "date": f"{now:%Y-%m-%d}"}

    def edit(notes: list) -> None:
        notes.append(entry)
        del notes[:-_MAX_NOTES]

    store.change_file(path, [], edit, f"note '{title}'")
    ctx.show(title, content)
    return f"{kind.capitalize()} saved: '{title}'."


# ---- important_dates: [{"title", "date": "YYYY-MM-DD", "yearly": bool, "year_known": bool}] ----
def _iso(text: str) -> date:
    try:
        return date.fromisoformat(text)
    except ValueError:
        raise ToolError("I need dates as YYYY-MM-DD, or MM-DD for a birthday without its "
                        "year.") from None


def _next(entry: dict, today: date) -> date:
    """The coming occurrence; a one-off keeps its own day. 29 February falls on the 28th."""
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
    return {0: "today", 1: "tomorrow", -1: "yesterday"}.get(
        days, f"in {days} days" if days > 0 else f"{-days} days ago")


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


@tool(
    name="important_dates",
    description="Remembers birthdays, anniversaries and deadlines ('Mum's birthday is 3 May', "
                "'whose birthday is next'), and counts with dates ('how many days until 20 "
                "June', 'what day is 90 days from now').",
    params={
        "action": S("add | upcoming | remove | count"),
        "title": S("e.g. \"Mum's birthday\"."),
        "date": S("YYYY-MM-DD, or MM-DD when the year is not known. For count: the date asked "
                  "about."),
        "yearly": B("False for a one-off such as a deadline or passport expiry. Default true."),
        "other_date": S("count: the second date, if not today."),
        "days": I("count: days to add to the date (or to today); negative goes back."),
    },
    required=["action"],
)
def important_dates(args: dict, ctx: ToolContext) -> str:
    action = choice(args, "action", ("add", "upcoming", "remove", "count"), "upcoming")
    title, raw, today = arg_str(args, "title"), arg_str(args, "date"), date.today()
    known = len(raw) > 5
    # A birthday is often given without its year. 2000 is a leap year, so 02-29 is accepted.
    day = _iso(raw if known else f"2000-{raw}") if raw else None
    if action == "count":
        plus = arg_int(args, "days")
        if plus:
            try:
                return f"{(day or today) + timedelta(days=plus):%A, %d %B %Y}."
            except OverflowError:
                raise ToolError("That is too far away to count.") from None
        if not day or not known:
            return "Which date? I need it with its year."
        other = _iso(arg_str(args, "other_date")) if arg_str(args, "other_date") else today
        first, last = sorted((day, other))
        n = (last - first).days
        return (f"{n} days ({n // 7} weeks and {n % 7} days) between {first:%d %B %Y} "
                f"and {last:%A, %d %B %Y}.")
    if action == "add":
        if not title or not day:
            return "What is the occasion, and on which date?"
        entry = {"title": title, "date": day.isoformat(),
                 "yearly": arg_bool(args, "yearly", True) or not known, "year_known": known}

        def edit(data: list) -> None:
            data[:] = [e for e in data if e["title"].lower() != title.lower()] + [entry]

        store.change("dates", [], edit, f"date {title}")
        nxt = _next(entry, today)
        return f"Noted: {title}, {nxt:%A, %d %B %Y}, {_when((nxt - today).days)}."
    if action == "remove":
        def drop(data: list) -> int:
            keep = [e for e in data if e["title"].lower() != title.lower()]
            gone = len(data) - len(keep)
            data[:] = keep
            return gone

        if store.change("dates", [], drop, f"remove {title}"):
            return f"Removed {title}."
        return f"There is no date called '{title}'."
    rows = [f"{text}: {_when(away)}" for away, text in coming(366) if title.lower() in text.lower()]
    if not rows:
        return "No dates are coming up" + (f" for '{title}'." if title else ".")
    text = "\n".join(rows[:15])
    ctx.show("Important dates", text)
    return text
