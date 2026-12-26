"""To-do, shopping and any other named list, kept in ~/.alfred/lists.json."""
from __future__ import annotations

from core import store


def _items(raw) -> list[str]:
    if isinstance(raw, str):
        raw = [raw]
    return [str(i).strip() for i in raw or [] if i is not None and str(i).strip()]


def _find(entries: list[dict], wanted: str) -> dict | None:
    """The entry meant by `wanted`: the exact text, else the only one containing it."""
    wanted = wanted.lower()
    for e in entries:
        if e["text"].lower() == wanted:
            return e
    hits = [e for e in entries if wanted in e["text"].lower()]
    return hits[0] if len(hits) == 1 else None


def lists(parameters: dict, player=None) -> str:
    p = parameters or {}
    action = str(p.get("action") or "show").lower()
    name = str(p.get("list_name") or "to-do").strip().lower().removesuffix(" list") or "to-do"
    if name in ("todo", "to do", "tasks"):
        name = "to-do"
    items = _items(p.get("items"))

    if action == "show":
        data = store.load("lists", {})
        entries = data.get(name)
        if not entries:
            others = ", ".join(n for n, e in data.items() if e)
            return f"The {name} list is empty." + (f" Lists with something on them: {others}." if others else "")
        text = "\n".join(f"{'[done] ' if e['done'] else ''}{e['text']}" for e in entries)
        if player:
            player.show_content(f"{name} list".capitalize(), text)
        return f"{name} list:\n{text}"

    if action == "clear_done":
        def edit(data):
            entries = data.get(name, [])
            data[name] = [e for e in entries if not e["done"]]
            return len(entries) - len(data[name])
        return f"Removed {store.change('lists', {}, edit, f'clear done items from {name}')} finished items from the {name} list."

    if action not in ("add", "done", "remove"):
        return "Unknown action. Use add, show, done, remove or clear_done."
    if not items:
        return "Which item?"

    def edit(data):
        entries = data.setdefault(name, [])
        hit, missed = [], []
        for text in items:
            if action == "add":
                if not any(e["text"].lower() == text.lower() and not e["done"] for e in entries):
                    entries.append({"text": text, "done": False})
                hit.append(text)
                continue
            entry = _find([e for e in entries if not e["done"]] if action == "done" else entries, text)
            if entry is None:
                missed.append(text)
                continue
            hit.append(entry["text"])
            if action == "done":
                entry["done"] = True
            else:
                entries.remove(entry)
        return hit, missed, sum(not e["done"] for e in entries)

    hit, missed, left = store.change("lists", {}, edit, f"{action} on the {name} list")
    verb = {"add": "Added", "done": "Ticked off", "remove": "Removed"}[action]
    out = f"{verb}: {', '.join(hit)}. " if hit else ""
    if missed:
        out += f"No single match on the {name} list for: {', '.join(missed)}. "
    return out + f"{left} open on the {name} list."


TOOL = {
    "name": "lists",
    "description": (
        "Keeps the user's lists: to-do, shopping, packing or any named list. Use for 'add milk to my "
        "shopping list', 'what's on my to-do list', 'I finished the report'. For something with a time "
        "use schedule_task; for research notes use intel_notes."
    ),
    "parameters": {"type": "OBJECT", "properties": {
        "action": {"type": "STRING", "description": "add | show | done | remove | clear_done"},
        "list_name": {"type": "STRING", "description": "Which list, e.g. 'shopping'. Default 'to-do'."},
        "items": {"type": "ARRAY", "items": {"type": "STRING"}, "description": "Items to add, tick off or remove."},
    }, "required": ["action"]},
    "handler": lists,
}
