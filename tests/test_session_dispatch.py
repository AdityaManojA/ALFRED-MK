"""Dispatcher rules D1-D8: the tool-call loop guard."""
from __future__ import annotations

import threading

import pytest

from alfred.api import ToolCall
from alfred.session.dispatch import Dispatcher
from alfred.tools import Registry, ToolContext, ToolResult, ToolSpec
from alfred.tunables import Tunables

T = Tunables()


class Rig:
    def __init__(self) -> None:
        self.registry = Registry()
        self.runs: list[tuple[str, dict]] = []
        self.ctxs: list[ToolContext] = []
        self.late: list[tuple[str, str]] = []
        self.late_seen = threading.Event()
        self.d = Dispatcher(self.registry, self.make_ctx, T, on_late_result=self.on_late)
        self._n = 0

    def make_ctx(self) -> ToolContext:
        self.ctxs.append(ToolContext(None, None, None, None))
        return self.ctxs[-1]

    def on_late(self, name: str, text: str) -> None:
        self.late.append((name, text))
        self.late_seen.set()

    def add(self, name: str, fn=None, **kw) -> None:
        def default(args: dict, ctx: ToolContext) -> str:
            return f"{name} result {len(self.runs)}"

        def wrapped(args: dict, ctx: ToolContext):
            self.runs.append((name, args))
            return (fn or default)(args, ctx)
        self.registry.add(ToolSpec(name, "d", kw.pop("params", {"q": {"type": "STRING"}}), (),
                                   wrapped, **kw))

    def call(self, name: str, args: dict | None = None, *, epoch: int = 1, **kw):
        self._n += 1
        return self.d.run(ToolCall(f"id{self._n}", name, args or {}), epoch=epoch, **kw)


@pytest.fixture
def rig() -> Rig:
    return Rig()


def test_d1_unknown_tool(rig):
    r = rig.call("nope")
    assert (r.text, r.scheduling, r.result, r.executed) == ("Unknown tool: nope", None, None, False)
    assert rig.d.suppressed_streak() == 1


def test_d2_tools_not_allowed_during_app_prompt(rig):
    rig.add("daily_brief")
    r = rig.call("daily_brief", tools_allowed=False)
    assert r.text == "[ALREADY_DONE] No tool is needed for this. Just say it to the user."
    assert (r.scheduling, r.executed, rig.runs) == ("SILENT", False, [])
    assert rig.call("daily_brief").executed  # and it did not use up the real call


def test_daily_brief_loop_is_cut(rig):
    """The legacy bug: the result read like an instruction and the model called again."""
    rig.add("daily_brief", lambda a, c: "Three meetings today and rain at four.",
            once_per_request=True, scheduling="WHEN_IDLE")
    first = rig.call("daily_brief", {"mode": "morning"})
    assert first.executed and first.scheduling == "WHEN_IDLE"
    assert first.result == ToolResult("Three meetings today and rain at four.")
    for args in ({"mode": "morning"}, {"mode": "evening"}, {}):      # keyed by name alone
        again = rig.call("daily_brief", args)
        assert not again.executed and again.scheduling == "SILENT" and again.result is None
        assert again.text == ("[ALREADY_DONE] daily_brief already ran for this request. "
                              "Result: Three meetings today and rain at four.")
    assert len(rig.runs) == 1
    assert rig.d.suppressed_streak() == 3 == T.suppressed_before_reset
    rig.d.reset_streak()
    assert rig.d.suppressed_streak() == 0


def test_d3_new_epoch_clears_the_ledger(rig):
    rig.add("daily_brief", once_per_request=True)
    assert rig.call("daily_brief", epoch=1).executed
    assert not rig.call("daily_brief", epoch=1).executed
    assert rig.call("daily_brief", epoch=2).executed     # the user asked again
    assert not rig.call("daily_brief", epoch=2).executed
    assert len(rig.runs) == 2


def test_d5_identical_args_are_normalised(rig):
    rig.add("web_search")
    assert rig.call("web_search", {"q": "Weather in Pune", "n": 3}).executed
    same = rig.call("web_search", {"n": 3, "q": "  weather in pune "})
    assert not same.executed and same.text.startswith("[ALREADY_DONE]")
    assert rig.call("web_search", {"q": "weather in delhi", "n": 3}).executed   # different call
    assert rig.call("web_search", {"q": "weather in pune", "n": 4}).executed
    assert len(rig.runs) == 3


def test_d5_result_is_cut_to_300_chars(rig):
    rig.add("reader", lambda a, c: "x" * 900)
    rig.call("reader")
    again = rig.call("reader")
    assert again.text.endswith("Result: " + "x" * 300)


def test_repeat_n_is_honoured(rig):
    rig.add("volume_up", repeat=3)
    replies = [rig.call("volume_up", {"q": "up"}) for _ in range(5)]
    assert [r.executed for r in replies] == [True, True, True, False, False]
    assert len(rig.runs) == 3
    assert replies[3].text.startswith("[ALREADY_DONE] volume_up already ran")
    assert replies[3].text.endswith("Result: volume_up result 3")    # the latest result


def test_d4_cap_per_epoch(rig):
    rig.add("lookup")
    replies = [rig.call("lookup", {"q": str(i)}) for i in range(14)]
    assert [r.executed for r in replies] == [True] * 12 + [False] * 2
    assert replies[12].text == ("[ALREADY_DONE] Too many tool calls for one request. "
                                "Answer the user with what you have.")
    assert replies[12].scheduling is None    # he should speak, not stay silent
    assert len(rig.runs) == T.calls_per_epoch == 12
    assert rig.call("lookup", {"q": "new"}, epoch=2).executed


def test_d7_scheduling(rig):
    rig.add("plain")
    rig.add("idle", scheduling="WHEN_IDLE")
    rig.add("quiet", lambda a, c: ToolResult("Saved.", silent=True, quiet_s=2.0),
            scheduling="WHEN_IDLE")
    assert rig.call("plain").scheduling is None
    assert rig.call("idle").scheduling == "WHEN_IDLE"
    r = rig.call("quiet")
    assert r.scheduling == "SILENT" and r.result.quiet_s == 2.0 and r.text == "Saved."


def test_d8_streak_counts_consecutive_suppressions(rig):
    rig.add("a")
    rig.add("b")
    rig.call("a")
    assert rig.d.suppressed_streak() == 0
    rig.call("a"); rig.call("nope")
    assert rig.d.suppressed_streak() == 2
    rig.call("b")                            # an executed call resets it
    assert rig.d.suppressed_streak() == 0
    rig.call("a"); rig.call("b"); rig.call("a")
    assert rig.d.suppressed_streak() == 3


def test_tool_errors_are_text_and_never_raise(rig):
    def boom(args, ctx):
        raise RuntimeError("disk on fire")
    rig.add("boom", boom)
    rig.add("needs", params={"q": {"type": "STRING"}})
    r = rig.call("boom")
    assert r.executed and r.text == "Tool 'boom' failed: disk on fire"
    rig.d._make_ctx = lambda: 1 / 0          # even a broken context factory
    r = rig.call("needs")
    assert not r.executed and r.text.startswith("Tool 'needs' failed")


def test_each_call_gets_a_fresh_context(rig):
    rig.add("a")
    rig.call("a", {"q": "1"}); rig.call("a", {"q": "2"})
    assert len(rig.ctxs) == 2 and rig.ctxs[0] is not rig.ctxs[1]


def test_d6_timeout_then_late_result(rig):
    release = threading.Event()

    def slow(args, ctx):
        release.wait(2)
        return "Build finished."
    rig.add("build", slow, timeout_s=0.02, scheduling="WHEN_IDLE")
    r = rig.call("build")
    assert r.text == "Still working on build. I will tell you when it is done."
    assert r.executed and r.result is None and rig.late == []
    again = rig.call("build")                # the model must not start it twice meanwhile
    assert not again.executed and "It is still running." in again.text
    release.set()
    assert rig.late_seen.wait(2)
    assert rig.late == [("build", "Build finished.")]
    assert "Result: Build finished." in rig.call("build").text
    assert len(rig.runs) == 1


def test_fast_tool_has_no_late_result(rig):
    rig.add("fast", timeout_s=1.0)
    assert rig.call("fast").executed and rig.late == []


def test_cancel_sets_ctx_cancel_and_drops_the_late_result(rig):
    started, finished = threading.Event(), threading.Event()

    def slow(args, ctx):
        started.set()
        ctx.cancel.wait(2)
        finished.set()
        return "cancelled work"
    rig.add("slow", slow, timeout_s=0.02)
    r = rig.d.run(ToolCall("the-id", "slow", {}), epoch=1)
    assert r.text.startswith("Still working on slow")
    assert started.wait(1) and not rig.ctxs[0].cancel.is_set()
    rig.d.cancel("unknown-id")               # harmless
    rig.d.cancel("the-id")
    assert finished.wait(2)
    for th in threading.enumerate():
        if th.name == "tool-slow":
            th.join(2)
    assert rig.late == []                    # nobody is told about a cancelled call
    rig.d.cancel("the-id")                   # finished calls are forgotten


def test_call_cancelled_while_queued_never_runs(rig):
    """ToolCancel can arrive before the pool starts the call: it must not send that message."""
    rig.add("send_message")
    rig.d.cancel("id1")
    r = rig.call("send_message", {"q": "hi"})
    assert (r.executed, r.result, rig.runs) == (False, None, [])
    assert rig.d.suppressed_streak() == 0    # the user stopped it; that is not a loop
    assert rig.call("send_message", {"q": "hi"}).executed       # the id is forgotten, not the tool


def test_context_failure_is_reported_and_remembered():
    reg = Registry()
    reg.add(ToolSpec("t", "d", {}, (), lambda a, c: "ok"))
    d = Dispatcher(reg, lambda: 1 / 0, T)
    r = d.run(ToolCall("a", "t", {}), epoch=1)
    assert not r.executed and r.text == "Tool 't' failed: division by zero"
    again = d.run(ToolCall("b", "t", {}), epoch=1)
    assert "Result: Tool 't' failed: division by zero" in again.text
