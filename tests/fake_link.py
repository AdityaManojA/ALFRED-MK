"""FakeLink: a scriptable alfred.api.Link for session tests. Import as `import fake_link`.

It behaves like the real server where that matters: a text or mic send between
the first model output of a turn and TurnDone/Interrupted is a barge-in, and a
tool response for a cancelled, unknown or already answered call is a protocol
error. Both raise AssertionError and are also kept in `violations`, so a test
can assert `link.violations == []` even when the code under test swallowed the
raise.

    link = FakeLink()
    link.push(AudioChunk(b".."), TurnDone())      # events the session will receive
    link.push(LinkClosed("gone", 1011))           # an exception is raised from events()
    link.fail_connect.append(OSError("dns"))      # the next connect() raises this
    link.allow_barge_in = True                    # the next text send may interrupt (user text)
    link.sent                                     # [("text", "hi"), ("audio", b".."), ...]
"""
from __future__ import annotations

import asyncio
from typing import Any, AsyncIterator

from alfred.api import (AudioChunk, Interrupted, LinkClosed, LinkSetup, OutputText, ToolCall,
                        ToolCalls, ToolCancel, TurnDone)

_END = object()


class FakeLink:
    def __init__(self, *events: Any) -> None:
        self.sent: list[tuple] = []          # (kind, payload...) in send order, all connections
        self.setups: list[LinkSetup] = []
        self.fail_connect: list[BaseException] = []
        self.violations: list[str] = []
        self.allow_barge_in = False
        self.generating = False
        self.connected = False
        self.closes = 0
        self._live: set[str] = set()
        self._cancelled: set[str] = set()
        self._q: asyncio.Queue = asyncio.Queue()
        self._conn = 0
        self.push(*events)

    # ---- test side ----
    def push(self, *events: Any) -> None:
        """Queue server events; an exception instance is raised from events()."""
        for e in events:
            self._q.put_nowait(e)

    def of(self, kind: str) -> list[tuple]:
        return [s[1:] for s in self.sent if s[0] == kind]

    # ---- Link ----
    async def connect(self, setup: LinkSetup) -> None:
        self.setups.append(setup)
        if self.fail_connect:
            raise self.fail_connect.pop(0)
        self.connected, self.generating = True, False
        self._conn += 1
        self._live.clear()
        self._cancelled.clear()

    async def events(self) -> AsyncIterator[Any]:
        while True:
            e = await self._q.get()
            if isinstance(e, tuple) and e[0] is _END:
                if e[1] == self._conn:
                    return
                continue                     # the close of an earlier connection
            if isinstance(e, BaseException):
                self.connected = False
                raise e
            self._observe(e)
            yield e

    async def send_audio(self, pcm: bytes) -> None:
        self._send("audio", pcm, barge=True)

    async def end_audio(self) -> None:
        self._send("end_audio")

    async def send_text(self, text: str) -> None:
        self._send("text", text, barge=True)

    async def send_image(self, jpeg: bytes, note: str) -> None:
        # Client content too: a barge-in unless it directly follows its tool response.
        self._send("image", jpeg, note, barge=not (self.sent and self.sent[-1][0] == "tool"))

    async def send_tool_response(self, call: ToolCall, text: str,
                                 scheduling: str | None = None) -> None:
        if call.id in self._cancelled:
            self._fail(f"tool response for cancelled call {call.id} ({call.name})")
        if call.id not in self._live:
            self._fail(f"tool response for unknown or already answered call {call.id}")
        self._live.discard(call.id)
        self._send("tool", call.id, text, scheduling)

    async def close(self) -> None:
        self.closes += 1
        if self.connected:
            self.connected = False
            self._q.put_nowait((_END, self._conn))

    # ---- internals ----
    def _observe(self, e: Any) -> None:
        if isinstance(e, (AudioChunk, OutputText, ToolCalls)):
            self.generating = True
        elif isinstance(e, (TurnDone, Interrupted)):
            self.generating = False
        if isinstance(e, ToolCalls):
            self._live.update(c.id for c in e.calls)
        elif isinstance(e, ToolCancel):
            self._cancelled.update(e.ids)

    def _send(self, kind: str, *payload: Any, barge: bool = False) -> None:
        if not self.connected:
            raise LinkClosed("not connected")
        if barge and self.generating:
            if kind == "text" and self.allow_barge_in:
                self.allow_barge_in = False
                self.generating = False
                self._q.put_nowait(Interrupted())    # what the real server answers
            else:
                self._fail(f"{kind} sent while the model is generating (self-interruption)")
        self.sent.append((kind, *payload))

    def _fail(self, why: str) -> None:
        self.violations.append(why)
        raise AssertionError(why)
