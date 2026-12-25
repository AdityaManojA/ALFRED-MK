"""A private diary in ~/.alfred/journal.json."""
from __future__ import annotations

from datetime import date, datetime

from core import store


def journal(parameters: dict, player=None) -> str:
    p = parameters or {}
    action = str(p.get("action") or "read").lower()
    text = str(p.get("text") or "").strip()

    if action == "write":
        if not text:
            return "What should I write?"
        store.change("journal", [], lambda log: log.append(
            {"at": datetime.now().isoformat(timespec="minutes"), "text": text}), "journal entry")
        return "Written in your journal."
    if action == "read":
        log = store.load("journal", [])
        if p.get("date"):
            try:
                day = date.fromisoformat(p["date"]).isoformat()
            except ValueError:
                return "I need the date as YYYY-MM-DD."
            log = [e for e in log if e["at"].startswith(day)]
        words = text.lower().split()
        log = [e for e in log if all(w in e["text"].lower() for w in words)]
        if not log:
            return "There is no such entry in your journal."
        out = "\n\n".join(f"{datetime.fromisoformat(e['at']):%A, %d %B %Y, %H:%M}\n{e['text']}" for e in log[-5:])
        if player:
            player.show_content("Journal", out)
        return out
    return "Unknown action. Use write or read."


TOOL = {
    "name": "journal",
    "description": (
        "The user's private diary: 'dear diary', 'write in my journal that...', 'what did I write last Friday', 'when "
        "did I write about the trip'. Notes and links for work go to intel_notes."
    ),
    "parameters": {"type": "OBJECT", "properties": {
        "action": {"type": "STRING", "description": "write | read"},
        "text": {"type": "STRING", "description": "write: the entry in the user's own words, complete. read: words to look for."},
        "date": {"type": "STRING", "description": "read: YYYY-MM-DD. Without date or text the last five entries."},
    }, "required": ["action"]},
    "handler": journal,
}
