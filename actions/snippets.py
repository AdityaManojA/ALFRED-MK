"""Texts the user needs often (address, bank details for invoices, a standard reply), in ~/.alfred/snippets.json."""
from __future__ import annotations

import pyperclip

from core import store


def snippets(parameters: dict, player=None) -> str:
    p = parameters or {}
    action = str(p.get("action") or "list").lower()
    title = str(p.get("title") or "").replace("_", " ").strip().lower()
    data = store.load("snippets", {})

    if action == "list":
        return f"Saved texts: {', '.join(data)}." if data else "No saved texts yet."
    if not title:
        return "Which text?"
    if action == "save":
        text = str(p.get("text") or "")
        if p.get("from_clipboard"):
            text = pyperclip.paste() or ""
        if not text.strip():
            return "What is the text?"
        store.change("snippets", {}, lambda d: d.update({title: text}), f"text '{title}'")
        return f"{'Replaced' if title in data else 'Saved'} '{title}'."
    hits = [title] if title in data else [t for t in data if title in t]
    if len(hits) != 1:
        return f"No single match for '{title}'. Saved texts: {', '.join(data) or 'none'}."
    if action == "copy":
        try:
            pyperclip.copy(data[hits[0]])
        except pyperclip.PyperclipException as e:
            return f"I could not reach the clipboard: {e}"
        return f"'{hits[0]}' is on the clipboard, ready to paste."
    if action == "remove":
        if hits[0] != title:
            return f"Did you mean '{hits[0]}'? Say its full name to remove it."
        store.change("snippets", {}, lambda d: d.pop(title), f"remove text '{title}'")
        return f"Removed '{title}'."
    return "Unknown action. Use save, copy, list or remove."


TOOL = {
    "name": "snippets",
    "description": (
        "Saves texts the user needs often and puts them on the clipboard: 'save my address as...', 'copy my address', "
        "'save what I copied as invoice footer'. Not for passwords. Older clipboard contents are clipboard_manager."
    ),
    "parameters": {"type": "OBJECT", "properties": {
        "action": {"type": "STRING", "description": "save | copy | list | remove"},
        "title": {"type": "STRING", "description": "Its short name, e.g. 'address'."},
        "text": {"type": "STRING", "description": "save: the exact text."},
        "from_clipboard": {"type": "BOOLEAN", "description": "save: take the text from the clipboard instead."},
    }, "required": ["action"]},
    "handler": snippets,
}
