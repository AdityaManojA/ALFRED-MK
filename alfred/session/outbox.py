"""Outbox: app prompts waiting for the conversation to be idle. Pure; takes `now`."""
from __future__ import annotations

from dataclasses import dataclass


@dataclass(frozen=True)
class AppPrompt:
    text: str
    tag: str = "ANNOUNCE"
    key: str = ""
    priority: int = 5           # 0 = most urgent
    ttl_s: float = 120.0
    tools_allowed: bool = False
    needs_awake: bool = False

    def wire_text(self) -> str:
        if self.tag == "ANNOUNCE":
            return f"[ANNOUNCE] Tell the user this now, in one short sentence: {self.text}"
        return f"[{self.tag}] {self.text}"


class Outbox:
    def __init__(self, *, cap: int = 8) -> None:
        self._cap = cap
        self._items: list[tuple[AppPrompt, float]] = []    # (prompt, put time), oldest first
        self._dropped: list[AppPrompt] = []
        self._hold_until = 0.0

    def put(self, p: AppPrompt, now: float) -> None:
        """Same non-empty key replaces. Over the cap, the lowest-priority oldest prompt
        goes to dropped()."""
        if p.key:
            self._items = [it for it in self._items if it[0].key != p.key]
        self._items.append((p, now))
        if len(self._items) > self._cap:
            worst = max(it[0].priority for it in self._items)
            victim = next((it for it in self._items if now - it[1] > it[0].ttl_s), None) or next(
                it for it in self._items if it[0].priority == worst)   # a dead one goes first
            self._items.remove(victim)
            self._dropped.append(victim[0])

    def pop_ready(self, now: float, *, awake: bool) -> AppPrompt | None:
        """Most urgent, then oldest. Skips needs_awake prompts while asleep and leaves
        expired ones for expired()."""
        if now < self._hold_until:
            return None
        ready = [it for it in self._items
                 if now - it[1] <= it[0].ttl_s and (awake or not it[0].needs_awake)]
        if not ready:
            return None
        best = min(ready, key=lambda it: it[0].priority)   # min keeps the first: the oldest
        self._items.remove(best)
        return best[0]

    def expired(self, now: float) -> list[AppPrompt]:
        """Removes and returns the prompts past their ttl."""
        old = [it for it in self._items if now - it[1] > it[0].ttl_s]
        self._items = [it for it in self._items if it not in old]
        return [it[0] for it in old]

    def dropped(self) -> list[AppPrompt]:
        """Removes and returns the prompts pushed out by the cap."""
        out, self._dropped = self._dropped, []
        return out

    def hold(self, until: float) -> None:
        self._hold_until = max(self._hold_until, until)

    def __len__(self) -> int:
        return len(self._items)
