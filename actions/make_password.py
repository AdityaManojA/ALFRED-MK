"""A strong random password, straight to the clipboard: never spoken, shown, logged or sent to the model."""
from __future__ import annotations

import secrets
import string
import threading

import pyperclip

from actions.clipboard_manager import is_sensitive_content

CLEAR_AFTER_S = 90
_SYMBOLS = "!#$%&*+-=?@_"


def _generate(length: int, symbols: bool) -> str:
    groups = [string.ascii_lowercase, string.ascii_uppercase, string.digits] + ([_SYMBOLS] if symbols else [])
    letters = "".join(groups)
    while True:
        pw = "".join(secrets.choice(letters) for _ in range(length))
        # The clipboard history skips what it recognises as a password, so only hand out ones it does.
        if all(set(g) & set(pw) for g in groups) and is_sensitive_content(pw):
            return pw


def _clear(pw: str) -> None:
    try:
        if pyperclip.paste() == pw:
            pyperclip.copy("")
    except pyperclip.PyperclipException:
        pass


def make_password(parameters: dict) -> str:
    p = parameters or {}
    try:
        length = min(max(int(p.get("length") or 20), 12), 32)
    except (TypeError, ValueError):
        length = 20
    pw = _generate(length, p.get("symbols") is not False)
    try:
        pyperclip.copy(pw)
    except pyperclip.PyperclipException as e:
        return f"I could not reach the clipboard: {e}"
    t = threading.Timer(CLEAR_AFTER_S, _clear, (pw,))
    t.daemon = True
    t.start()
    return (f"A new password of {length} characters is on the clipboard. I have not kept it: paste it and save it in the "
            f"password manager now. The clipboard is cleared in {CLEAR_AFTER_S} seconds.")


TOOL = {
    "name": "make_password",
    "description": "Makes a strong random password and puts it on the clipboard without showing it. Never invent one yourself.",
    "parameters": {"type": "OBJECT", "properties": {
        "length": {"type": "INTEGER", "description": "12 to 32. Default 20."},
        "symbols": {"type": "BOOLEAN", "description": "False if the site does not allow symbols."},
    }},
    "handler": make_password,
}
