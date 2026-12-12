"""A one-at-a-time confirmation gate for irreversible actions.

An action that would delete, terminate or otherwise cannot be undone parks
itself here instead of running straight away: :func:`request` shows a banner on
the HUD and holds the action until the user answers. The UI calls
:func:`resolve` when they press confirm or cancel; an unanswered request times
out and cancels itself. Only one request is live at a time, so a caller checks
:func:`pending_title` before raising a second banner.
"""
from __future__ import annotations

import threading
import time
from dataclasses import dataclass, field
from typing import Callable, Optional

TIMEOUT_SECONDS = 30.0


@dataclass
class _Pending:
    """A confirmation awaiting the user's answer: its key, title, detail and action."""
    key: str
    title: str
    detail: str
    action: Callable[[], object]
    on_confirm: Optional[Callable[[], object]] = None
    created: float = field(default_factory=time.monotonic)


_LOCK = threading.RLock()
_PENDING: Optional[_Pending] = None
_TIMER: Optional[threading.Timer] = None
_SHOW: Optional[Callable[[str, str], object]] = None
_HIDE: Optional[Callable[[], object]] = None
_LOG_CB: Optional[Callable[[str], object]] = None


def bind(show, hide, log) -> None:
    """Wire this module to the HUD. Called once from main.py at startup."""
    global _SHOW, _HIDE, _LOG_CB
    _SHOW, _HIDE, _LOG_CB = show, hide, log


def _log(msg: str) -> None:
    """Forward a message to the registered log callback, ignoring callback errors."""
    if _LOG_CB is None:
        return
    try:
        _LOG_CB(msg)
    except Exception:
        pass


def _cancel_timer_unlocked() -> None:
    global _TIMER
    if _TIMER is not None:
        _TIMER.cancel()
        _TIMER = None


def _on_timeout(key: str) -> None:
    with _LOCK:
        if _PENDING is None or _PENDING.key != key:
            return
    _log(f"Confirmation for '{key}' timed out — cancelled.")
    resolve(False)


def request(key: str, title: str, detail: str, run: Callable[[], object], *, on_confirm=None) -> str:
    """Park an irreversible action behind the on-screen gate.

    Replaces any outstanding request, shows the banner, arms the timeout and
    returns a short message telling the user how to answer.
    """
    global _PENDING, _TIMER
    with _LOCK:
        _cancel_timer_unlocked()
        _PENDING = _Pending(key=key, title=title, detail=detail, action=run, on_confirm=on_confirm)
        if _SHOW is not None:
            try:
                _SHOW(title, detail)
            except Exception:
                pass
        _TIMER = threading.Timer(TIMEOUT_SECONDS, _on_timeout, args=(key,))
        _TIMER.daemon = True
        _TIMER.start()
    _log(f"Awaiting confirmation: {title}")
    return f"{title} — confirm to proceed or cancel to abort."


def resolve(accepted: bool):
    """Called by the UI when the user presses CONFIRM or CANCEL."""
    global _PENDING
    with _LOCK:
        pending = _PENDING
        _PENDING = None
        _cancel_timer_unlocked()
    if _HIDE is not None:
        try:
            _HIDE()
        except Exception:
            pass
    if pending is None:
        return None
    if not accepted:
        _log(f"Cancelled: {pending.title}")
        return None
    _log(f"Confirmed: {pending.title}")
    result = None
    try:
        result = pending.action()
    except Exception as e:
        _log(f"Action failed: {e}")
        raise
    if pending.on_confirm is not None:
        try:
            pending.on_confirm()
        except Exception:
            pass
    return result


def pending_title() -> str:
    """'' when nothing is waiting. Lets an action avoid stacking two banners."""
    with _LOCK:
        return _PENDING.title if _PENDING is not None else ""
