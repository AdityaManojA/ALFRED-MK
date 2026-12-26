"""schedule_task, reminder and timer."""
from __future__ import annotations

import datetime as dt
from pathlib import Path

import pytest

import alfred.tools.schedule as mod
from alfred.services.scheduler import TaskScheduler

NOW = dt.datetime(2026, 3, 10, 9, 0, 0)


@pytest.fixture(autouse=True)
def _fixed(monkeypatch, services):
    monkeypatch.setattr(mod, "_now", lambda: NOW)
    services.scheduler = TaskScheduler(now=lambda: NOW)
    mod._timers.clear()
    mod._watch.clear()
    yield
    mod._timers.clear()
    mod._watch.clear()


@pytest.mark.parametrize("name", ["schedule_task", "reminder", "timer"])
def test_schema_parity(assert_matches_legacy, name):
    assert_matches_legacy(name)


@pytest.mark.parametrize("phrase, when, recurrence, rest", [
    ("remind me in 10 minutes to call Sam", NOW + dt.timedelta(minutes=10), "once", "call Sam"),
    ("in 2 hours check the oven", NOW + dt.timedelta(hours=2), "once", "check the oven"),
    ("stretch in 30 seconds", NOW + dt.timedelta(seconds=30), "once", "stretch"),
    ("in 1 hour", NOW + dt.timedelta(hours=1), "once", ""),
    ("at 23:35 take the bins out", NOW.replace(hour=23, minute=35), "once", "take the bins out"),
    ("remind me at 7 pm to water the plants", NOW.replace(hour=19), "once", "water the plants"),
    ("at 7:30 p.m. dinner", NOW.replace(hour=19, minute=30), "once", "dinner"),
    ("at 12 am sleep", NOW.replace(hour=0) + dt.timedelta(days=1), "once", "sleep"),
    ("at 8:00 AM standup", NOW.replace(hour=8) + dt.timedelta(days=1), "once", "standup"),
    ("every day at 8:00 AM take vitamins", NOW.replace(hour=8) + dt.timedelta(days=1), "daily",
     "take vitamins"),
    ("take vitamins at 9:30 every day", NOW.replace(minute=30), "daily", "take vitamins"),
])
def test_parse_each_phrase(phrase, when, recurrence, rest):
    assert mod.parse_schedule(phrase, NOW) == (when, recurrence, rest)


@pytest.mark.parametrize("phrase", ["", "tomorrow morning", "at 25:00", "at 13 pm", "at 9:75"])
def test_parse_rejects(phrase):
    assert mod.parse_schedule(phrase, NOW) is None


def test_schedule_task_reminder(call_tool, services):
    out = call_tool("schedule_task", text="remind me in 10 minutes to call Sam")
    assert out == "Reminder set. Today at 9:10 AM: call Sam."
    (task,) = services.scheduler.tasks()
    assert task["action_type"] == "reminder" and task["payload"] == {"message": "call Sam"}
    assert task["trigger_time"] == "2026-03-10T09:10:00"

    out = call_tool("schedule_task", text="take vitamins", schedule="every day at 8 am")
    assert out == "Reminder set. Every day at 8:00 AM: take vitamins."
    assert services.scheduler.tasks()[-1]["recurrence"] == "daily"


def test_schedule_task_failures(call_tool, services):
    assert "I need a time" in call_tool("schedule_task", text="call Sam sometime")
    assert call_tool("schedule_task", text="in 5 minutes") == "What should the reminder say?"
    assert "target app" in call_tool("schedule_task", schedule="in 5 minutes", action_type="macro")
    services.scheduler = None
    assert call_tool("schedule_task", text="in 5 minutes tea") == \
        "Scheduler is not available right now."


def test_schedule_task_macro_is_stored_not_run(call_tool, services, fake_platform):
    out = call_tool("schedule_task", schedule="in 5 minutes", action_type="macro",
                    target_app="Terminal", paste_text="make test", hit_run=False)
    assert out.startswith("Macro scheduled.") and "confirmation" in out
    (task,) = services.scheduler.tasks()
    assert task["action_type"] == "macro"
    assert task["payload"] == {"target_app": "Terminal", "target_tab": "",
                               "paste_text": "make test", "hit_run": False}
    assert fake_platform.calls == []


def test_reminder(call_tool, services, fake_proc):
    out = call_tool("reminder", date="2026-03-11", time="14:05", message="dentist")
    assert out == "Reminder set for tomorrow at 2:05 PM."
    (task,) = services.scheduler.tasks()
    assert task["trigger_time"] == "2026-03-11T14:05:00"
    assert task["payload"] == {"message": "dentist"} and task["action_type"] == "reminder"
    assert fake_proc.calls == []                       # no launchctl, no generated script
    assert call_tool("reminder", date="2026-04-02", time="07:00", message="x") == \
        "Reminder set for April 2 at 7:00 AM."


def test_reminder_failures(call_tool, services):
    assert "already passed" in call_tool("reminder", date="2026-03-10", time="08:00", message="x")
    assert "could not read" in call_tool("reminder", date="next week", time="8", message="x")
    assert call_tool("reminder", date="2026-03-11", time="", message="x") == "Missing: time."
    assert services.scheduler.tasks() == []


def test_reminder_lists_stale_launch_agents_but_leaves_them(call_tool):
    agents = Path.home() / "Library" / "LaunchAgents"
    agents.mkdir(parents=True)
    old = agents / "com.alfred.reminder.ALFREDReminder_20250101_090000.plist"
    old.write_text("<plist/>", encoding="utf-8")
    (agents / "com.other.plist").write_text("", encoding="utf-8")
    assert mod.stale_plists() == [old]
    out = call_tool("reminder", date="2026-03-11", time="14:05", message="dentist")
    assert "1 reminder file from the previous version" in out and old.exists()


# ---- timer --------------------------------------------------------------------
class FakeTimer:
    made: list["FakeTimer"] = []

    def __init__(self, seconds, fn):
        self.seconds, self.fn, self.started, self.cancelled = seconds, fn, False, False
        FakeTimer.made.append(self)

    def start(self):
        self.started = True

    def cancel(self):
        self.cancelled = True


@pytest.fixture
def timers(monkeypatch, clock):
    FakeTimer.made = []
    monkeypatch.setattr(mod, "_Timer", FakeTimer)
    monkeypatch.setattr(mod, "_mono", clock)
    return FakeTimer.made


def test_timer_bounds(call_tool, timers):
    msg = "A timer needs a length between one second and 24 hours."
    assert call_tool("timer", action="start", seconds=0.5) == msg
    assert call_tool("timer", action="start", seconds=86401) == msg
    assert call_tool("timer", action="start") == msg
    assert timers == []
    assert call_tool("timer", action="start", seconds=1) == "Started 'timer' for 1 second."
    assert call_tool("timer", action="start", seconds=86400) == "Started 'timer 2' for 24 hours."
    assert [t.started for t in timers] == [True, True]
    assert "Unknown action" in call_tool("timer", action="snooze")


def test_timer_finish_announces_once(call_tool, timers, fake_session, fake_bus):
    from alfred.bus import Toast
    call_tool("timer", action="start", seconds=600, label="Pasta")
    (t,) = timers
    assert t.seconds == 600 and t.daemon is True
    t.fn()
    t.fn()                                             # a late second ring says nothing
    assert fake_session.said == [("The pasta timer is finished.", {"key": "timer:pasta"})]
    assert fake_bus.of(Toast) == [Toast("Time's up: pasta")]
    assert call_tool("timer", action="status") == "No timers are running."


def test_cancelled_timer_never_announces(call_tool, timers, fake_session):
    call_tool("timer", action="start", seconds=60)
    assert call_tool("timer", action="cancel") == "Cancelled."
    assert timers[0].cancelled
    timers[0].fn()
    assert fake_session.said == []


def test_timer_status_and_fuzzy_cancel(call_tool, timers, clock):
    call_tool("timer", action="start", seconds=600, label="pasta")
    call_tool("timer", action="start", seconds=3723, label="laundry")
    call_tool("timer", action="start", seconds=60, label="pasta sauce")
    clock.advance(30)
    assert call_tool("timer", action="status") == \
        "pasta: 9 minutes 30 seconds left; laundry: 1 hour 1 minute 33 seconds left; " \
        "pasta sauce: 30 seconds left"
    assert call_tool("timer", action="cancel", label="tea") == "No such timer is running."
    assert call_tool("timer", action="cancel") == \
        "Several are running: pasta, laundry, pasta sauce. Which one?"
    assert call_tool("timer", action="cancel", label="sauce") == "Cancelled."     # part of a name
    assert call_tool("timer", action="cancel", label="the laundry timer") == "Cancelled."
    assert call_tool("timer", action="cancel", label="pastta") == "Cancelled."    # misheard
    assert [t.cancelled for t in timers] == [True, True, True]
    assert call_tool("timer", action="status") == "No timers are running."


def test_timer_cancel_all(call_tool, timers):
    for label in ("a", "b", "c"):
        call_tool("timer", action="start", seconds=60, label=label)
    assert call_tool("timer", action="cancel", all=True) == "Cancelled 3 timers."
    call_tool("timer", action="start", seconds=60, label="a")
    call_tool("timer", action="start", seconds=60, label="b")
    assert call_tool("timer", action="cancel", label="all") == "Cancelled 2 timers."
    assert all(t.cancelled for t in timers)


def test_stopwatch(call_tool, timers, clock):
    assert call_tool("timer", action="stopwatch_stop") == "The stopwatch is not running."
    assert call_tool("timer", action="stopwatch_start") == "Stopwatch started."
    clock.advance(75)
    assert call_tool("timer", action="status") == "stopwatch: 1 minute 15 seconds"
    assert call_tool("timer", action="stopwatch_stop") == "Stopped at 1 minute 15 seconds."


def test_one_real_thread_timer_per_timer(call_tool):
    import threading
    call_tool("timer", action="start", seconds=3600, label="real")
    t = mod._timers["real"][0]
    assert isinstance(t, threading.Timer) and t.daemon
    assert call_tool("timer", action="cancel", label="real") == "Cancelled."
    t.join(1)
    assert not t.is_alive()


def test_review_edge_inputs(call_tool, services, timers, fake_session):
    assert mod.parse_schedule("in 99999999999999999 hours tea", NOW) is None
    assert call_tool("reminder", date="2026-03-11", time="14:05", message="  ") == \
        "What should the reminder say?"
    assert services.scheduler.tasks() == []
    out = call_tool("schedule_task", text="remind me to call Sam in 10 minutes",
                    schedule="at 7 pm")
    assert out == "Reminder set. Today at 7:00 PM: call Sam."
    call_tool("schedule_task", text="in 5 minutes \u00fcben \u2014 \u65e5\u672c\u8a9e")
    assert services.scheduler.tasks()[0]["payload"]["message"] == \
        "\u00fcben \u2014 \u65e5\u672c\u8a9e"
    assert call_tool("timer", action="start", seconds=60, label="Pasta timer") == \
        "Started 'pasta' for 1 minute."
    assert call_tool("timer", action="start", seconds=60, label="timer") == \
        "Started 'timer' for 1 minute."
    assert call_tool("timer", action="cancel", label="pasta timer") == "Cancelled."
    timers[1].fn()
    assert fake_session.said == [("The timer is finished.", {"key": "timer:timer"})]


def test_declarations_come_from_the_real_registry():
    import json

    from alfred import tools
    tools.discover()
    golden = json.loads((Path(__file__).parent / "golden" / "legacy_tools.json")
                        .read_text(encoding="utf-8"))
    for name in ("schedule_task", "reminder", "timer"):
        decl = tools.registry.get(name).declaration()
        props = decl["parameters"]["properties"]
        assert {k: v["type"] for k, v in props.items()} == golden[name]["params"]
        assert decl["parameters"].get("required", []) == golden[name]["required"]
