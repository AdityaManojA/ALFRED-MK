"""The one confirmation gate: a destructive action runs only after a human click."""
from __future__ import annotations

import threading
from typing import Any, Callable

from alfred import log
from alfred.bus import ConfirmAnswered, ConfirmClosed, ConfirmRequested

PENDING = ("[CONFIRMATION_PENDING] I have put a confirmation on screen for: {title}. "
           "Say ONE short sentence telling the user to press Yes or No on screen. "
           "Do not say it is done and do not call this tool again.")
BUSY = ("There is already a confirmation waiting on screen for: {title}. "
        "Ask the user to answer that one first.")
NO_UI = "I cannot do that without the on-screen confirmation, and no window is open."


def _timer(delay: float, fn: Callable[[], None]) -> threading.Timer:
    t = threading.Timer(delay, fn)
    t.daemon = True
    return t


class Confirm:
    """One pending confirmation at a time. Only a human click runs the action."""
    def __init__(self, bus: Any, *, timeout_s: float = 90.0,
                 announce: Callable[[str], None] | None = None,
                 timer_factory: Callable[[float, Callable[[], None]], Any] | None = None,
                 run_inline: bool = False) -> None:
        """Subscribes to ConfirmAnswered. timer_factory(delay, fn) -> object with
        .start()/.cancel() (default threading.Timer; one-shot, not a poll).
        run_inline=True (tests) runs the accepted action on the calling thread."""
        self._bus = bus
        self._timeout_s = timeout_s
        self._announce = announce
        self._timer_factory = timer_factory or _timer
        self._run_inline = run_inline
        self._lock = threading.Lock()
        self._pending: tuple[str, str, Callable[[], str], Any] | None = None
        bus.subscribe(ConfirmAnswered, lambda e: self.resolve(e.key, e.accepted))

    def request(self, key: str, title: str, detail: str, run: Callable[[], str]) -> str:
        """Returns immediately. NO_UI when nobody subscribes to ConfirmRequested;
        BUSY when another one is pending (the old one is NOT replaced); else publishes
        ConfirmRequested(key, title, detail, timeout_s) and returns PENDING."""
        if not self._bus.has_subscribers(ConfirmRequested):
            return NO_UI
        with self._lock:
            if self._pending is not None:
                return BUSY.format(title=self._pending[1])
            # The timer closes over its own entry, so a late one cannot expire a newer request.
            timer = self._timer_factory(self._timeout_s, lambda: self._expire(timer))
            self._pending = (key, title, run, timer)
        timer.start()
        self._bus.publish(ConfirmRequested(key, title, detail, self._timeout_s))
        return PENDING.format(title=title)

    def pending_title(self) -> str | None:
        with self._lock:
            return self._pending[1] if self._pending else None

    def resolve(self, key: str, accepted: bool) -> None:
        """Wrong or stale key: ignored. No: ConfirmClosed(key, 'no'), announce
        'Cancelled: <title>.'. Yes: ConfirmClosed(key, 'yes'), then run() on a worker
        thread; its returned sentence (or 'That failed: <error>') goes to announce."""
        taken = self._take(lambda p: p[0] == key)
        if taken is None:
            return
        _, title, run, _ = taken
        self._bus.publish(ConfirmClosed(key, "yes" if accepted else "no"))
        if not accepted:
            self._say(f"Cancelled: {title}.")
        elif self._run_inline:
            self._run(run)
        else:
            threading.Thread(target=self._run, args=(run,), name="confirm", daemon=True).start()

    def cancel_all(self, outcome: str = "expired") -> None:
        taken = self._take(lambda p: True)
        if taken is not None:
            self._bus.publish(ConfirmClosed(taken[0], outcome))

    def _take(self, match: Callable[[tuple], bool]) -> tuple | None:
        with self._lock:
            taken = self._pending
            if taken is None or not match(taken):
                return None
            self._pending = None
        taken[3].cancel()
        return taken

    def _expire(self, timer: Any) -> None:
        taken = self._take(lambda p: p[3] is timer)
        if taken is not None:
            self._bus.publish(ConfirmClosed(taken[0], "expired"))

    def _run(self, run: Callable[[], str]) -> None:
        try:
            text = str(run() or "Done.")
        except Exception as e:  # the action failed after the click; the user must hear it
            log.get(__name__).exception("confirmed action failed")
            text = f"That failed: {e}"
        self._say(text)

    def _say(self, text: str) -> None:
        try:
            if self._announce is not None:
                self._announce(text)
        except Exception:
            log.get(__name__).exception("confirm announce failed")
