"""Clipboard history: one file, newest first, numbered from 1 everywhere."""
from __future__ import annotations

import hashlib
import re
from datetime import datetime

from alfred import paths, store
from alfred.tools import B, I, S, ToolContext, ToolError, arg_bool, arg_int, arg_str, tool

MAX_ITEMS = 50
_PASSWORD_APPS = ("1password", "bitwarden", "keepass", "lastpass", "dashlane", "nordpass",
                  "authenticator", "keychain", "roboform", "enpass")
_SECRETS = re.compile(
    r"\bgh[po]_[A-Za-z0-9_]{36}|\bsk-[A-Za-z0-9_-]{20,}|\bAIza[A-Za-z0-9_-]{20,}"
    r"|\bxox[baprs]-[A-Za-z0-9_-]{10,}|-----BEGIN (?:[A-Z]+ )?PRIVATE KEY-----")
_CODE = ("def ", "class ", "import ", "function ", "const ", "let ", "var ", "SELECT ")
_SECRET_NOTE = "That looks like a password or key, so I did not keep it in the history."


def is_sensitive(text: str, ctx: ToolContext) -> bool:
    """True for key-shaped text, a stored secret, or anything copied in a password manager."""
    source = " ".join(ctx.platform.frontmost() or ()).lower()
    return (not text.strip() or bool(_SECRETS.search(text))
            or any(app in source for app in _PASSWORD_APPS)
            or any(len(v) >= 8 and v in text for v in ctx.config.secret_values()))


def _kind(text: str) -> str:
    s = text.strip()
    if re.fullmatch(r"https?://\S+", s):
        return "url"
    if re.fullmatch(r"[\w.-]+@[\w.-]+\.\w+", s):
        return "email"
    return "code" if any(mark in s for mark in _CODE) else "text"


def history() -> list[dict]:
    """Stored items, newest first. Entries that are not items are skipped."""
    return [i for i in store.load_file(paths.clipboard_file(), [])
            if isinstance(i, dict) and isinstance(i.get("text"), str)]


def remember(text: str, ctx: ToolContext) -> bool:
    """Put text at the top of the history. False when it is a secret and was not kept."""
    if is_sensitive(text, ctx):
        return False
    now = datetime.now()
    item = {"id": f"clip_{now:%Y%m%d_%H%M%S}_{hashlib.md5(text.encode()).hexdigest()[:6]}",
            "text": text, "preview": " ".join(text.split())[:80], "type": _kind(text),
            "timestamp": now.isoformat(timespec="seconds"), "char_count": len(text),
            "word_count": len(text.split()), "source_app": (ctx.platform.frontmost() or ("",))[0]}

    def edit(items: list) -> None:
        kept = [i for i in items if isinstance(i, dict) and i.get("text") != text]
        for i in kept:
            i.pop("embedding", None)        # legacy 384-float vectors; nothing reads them
        items[:] = [item, *kept][:MAX_ITEMS]
    store.change_file(paths.clipboard_file(), [], edit)
    return True


def _clipboard(text: str | None = None) -> str:
    """Read the system clipboard, or write it when text is given."""
    try:
        import pyperclip
        if text is None:
            return pyperclip.paste() or ""
        pyperclip.copy(text)
        return text
    except Exception:
        raise ToolError("I could not reach the clipboard.") from None


def _sync(ctx: ToolContext) -> list[dict]:
    """History after taking in whatever is on the clipboard now (there is no listener)."""
    try:
        current = _clipboard()
    except ToolError:
        current = ""
    items = history()
    if current.strip() and not (items and items[0]["text"] == current):
        remember(current, ctx)
        items = history()
    return items


def _listing(numbered: list[tuple[int, dict]]) -> str:
    return "\n".join(f"{n}. {i.get('preview') or i['text'][:80]}" for n, i in numbered)


_MANAGER = {"recent": "recent", "get_recent": "recent", "list": "recent", "search": "search",
            "find": "search", "paste": "paste", "select": "paste", "restore": "paste",
            "copy": "copy", "add": "copy"}


@tool(name="clipboard_manager",
      description="Clipboard history kept between sessions. recent lists the newest items, "
                  "search finds text in older ones, paste puts an item back on the clipboard "
                  "(item 1 is always the newest), copy puts new text on the clipboard.",
      params={"action": S("recent | search | paste | copy"),
              "count": I("How many recent items to list (default 3)"),
              "query": S("Text to look for in the history"),
              "index": S("Item number as listed (1 = newest) or an item id"),
              "text": S("Text for the copy action"),
              "auto_paste": B("Also paste the item into the focused app (default false)")},
      required=["action"])
def clipboard_manager(args: dict, ctx: ToolContext) -> str:
    action = _MANAGER.get(arg_str(args, "action").lower())
    if action == "copy":
        text = str(args.get("text") or "")
        if not text.strip():
            return "What should I copy?"
        _clipboard(text)
        return "Copied." if remember(text, ctx) else f"Copied. {_SECRET_NOTE}"
    if action == "recent":
        items = _sync(ctx)[:max(1, min(arg_int(args, "count", 3), MAX_ITEMS))]
        return _listing(list(enumerate(items, 1))) or "The clipboard history is empty."
    if action == "search":
        query = (arg_str(args, "query") or arg_str(args, "text")).lower()
        if not query:
            return "What should I look for?"
        hits = [(n, i) for n, i in enumerate(history(), 1) if query in i["text"].lower()]
        return _listing(hits[:5]) or f"Nothing in the clipboard history matches {query}."
    if action == "paste":
        items, target = history(), arg_str(args, "index") or arg_str(args, "id") or "1"
        if target.isdigit():
            n = int(target)
        else:
            n = next((k for k, i in enumerate(items, 1) if i.get("id") == target), 0)
        if not 1 <= n <= len(items):
            return f"There is no clipboard item {target}. The history has {len(items)} items."
        text = _clipboard(items[n - 1]["text"])
        if arg_bool(args, "auto_paste"):
            ctx.platform.paste_text(text)
            return f"Pasted item {n}."
        return f"Item {n} is on the clipboard."
    return "Unknown action. Use one of: recent, search, paste, copy."


_VIEW = {"show": "show", "list": "show", "history": "show", "clear": "clear", "wipe": "clear",
         "reset": "clear", "latest": "latest", "last": "latest", "current": "latest",
         "push": "push"}


@tool(name="clipboard_history",
      description="Simple view of the clipboard history. show lists the last items, latest "
                  "reads the newest one, clear empties the history, push adds text to it.",
      params={"action": S("show | clear | latest | push"),
              "text": S("Text to add to the history (push only)")},
      required=["action"])
def clipboard_history(args: dict, ctx: ToolContext) -> str:
    action = _VIEW.get(arg_str(args, "action").lower())
    if action == "clear":
        store.change_file(paths.clipboard_file(), [], lambda items: items.clear(),
                          "clear the clipboard history")
        return "The clipboard history is empty now."
    if action == "push":
        text = str(args.get("text") or "")
        if not text.strip():
            return "What should I add to the history?"
        return "Added to the clipboard history." if remember(text, ctx) else _SECRET_NOTE
    if action in ("show", "latest"):
        items = _sync(ctx)
        if not items:
            return "The clipboard history is empty."
        if action == "latest":
            return f"The newest clipboard item is: {items[0]['text'][:500]}"
        return _listing(list(enumerate(items[:10], 1)))
    return "Unknown action. Use one of: show, clear, latest, push."
