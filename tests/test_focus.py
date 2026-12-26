from __future__ import annotations

import pytest
from test_watch import FakeLoop

from alfred import paths, proc, store
from alfred.bus import FocusChanged
from alfred.services.focus import FocusSessions


@pytest.fixture
def rig(services, fake_bus, fake_platform, clock, fake_store):
    fake_platform.answers["frontmost"] = ("Xcode", "main.swift")
    loop = FakeLoop(clock)
    focus = FocusSessions(bus=fake_bus, services=services, platform=fake_platform, clock=clock)
    focus.start(loop)
    return focus, loop


def front(fake_platform, app, title=""):
    """Deliver a frontmost-change the way the platform would."""
    fake_platform.called("on_frontmost_changed")[-1][0](app, title)


def test_lifecycle_pause_extend_and_expiry_on_a_single_timer(
        rig, clock, fake_bus, fake_session, fake_store, fake_platform):
    focus, loop = rig
    assert loop.live() == [] and fake_platform.called("on_frontmost_changed") == []
    assert focus.status() == {"active": False, "label": "", "minutes_left": 0, "paused": False}
    assert focus.begin(0, "the report") == \
        "Focus session started: 25 minutes on the report. Locked on Xcode."
    assert focus.begin(10).startswith("A focus session is already running.")
    started = clock()
    state = fake_store.files[paths.store_file("focus_state")]
    assert state == {"active": True, "task": "the report", "started_at": started,
                     "ends_at": started + 1500, "duration_minutes": 25}
    assert fake_bus.last(FocusChanged) == FocusChanged(True, "the report", started + 1500, False)
    assert len(loop.live()) == 1

    loop.advance(600)
    assert focus.pause() == "Focus paused with 15 minutes left."
    assert loop.live() == [] and fake_bus.last(FocusChanged).paused
    loop.advance(3600)                              # paused time does not count
    assert focus.status()["minutes_left"] == 15 and focus.status()["paused"]
    assert focus.resume() == "Focus resumed. 15 minutes left."
    assert focus.extend(0) == "Added 10 minutes. 25 minutes left."
    assert fake_store.files[paths.store_file("focus_state")]["duration_minutes"] == 35
    assert len(loop.live()) == 1

    loop.advance(25 * 60 - 1)
    assert focus.status()["active"] and fake_session.said == []
    loop.advance(2)
    assert focus.status()["active"] is False and loop.live() == []
    assert fake_session.said[-1][0] == ("The focus session on the report is over: 35 minutes, "
                                        "35 on target, 0 drifts. Clean streak: 1.")
    assert fake_bus.last(FocusChanged) == FocusChanged(False)
    assert fake_store.files[paths.store_file("focus_state")] == {"active": False}
    ledger = fake_store.files[paths.data_file("focus_ledger.json")]
    assert ledger["total_sessions"] == 1 and ledger["total_planned_seconds"] == 2100
    assert ledger["clean_streak"] == ledger["best_clean_streak"] == 1
    assert list(ledger["daily_buckets"].values()) == \
        [{"sessions": 1, "on_target_s": 2100, "drift_count": 0}]


def test_drift_nudges_come_from_the_callback_with_a_cooldown(
        rig, clock, fake_session, fake_platform, fake_store):
    focus, loop = rig
    focus.begin(25)
    front(fake_platform, "Safari", "Cat videos - YouTube")
    assert fake_session.said[0][0] == "You have drifted to Safari. 25 minutes of focus remain."
    assert fake_session.said[0][1]["key"] == "focus_nudge"
    front(fake_platform, "Slack")                   # inside the cooldown: no second nudge
    assert len(fake_session.said) == 1 and focus.status()["drifts"] == 1
    loop.advance(31)                                # still away: the timer repeats it
    assert len(fake_session.said) == 2 and "Slack" in fake_session.said[1][0]
    assert focus.snooze(0) == "No nudges for 5 minutes."
    loop.advance(299)
    assert len(fake_session.said) == 2
    loop.advance(2)
    assert len(fake_session.said) == 3
    assert focus.excuse("research") == "Noted. No nudges until you are back from research."
    loop.advance(200)
    assert len(fake_session.said) == 3
    front(fake_platform, "Alfred")                  # Alfred's own window counts as on target
    assert focus.status()["drifting"] is False
    assert focus.set_tone(True) == "Nudges will be blunt."
    assert focus.set_nag(5) == "I will nudge at most every 10 seconds."
    front(fake_platform, "Slack")
    assert fake_session.said[-1][0] == "Slack is not the job. Back to work, 17 minutes left."
    assert focus.status()["drifts"] == 2
    front(fake_platform, "xcode")
    loop.advance(17 * 60)
    assert "2 drifts." in fake_session.said[-1][0] and "streak" not in fake_session.said[-1][0]
    ledger = fake_store.files[paths.data_file("focus_ledger.json")]
    assert ledger["clean_streak"] == 0 and ledger["total_drift_count"] == 2
    assert 0 < ledger["total_on_target_seconds"] < 1500


def test_tab_lock_and_deferred_lock(rig, fake_session, fake_platform):
    focus, loop = rig
    fake_platform.answers["frontmost"] = ("Python", "Alfred")
    assert focus.begin(25, lock_tab=True).endswith("I will lock on the next app you switch to.")
    assert focus.lock() == "Switch to the window you want to stay in and ask again."
    front(fake_platform, "Chrome", "Pull requests · GitHub")
    assert fake_session.said[-1][0] == "Focus is locked on Chrome."
    front(fake_platform, "Chrome", "Issues · GitHub")           # same site: on target
    assert focus.status()["drifts"] == 0
    front(fake_platform, "Chrome", "Cat videos - YouTube")      # same app, other tab
    assert focus.status()["drifting"] and "Chrome" in fake_session.said[-1][0]
    fake_platform.answers["frontmost"] = ("Chrome", "Cat videos - YouTube")
    assert focus.lock() == "Locked on Chrome, this tab."
    assert focus.status()["drifting"] is False


def test_stop_is_not_recorded_and_unsubscribes(rig, fake_store, fake_platform):
    focus, loop = rig
    seen = []
    fake_platform.answers["on_frontmost_changed"] = lambda: seen.append("unsubscribed")
    for call in (focus.pause, focus.resume, focus.extend, focus.end, focus.snooze,
                 focus.excuse, focus.lock, focus.describe):
        assert call() == "No focus session is running."
    focus.begin(500)
    assert focus.describe() == "180 minutes left. 0 drifts so far."
    loop.advance(60)
    assert focus.end() == "Focus session stopped with 179 minutes left."
    assert seen == ["unsubscribed"] and loop.live() == []
    assert paths.data_file("focus_ledger.json") not in fake_store.files
    front(fake_platform, "Safari")                  # a late callback is ignored
    assert focus.status()["active"] is False


def test_running_session_survives_a_restart(services, fake_bus, fake_platform, clock,
                                            fake_store, fake_session):
    store.change("focus_state", {}, lambda d: d.update(
        active=True, task="thesis", started_at=clock() - 600, ends_at=clock() + 900,
        duration_minutes=25))
    loop = FakeLoop(clock)
    focus = FocusSessions(bus=fake_bus, services=services, platform=fake_platform, clock=clock)
    focus.start(loop)
    assert focus.status()["minutes_left"] == 15 and focus.status()["label"] == "thesis"
    focus.stop()                                    # shutdown keeps the session on disk
    assert loop.live() == [] and fake_store.files[paths.store_file("focus_state")]["active"]
    focus.start(loop)
    loop.advance(901)
    assert "thesis is over: 25 minutes" in fake_session.said[-1][0]

    clock.advance(10)
    store.change("focus_state", {}, lambda d: d.update(active=True, ends_at=clock() - 5))
    stale = FocusSessions(bus=fake_bus, services=services, platform=fake_platform, clock=clock)
    stale.start(loop)
    assert stale.status()["active"] is False
    assert fake_store.files[paths.store_file("focus_state")] == {"active": False}


def test_focus_never_polls_or_launches_a_process(rig, fake_platform, fake_proc):
    focus, loop = rig
    before = proc.launches()
    focus.begin(25)
    loop.advance(25 * 60 + 1)
    assert proc.launches() == before and fake_proc.calls == [] and fake_proc.spawned == []
    assert len(fake_platform.called("frontmost")) == 1      # asked once, at the start
    assert len(loop.timers) <= 8                            # the 5-minute wall-clock recheck


def test_paused_session_comes_back_paused_and_resume_looks_at_the_front_app(
        services, fake_bus, fake_platform, clock, fake_store, fake_session):
    fake_platform.answers["frontmost"] = ("Xcode", "main.swift")
    loop = FakeLoop(clock)
    focus = FocusSessions(bus=fake_bus, services=services, platform=fake_platform, clock=clock)
    focus.start(loop)
    assert focus.begin(0.5) .startswith("Focus session started: 1 minute.")
    focus.end()
    focus.begin(25, "thesis")
    loop.advance(300)
    focus.pause()
    focus.stop()
    clock.advance(3 * 3600)                         # the app was closed for three hours
    again = FocusSessions(bus=fake_bus, services=services, platform=fake_platform, clock=clock)
    again.start(loop)
    assert again.status() == {"active": True, "label": "thesis", "minutes_left": 20,
                              "paused": True, "drifting": False, "drifts": 0}
    assert loop.live() == []
    front(fake_platform, "Safari")                  # ignored while paused
    fake_platform.answers["frontmost"] = ("Safari", "News")
    assert again.resume() == "Focus resumed. 20 minutes left."
    assert "paused_left" not in fake_store.files[paths.store_file("focus_state")]
    assert fake_session.said[-1][0] == "Focus is locked on Safari."   # restored: target unknown
    front(fake_platform, "Slack")
    again.pause()
    fake_platform.answers["frontmost"] = ("Slack", "")
    again.resume()                                  # resumed while still away: nudged
    assert again.status()["drifting"] and "Slack" in fake_session.said[-1][0]
    loop.advance(20 * 60 + 1)
    assert again.status()["active"] is False


def test_a_platform_without_frontmost_events_still_runs_the_timer(
        services, fake_bus, fake_platform, clock, fake_store, fake_session):
    fake_platform.answers["on_frontmost_changed"] = OSError("no window server")
    loop = FakeLoop(clock)
    focus = FocusSessions(bus=fake_bus, services=services, platform=fake_platform, clock=clock)
    focus.start(loop)
    assert focus.begin(5).startswith("Focus session started: 5 minutes.")
    loop.advance(301)
    assert "is over: 5 minutes" in fake_session.said[-1][0]
