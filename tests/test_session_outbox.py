"""Outbox and AppPrompt, plus the FakeLink that W07's session tests rely on."""
from __future__ import annotations

import asyncio

import pytest

from alfred.api import (AudioChunk, Interrupted, LinkClosed, LinkSetup, OutputText, ToolCall,
                        ToolCalls, ToolCancel, TurnDone)
from alfred.session.outbox import AppPrompt, Outbox
from fake_link import FakeLink


def test_wire_text_exact():
    assert AppPrompt("Tea is ready.").wire_text() == (
        "[ANNOUNCE] Tell the user this now, in one short sentence: Tea is ready.")
    assert AppPrompt("build ok", tag="Background Task Result").wire_text() == (
        "[Background Task Result] build ok")
    p = AppPrompt("x")
    assert (p.tag, p.key, p.priority, p.ttl_s, p.tools_allowed, p.needs_awake) == (
        "ANNOUNCE", "", 5, 120.0, False, False)


def test_priority_then_age():
    o = Outbox()
    for text, prio in (("a", 5), ("b", 1), ("c", 5), ("d", 0), ("e", 1)):
        o.put(AppPrompt(text, priority=prio), 0)
    assert [o.pop_ready(1, awake=True).text for _ in range(5)] == ["d", "b", "e", "a", "c"]
    assert o.pop_ready(1, awake=True) is None and len(o) == 0


def test_same_key_replaces_and_empty_key_does_not():
    o = Outbox()
    o.put(AppPrompt("cpu 91%", key="cpu"), 0)
    o.put(AppPrompt("other"), 1)
    o.put(AppPrompt("cpu 97%", key="cpu"), 2)
    o.put(AppPrompt("other"), 3)
    assert len(o) == 3
    assert [o.pop_ready(4, awake=True).text for _ in range(3)] == ["other", "cpu 97%", "other"]


def test_ttl_expiry_never_spoken_late():
    o = Outbox()
    o.put(AppPrompt("old", ttl_s=10), 0)
    o.put(AppPrompt("fresh", ttl_s=100), 0)
    assert o.expired(10) == []               # exactly at the ttl is still good
    assert o.pop_ready(10.5, awake=True).text == "fresh"
    assert o.pop_ready(10.5, awake=True) is None and len(o) == 1   # expired: not handed out
    assert [p.text for p in o.expired(10.5)] == ["old"]
    assert len(o) == 0 and o.expired(11) == []
    o.put(AppPrompt("k", key="k", ttl_s=10), 0)
    o.put(AppPrompt("k2", key="k", ttl_s=10), 8)    # a replacement gets a fresh ttl
    assert o.expired(15) == [] and o.pop_ready(15, awake=True).text == "k2"


def test_cap_drops_lowest_priority_oldest():
    o = Outbox()
    for i in range(8):
        o.put(AppPrompt(f"p{i}", priority=5 if i in (2, 6) else 1), i)
    assert o.dropped() == []
    o.put(AppPrompt("urgent", priority=0), 9)
    assert len(o) == 8
    assert [p.text for p in o.dropped()] == ["p2"]
    assert o.dropped() == []                 # handed out once
    assert o.pop_ready(10, awake=True).text == "urgent"
    small = Outbox(cap=1)
    small.put(AppPrompt("keep", priority=1), 0)
    small.put(AppPrompt("lose", priority=9), 1)     # the newcomer can be the one dropped
    assert [p.text for p in small.dropped()] == ["lose"] and len(small) == 1
    # an expired prompt gives up its slot before any live one does
    o = Outbox(cap=2)
    o.put(AppPrompt("dead", priority=0, ttl_s=1), 0)
    o.put(AppPrompt("low", priority=9), 0)
    o.put(AppPrompt("mid", priority=5), 5)
    assert [p.text for p in o.dropped()] == ["dead"] and len(o) == 2


def test_hold_and_needs_awake():
    o = Outbox()
    o.put(AppPrompt("awake only", priority=0, needs_awake=True), 0)
    o.put(AppPrompt("any time"), 0)
    o.hold(5)
    o.hold(3)                                # a shorter hold never shortens a longer one
    assert o.pop_ready(4.9, awake=True) is None and len(o) == 2
    assert o.pop_ready(5, awake=False).text == "any time"
    assert o.pop_ready(5, awake=False) is None
    assert o.pop_ready(5, awake=True).text == "awake only"


# ---- FakeLink ----
SETUP = LinkSetup(api_key="k", system_prompt="p", tools=[])
CALL = ToolCall("c1", "get_time", {})


def run(coro):
    return asyncio.run(coro)


async def take(link: FakeLink, n: int) -> list:
    out = []
    async for e in link.events():
        out.append(e)
        if len(out) == n:
            break
    return out


def test_fake_link_records_sends():
    async def go():
        link = FakeLink()
        with pytest.raises(LinkClosed):
            await link.send_text("too early")
        await link.connect(SETUP)
        await link.send_audio(b"aa")
        await link.end_audio()
        await link.send_text("hello")
        await link.send_image(b"jpg", "[IMAGE SOURCE: WEBCAM]")
        return link
    link = run(go())
    assert link.sent == [("audio", b"aa"), ("end_audio",), ("text", "hello"),
                         ("image", b"jpg", "[IMAGE SOURCE: WEBCAM]")]
    assert link.of("text") == [("hello",)] and link.setups == [SETUP] and not link.violations


@pytest.mark.parametrize("first", [AudioChunk(b"x"), OutputText("hi"), ToolCalls((CALL,))])
@pytest.mark.parametrize("end", [TurnDone(), Interrupted()])
def test_fake_link_raises_on_self_interruption(first, end):
    async def go():
        link = FakeLink(first)
        await link.connect(SETUP)
        await link.send_text("before the model starts is fine")
        await take(link, 1)
        with pytest.raises(AssertionError):
            await link.send_text("[ANNOUNCE] barge")
        with pytest.raises(AssertionError):
            await link.send_audio(b"mic")
        await link.end_audio()               # not activity: allowed
        assert len(link.violations) == 2 and len(link.sent) == 2
        link.push(end)
        await take(link, 1)
        await link.send_text("after")
        await link.send_audio(b"mic")
    run(go())


def test_fake_link_tool_responses():
    async def go():
        link = FakeLink(ToolCalls((CALL, ToolCall("c2", "x", {}))), ToolCancel(("c2",)))
        await link.connect(SETUP)
        await take(link, 2)
        await link.send_tool_response(CALL, "It is noon.", "SILENT")
        for bad in (CALL, ToolCall("c2", "x", {}), ToolCall("zz", "x", {})):
            with pytest.raises(AssertionError):     # answered twice, cancelled, unknown
                await link.send_tool_response(bad, "late")
        assert link.of("tool") == [("c1", "It is noon.", "SILENT")]
        assert len(link.violations) == 3
    run(go())


def test_fake_link_script_errors_barge_in_and_close():
    async def go():
        link = FakeLink()
        link.fail_connect.append(OSError("dns"))
        with pytest.raises(OSError):
            await link.connect(SETUP)
        await link.connect(SETUP)
        link.push(AudioChunk(b"x"))
        await take(link, 1)
        link.allow_barge_in = True           # typed user text may cut the model off
        await link.send_text("stop")
        assert await take(link, 1) == [Interrupted()] and not link.violations
        link.push(LinkClosed("gone", 1011))
        with pytest.raises(LinkClosed) as e:
            await take(link, 1)
        assert e.value.code == 1011
        await link.connect(SETUP)            # the same object reconnects
        await link.close()
        assert await take(link, 1) == [] and link.closes == 1 and len(link.setups) == 3
        await link.connect(SETUP)
        await link.close()                   # closed while nobody was reading events()
        await link.connect(SETUP)
        link.push(TurnDone())                # the stale close must not end the new connection
        assert await take(link, 1) == [TurnDone()]
    run(go())


def test_fake_link_image_is_a_barge_in_unless_it_follows_its_tool_response():
    async def go():
        link = FakeLink(ToolCalls((CALL,)), AudioChunk(b"x"))
        await link.connect(SETUP)
        await take(link, 1)
        await link.send_tool_response(CALL, "[VISION_ACTIVE]")
        await link.send_image(b"jpg", "n")   # same turn as its response: fine
        await take(link, 1)
        with pytest.raises(AssertionError):
            await link.send_image(b"jpg", "n")
        assert len(link.of("image")) == 1 and len(link.violations) == 1
    run(go())
