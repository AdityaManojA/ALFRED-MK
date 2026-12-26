"""TaskScheduler: ledger shape and place, one armed timer, firing, missed and macro policy."""
from __future__ import annotations

import datetime as dt
import json

import pytest

from alfred import bus as bus_mod
from alfred import confirm as confirm_mod
from alfred import paths, store
from alfred.services.scheduler import RECHECK_S, TaskScheduler

BASE = dt.datetime(2026, 3, 10, 9, 0, 0)


class Handle:
    def __init__(self, when, fn):
        self.when, self.fn, self.dead = when, fn, False

    def cancel(self):
        self.dead = True


class FakeLoop:
    """call_at against a FakeClock; everything 'threadsafe' runs inline."""
    def __init__(self, clock):
        self.clock, self.handles = clock, []

    def time(self):
        return self.clock()

    def call_at(self, when, fn):
        self.handles.append(Handle(when, fn))
        return self.handles[-1]

    def call_soon_threadsafe(self, fn, *args):
        fn(*args)

    def run_in_executor(self, executor, fn, *args):
        fn(*args)

    def armed(self):
        return [h for h in self.handles if not h.dead]

    def advance(self, seconds):
        end = self.clock() + seconds
        while True:
            due = sorted((h for h in self.armed() if h.when <= end), key=lambda h: h.when)
            if not due:
                break
            due[0].dead = True
            self.clock.now = max(self.clock.now, due[0].when)
            due[0].fn()
        self.clock.now = end


def wall(clock):
    return lambda: BASE + dt.timedelta(seconds=clock() - 1000.0)


@pytest.fixture
def loop(clock):
    return FakeLoop(clock)


@pytest.fixture
def sched(clock, loop, fake_session, fake_platform, fake_bus, confirm):
    s = TaskScheduler(session=fake_session, platform=fake_platform, bus=fake_bus,
                      confirm=confirm, now=wall(clock))
    s.start(loop)
    return s


def mins(n):
    return BASE + dt.timedelta(minutes=n)


def test_ledger_is_in_the_data_root_not_the_cwd(sched, tmp_path, monkeypatch):
    elsewhere = tmp_path / "elsewhere"
    elsewhere.mkdir()
    monkeypatch.chdir(elsewhere)
    task = sched.add("voice reminder", mins(5), action_type="reminder", payload="tea")
    assert not (elsewhere / "data").exists()
    stored = json.loads(paths.data_file("schedule.json").read_text(encoding="utf-8"))
    assert stored == [task]
    assert set(task) == {"id", "name", "trigger_time", "recurrence", "action_type", "payload",
                         "status", "warned", "acknowledged"}
    assert task["payload"] == {"message": "tea"} and task["status"] == "pending"
    assert task["trigger_time"] == mins(5).isoformat()


def test_one_timer_and_it_moves_for_an_earlier_task(sched, loop, clock):
    assert loop.armed() == []
    sched.add("a", mins(4), payload="later")
    assert [h.when for h in loop.armed()] == [clock() + 240]
    sched.add("b", mins(1), payload="sooner")
    assert [h.when for h in loop.armed()] == [clock() + 60]
    sched.cancel("sooner")
    assert [h.when for h in loop.armed()] == [clock() + 240]
    sched.cancel("later")
    assert loop.armed() == []


def test_a_far_task_is_rechecked_against_the_wall_clock(sched, loop, clock, fake_session):
    sched.add("a", mins(60), payload="far")
    assert [h.when for h in loop.armed()] == [clock() + RECHECK_S]
    loop.advance(3599)
    assert fake_session.said == [] and len(loop.armed()) == 1
    loop.advance(1)
    assert [t for t, _ in fake_session.said] == ["Reminder: far"]


def test_due_task_speaks_notifies_and_publishes(sched, loop, fake_session, fake_platform, fake_bus):
    task = sched.add("voice reminder", mins(2), action_type="reminder", payload="stretch")
    assert fake_bus.last(bus_mod.RemindersChanged) == bus_mod.RemindersChanged(
        1, "stretch at 09:02")
    loop.advance(120)
    assert fake_session.said == [("Reminder: stretch", {"key": task["id"], "ttl_s": 600})]
    assert fake_platform.called("notify") == [("Reminder", "stretch")]
    assert fake_bus.last(bus_mod.RemindersChanged) == bus_mod.RemindersChanged(0, "")
    assert sched.tasks() == [] and sched.tasks(active_only=False)[0]["status"] == "done"
    loop.advance(5000)
    assert len(fake_session.said) == 1 and loop.armed() == []


def test_notify_failure_is_swallowed(sched, loop, fake_session, fake_platform):
    from alfred.platform import PlatformError
    fake_platform.answers["notify"] = PlatformError()
    sched.add("a", mins(1), payload="x")
    loop.advance(60)
    assert len(fake_session.said) == 1


def test_daily_rolls_forward(sched, loop, fake_session):
    sched.add("daily", mins(1), recurrence="daily", payload="vitamins")
    loop.advance(60)
    assert len(fake_session.said) == 1
    (task,) = sched.tasks()
    assert task["status"] == "pending"
    assert task["trigger_time"] == (mins(1) + dt.timedelta(days=1)).isoformat()
    loop.advance(86400)
    assert len(fake_session.said) == 2


def _seed(*tasks):
    rows = [{"id": f"t{i}", "name": "n", "trigger_time": when.isoformat(), "recurrence": rec,
             "action_type": "reminder", "payload": {"message": f"m{i}"}, "status": "pending",
             "warned": False, "acknowledged": False} for i, (when, rec) in enumerate(tasks)]
    store.atomic_write_json(paths.data_file("schedule.json"), rows)


def test_missed_tasks_at_boot(clock, loop, fake_session, fake_bus):
    _seed((mins(-30), "once"), (mins(-120), "once"), (mins(-120), "daily"), (mins(-10), "daily"))
    s = TaskScheduler(session=fake_session, bus=fake_bus, now=wall(clock))
    s.start(loop)
    assert [t for t, _ in fake_session.said] == ["Missed reminder from 08:30: m0",
                                                 "Missed reminder from 08:50: m3"]
    by_id = {t["id"]: t for t in s.tasks(active_only=False)}
    assert by_id["t0"]["status"] == "done" and by_id["t1"]["status"] == "missed"
    assert by_id["t2"]["status"] == "pending"
    assert by_id["t2"]["trigger_time"] == (mins(-120) + dt.timedelta(days=1)).isoformat()
    assert by_id["t3"]["trigger_time"] == (mins(-10) + dt.timedelta(days=1)).isoformat()
    loop.advance(3600)                      # nothing fires twice
    assert len(fake_session.said) == 2


def test_bad_trigger_time_fails_the_task_only(clock, loop, fake_session):
    _seed((mins(1), "once"))
    store.change_file(paths.data_file("schedule.json"), [],
                      lambda rows: rows.append({"id": "bad", "status": "pending",
                                                "trigger_time": "soon"}))
    s = TaskScheduler(session=fake_session, now=wall(clock))
    s.start(loop)
    loop.advance(60)
    assert len(fake_session.said) == 1
    bad = [t for t in s.tasks(active_only=False) if t["id"] == "bad"][0]
    assert bad["status"] == "failed" and bad["error"] == "Invalid trigger time."


MACRO = json.dumps({"target_app": "Terminal", "target_tab": "", "paste_text": "make test",
                    "hit_run": True})


def test_macro_runs_only_after_yes(sched, loop, fake_platform, fake_bus, confirm, fake_session):
    task = sched.add("scheduled macro", mins(1), action_type="macro", payload=MACRO)
    loop.advance(60)
    assert fake_platform.called("paste_text") == [] and fake_platform.called("press") == []
    asked = fake_bus.last(bus_mod.ConfirmRequested)
    assert asked.key == f"macro:{task['id']}" and "Terminal" in asked.title
    assert "Yes or No" in fake_session.said[-1][0]
    confirm.resolve(asked.key, True)
    assert fake_platform.called("focus_window") == [("Terminal",)]
    assert fake_platform.called("paste_text") == [("make test",)]
    assert fake_platform.called("press") == [("enter",)]


def test_macro_refused_or_without_a_gate_never_types(sched, loop, clock, fake_platform, fake_bus,
                                                     confirm, fake_session):
    sched.add("scheduled macro", mins(1), action_type="macro", payload=MACRO)
    loop.advance(60)
    confirm.resolve(fake_bus.last(bus_mod.ConfirmRequested).key, False)
    assert fake_platform.called("paste_text") == []

    bare = TaskScheduler(session=fake_session, platform=fake_platform, now=wall(clock))
    bare.start(loop)
    task = bare.add("scheduled macro", BASE + dt.timedelta(minutes=3), action_type="macro",
                    payload=MACRO)
    loop.advance(120)
    assert fake_platform.called("paste_text") == []
    stored = [t for t in bare.tasks(active_only=False) if t["id"] == task["id"]][0]
    assert stored["status"] == "failed" and "confirmation" in stored["error"]


def test_macro_with_no_window_open_is_refused(clock, loop, fake_platform, fake_session, fake_bus):
    gate = confirm_mod.Confirm(fake_bus)             # nobody shows confirmations
    s = TaskScheduler(session=fake_session, platform=fake_platform, confirm=gate, now=wall(clock))
    s.start(loop)
    s.add("scheduled macro", mins(1), action_type="macro", payload=MACRO)
    loop.advance(60)
    assert fake_platform.called("paste_text") == []
    assert "did not run" in fake_session.said[-1][0]


def test_cancel_and_due_on_and_validation(sched):
    a = sched.add("voice reminder", mins(5), payload="call Sam")
    sched.add("daily", mins(10), recurrence="daily", payload="vitamins")
    assert len(sched.due_on(BASE.date())) == 2
    assert [t["name"] for t in sched.due_on(BASE.date() + dt.timedelta(days=3))] == ["daily"]
    assert sched.cancel("") == 0 and sched.cancel("nothing like it") == 0
    assert sched.cancel(a["id"]) == 1 and sched.cancel("VITAMINS") == 1
    assert sched.tasks() == []
    with pytest.raises(Exception, match="once or daily"):
        sched.add("x", mins(1), recurrence="weekly")
    with pytest.raises(Exception, match="no usable details"):
        sched.add("x", mins(1), action_type="macro", payload="not json")


def test_works_without_a_loop_and_stop_disarms(clock, loop, fake_bus):
    s = TaskScheduler(bus=fake_bus, now=wall(clock))
    s.add("a", mins(1), payload="x")
    assert fake_bus.last(bus_mod.RemindersChanged).count == 1
    s.start(loop)
    assert len(loop.armed()) == 1
    s.stop()
    assert loop.armed() == []


def test_aware_datetime_is_stored_as_local_wall_time(sched):
    utc = dt.datetime(2026, 3, 10, 12, 0, tzinfo=dt.timezone.utc)
    task = sched.add("a", utc, payload="x")
    assert task["trigger_time"] == utc.astimezone().replace(tzinfo=None).isoformat()


def test_one_failing_reminder_does_not_silence_the_next(sched, loop, fake_session, monkeypatch):
    sched.add("a", mins(1), payload="first")
    sched.add("b", mins(1), payload="second")
    real, calls = fake_session.say, []

    def say(text, **kw):
        calls.append(text)
        if len(calls) == 1:
            raise RuntimeError("link down")
        real(text, **kw)
    monkeypatch.setattr(fake_session, "say", say)
    loop.advance(60)
    assert len(calls) == 2 and len(fake_session.said) == 1
    sched.add("c", mins(5), payload="third")          # the timer chain is still alive
    assert len(loop.armed()) == 1


def test_fires_on_a_real_asyncio_loop(fake_session, fake_platform, fake_bus):
    import asyncio
    s = TaskScheduler(session=fake_session, platform=fake_platform, bus=fake_bus)
    loop = asyncio.new_event_loop()
    try:
        s.start(loop)
        s.add("a", dt.datetime.now() + dt.timedelta(seconds=0.05), payload="real")
        loop.run_until_complete(asyncio.sleep(0.3))
        s.stop()
        loop.run_until_complete(asyncio.sleep(0.05))
    finally:
        loop.close()
    assert [t for t, _ in fake_session.said] == ["Reminder: real"]
    assert fake_platform.called("notify") == [("Reminder", "real")]
    assert s.tasks() == []
