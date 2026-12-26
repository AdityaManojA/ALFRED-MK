"""Why a connection ended, and when to try again. Pure; never imports google.genai."""
from __future__ import annotations

import random
import re
from collections import deque
from dataclasses import dataclass
from enum import Enum
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from alfred.tunables import Tunables


class FailureKind(Enum):
    VOLUNTARY = 0
    SERVER_REFRESH = 1
    RESUME_REJECTED = 2
    CONFIG_REJECTED = 3
    POLICY = 4
    AUTH = 5
    NETWORK = 6
    UNKNOWN = 7


MAX_TIER = 2
# A close code in text counts only where a websocket or SDK error puts it ("received 1011
# (internal error)", "1008 None. ..."), never a bare number ("timed out after 1000 ms").
_CODE = re.compile(r"(?:received|sent|code|closed?)[ :=]*(1\d{3})\b|^\s*(1\d{3})\b")
_AUTH = re.compile(r"api[ _-]?key|unauthenticated|permission[ _]denied")
_HANDLE = re.compile(r"resum|session[ _]?handle|session (was |is |has )?(not found|expired)"
                     r"|\bhandle\b.*\b(invalid|expired|not found|unknown)"
                     r"|\b(invalid|expired|unknown)\b.*\bhandle\b")
_CONFIG = re.compile(r"invalid[ _]argument|unknown name|invalid json payload|unsupported")
_NET_TYPE = re.compile(r"timeout|connect|ssl|dns|gaierror|network|incompleteread|websocket", re.I)
_NET_TEXT = re.compile(r"connection (reset|aborted|refused|closed)|broken pipe|timed out"
                       r"|name resolution|getaddrinfo|no close frame|unreachable")


def classify(exc: BaseException | None, *, voluntary: bool = False) -> FailureKind:
    """ARCHITECTURE 7.1. Reads LinkClosed.code/.reason, the text and the type names."""
    if voluntary:
        return FailureKind.VOLUNTARY
    if exc is None:                         # the stream simply ended: a clean close
        return FailureKind.SERVER_REFRESH
    text = f"{getattr(exc, 'reason', '')} {exc}".lower()
    code = getattr(exc, "code", None)
    if not isinstance(code, int):
        found = _CODE.search(text)
        code = int(found.group(1) or found.group(2)) if found else None
    if code in (401, 403) or _AUTH.search(text):
        return FailureKind.AUTH
    if _HANDLE.search(text):
        return FailureKind.RESUME_REJECTED
    if code in (1000, 1001) or "go_away" in text or "goaway" in text:
        return FailureKind.SERVER_REFRESH
    if code == 1011 or (code == 1008 and "policy" in text) or "internal error" in text:
        return FailureKind.POLICY
    if code in (1007, 1008, 400) or _CONFIG.search(text):
        return FailureKind.CONFIG_REJECTED
    names = " ".join(c.__name__ for c in type(exc).__mro__)
    if (code == 1006 or isinstance(exc, (OSError, TimeoutError, EOFError))
            or _NET_TYPE.search(names) or _NET_TEXT.search(text)):
        return FailureKind.NETWORK
    return FailureKind.UNKNOWN


@dataclass(frozen=True)
class Decision:
    delay_s: float
    drop_handle: bool = False
    lower_tier: bool = False
    needs_setup: bool = False
    offline_hold: bool = False


class ReconnectPolicy:
    def __init__(self, t: "Tunables", *, rng: Any = None) -> None:
        self.t = t
        self.tier = 0                       # remembered for the process, never raised again
        self._rng = rng or random.Random()
        self._fails = 0                     # backoff exponent
        self._resume_rejected = False       # the free retry was used
        self._connected_at: float | None = None
        self._attempts: deque[float] = deque()
        self._hold_s = t.storm_hold_s

    def on_connect_attempt(self, now: float) -> None:
        self._attempts.append(now)

    def on_connected(self, now: float) -> None:
        self._connected_at = now

    def on_closed(self, kind: FailureKind, now: float) -> Decision:
        t, K = self.t, FailureKind
        lived = self._connected_at is not None and now - self._connected_at >= t.lived_reset_s
        self._connected_at = None
        if lived:                           # only a connection that lasted clears the history
            self._fails, self._resume_rejected, self._hold_s = 0, False, t.storm_hold_s
        if kind is K.AUTH:
            return Decision(0.0, needs_setup=True)
        drop = lower = False
        if kind in (K.VOLUNTARY, K.SERVER_REFRESH):
            delay = 0.0
        elif kind is K.RESUME_REJECTED:
            drop = True
            delay = self._backoff() if self._resume_rejected else 0.0
            self._resume_rejected = True
        elif kind is K.CONFIG_REJECTED:
            # A stale resume handle is rejected with the same codes, so it never survives.
            delay, drop = 4 * t.backoff_base_s, True    # 2 s
            # Only a rejected setup costs a tier: legacy saw plain 1008 closes on idle
            # sessions, and those must not strip proactive audio for the whole process.
            if not lived:
                lower = self.tier < MAX_TIER
                self.tier = min(self.tier + 1, MAX_TIER)
        elif kind is K.POLICY:
            delay, drop = t.policy_delay_s, True
        else:
            delay = self._backoff()
        while self._attempts and now - self._attempts[0] >= t.storm_window_s:
            self._attempts.popleft()
        if len(self._attempts) >= t.storm_connects:
            self._attempts.clear()
            delay = max(delay, self._hold_s)
            self._hold_s = min(self._hold_s * 2, t.storm_hold_cap_s)
            return Decision(delay, drop, lower, offline_hold=True)
        return Decision(delay, drop, lower)

    def retry_now(self) -> None:
        """RetryRequested: the user asked, so the next connect starts a clean window."""
        self._attempts.clear()

    def _backoff(self) -> float:
        t = self.t
        base = min(t.backoff_base_s * 2 ** min(self._fails, 30), t.backoff_cap_s)
        self._fails += 1
        return base * (1 + t.backoff_jitter * (2 * self._rng.random() - 1))
