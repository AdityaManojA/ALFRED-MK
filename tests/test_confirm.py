"""The confirmation gate: only a human click runs the parked action."""
from __future__ import annotations

import threading

from alfred.bus import ConfirmAnswered, ConfirmClosed, ConfirmRequested
from alfred.confirm import BUSY, NO_UI, PENDING, Confirm


class Timer:
    """A hand-fired one-shot timer."""
    made: list["Timer"] = []

    def __init__(self, delay: float, fn) -> None:
        self.delay, self.fn, self.started, self.cancelled = delay, fn, False, False
        Timer.made.append(self)

    def start(self) -> None:
        self.started = True

    def cancel(self) -> None:
        self.cancelled = True


def gate(fake_bus, said, **kw) -> Confirm:
    Timer.made = []
    fake_bus.subscribe(ConfirmRequested, lambda e: None)
    kw.setdefault("run_inline", True)
    return Confirm(fake_bus, announce=said.append, timer_factory=Timer, **kw)


def test_strings_are_exact():
    assert PENDING.format(title="X") == (
        "[CONFIRMATION_PENDING] I have put a confirmation on screen for: X. Say ONE short "
        "sentence telling the user to press Yes or No on screen. Do not say it is done and "
        "do not call this tool again.")
    assert BUSY.format(title="X") == ("There is already a confirmation waiting on screen for: X. "
                                      "Ask the user to answer that one first.")
    assert NO_UI == "I cannot do that without the on-screen confirmation, and no window is open."


def test_nothing_runs_before_yes(fake_bus):
    said, ran = [], []
    c = gate(fake_bus, said, timeout_s=30.0)
    out = c.request("kill_7", "Force-quit Notes", "Unsaved work is lost.",
                    lambda: ran.append(1) or "Closed Notes.")
    assert out == PENDING.format(title="Force-quit Notes")
    assert fake_bus.last(ConfirmRequested) == ConfirmRequested(
        "kill_7", "Force-quit Notes", "Unsaved work is lost.", 30.0)
    assert ran == [] and said == [] and c.pending_title() == "Force-quit Notes"
    assert Timer.made[0].started and Timer.made[0].delay == 30.0
    c.resolve("wrong_key", True)
    assert ran == [] and c.pending_title() == "Force-quit Notes"
    c.resolve("kill_7", True)
    assert ran == [1] and said == ["Closed Notes."] and c.pending_title() is None
    assert fake_bus.of(ConfirmClosed) == [ConfirmClosed("kill_7", "yes")]
    assert Timer.made[0].cancelled
    c.resolve("kill_7", True)                         # stale: the action never runs twice
    assert ran == [1] and len(fake_bus.of(ConfirmClosed)) == 1


def test_second_request_gets_busy_and_does_not_replace_the_first(fake_bus):
    said, ran = [], []
    c = gate(fake_bus, said)
    c.request("a", "Restart the computer", "", lambda: ran.append("a") or "Restarting.")
    out = c.request("b", "Send the email", "", lambda: ran.append("b") or "Sent.")
    assert out == BUSY.format(title="Restart the computer")
    assert len(fake_bus.of(ConfirmRequested)) == 1 and len(Timer.made) == 1
    c.resolve("b", True)
    assert ran == [] and c.pending_title() == "Restart the computer"
    c.resolve("a", True)
    assert ran == ["a"]
    assert c.request("b", "Send the email", "", lambda: "Sent.").startswith(
        "[CONFIRMATION_PENDING]")                     # free again after an answer


def test_no_never_runs_and_announces_cancelled(fake_bus):
    said, ran = [], []
    c = gate(fake_bus, said)
    c.request("k", "Shut down {now}", "", lambda: ran.append(1) or "x")
    fake_bus.publish(ConfirmAnswered("k", False))     # the banner's No button
    assert ran == [] and said == ["Cancelled: Shut down {now}."]
    assert fake_bus.last(ConfirmClosed) == ConfirmClosed("k", "no") and c.pending_title() is None


def test_yes_from_the_bus_runs_it(fake_bus):
    said, ran = [], []
    c = gate(fake_bus, said)
    c.request("k", "Turn Wi-Fi off", "", lambda: ran.append(1))
    fake_bus.publish(ConfirmAnswered("k", True))
    assert ran == [1] and said == ["Done."]


def test_expiry_never_runs_and_says_nothing(fake_bus):
    said, ran = [], []
    c = gate(fake_bus, said)
    c.request("k", "Restart", "", lambda: ran.append(1) or "x")
    first = Timer.made[0]
    first.fn()                                        # the one-shot timer fires
    assert ran == [] and said == [] and c.pending_title() is None
    assert fake_bus.of(ConfirmClosed) == [ConfirmClosed("k", "expired")]
    c.resolve("k", True)                              # a late click does nothing
    assert ran == []
    c.request("k", "Restart", "", lambda: ran.append(2) or "x")
    first.fn()                                        # a stale timer cannot expire the new one
    assert c.pending_title() == "Restart" and len(fake_bus.of(ConfirmClosed)) == 1


def test_cancel_all(fake_bus):
    said, ran = [], []
    c = gate(fake_bus, said)
    c.cancel_all()                                    # nothing pending: nothing published
    assert fake_bus.of(ConfirmClosed) == []
    c.request("k", "Restart", "", lambda: ran.append(1) or "x")
    c.cancel_all("no")
    assert fake_bus.of(ConfirmClosed) == [ConfirmClosed("k", "no")]
    assert ran == [] and said == [] and Timer.made[0].cancelled and c.pending_title() is None


def test_no_ui_without_a_subscriber(fake_bus):
    ran = []
    c = Confirm(fake_bus, timer_factory=Timer, run_inline=True)
    assert c.request("k", "Restart", "", lambda: ran.append(1) or "x") == NO_UI
    assert c.pending_title() is None and fake_bus.of(ConfirmRequested) == []
    c.resolve("k", True)
    assert ran == []


def test_a_failing_action_is_announced(fake_bus, monkeypatch):
    said = []
    c = gate(fake_bus, said)
    monkeypatch.setattr("alfred.log.get", lambda name: type("L", (), {
        "exception": staticmethod(lambda *a, **k: None)})())

    def boom() -> str:
        raise RuntimeError("disk is full")
    c.request("k", "Delete the folder", "", boom)
    c.resolve("k", True)
    assert said == ["That failed: disk is full"]


def test_accepted_action_runs_on_a_worker_thread_with_a_real_timer(fake_bus):
    done, where = threading.Event(), []
    fake_bus.subscribe(ConfirmRequested, lambda e: None)
    c = Confirm(fake_bus, timeout_s=60.0, announce=lambda text: (where.append(text), done.set()))
    c.request("k", "Restart", "", lambda: where.append(threading.current_thread().name) or "Ok.")
    c.resolve("k", True)
    assert done.wait(2.0)
    assert where == ["confirm", "Ok."]
    assert not [t for t in threading.enumerate() if isinstance(t, threading.Timer) and t.is_alive()
                and t.interval == 60.0]              # the default timer was cancelled


def test_the_tool_path_through_ctx_confirm(ctx, confirm, fake_session, fake_bus):
    ran = []
    out = ctx.confirm("kill_9", "Force-quit Mail", "Drafts may be lost.",
                      lambda: ran.append(1) or "Closed Mail.")
    assert out.startswith("[CONFIRMATION_PENDING]") and ran == []
    confirm.resolve("kill_9", True)
    assert ran == [1] and fake_session.said == [("Closed Mail.", {})]
