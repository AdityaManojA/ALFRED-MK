from __future__ import annotations

import pytest

import alfred.tools.watch  # noqa: F401  (registers the tools)
from alfred.api import Capture
from alfred.memory import LongTermMemory
from alfred.services.focus import FocusSessions
from alfred.services.watch import Watcher


class Vision:
    def screen(self, monitor=1):
        return Capture(b"jpeg", "[IMAGE SOURCE: SCREEN CAPTURE]")


@pytest.fixture
def wired(services, fake_bus, fake_platform, clock, fake_store):
    services.memory = LongTermMemory()
    services.vision = Vision()
    services.watch = Watcher(bus=fake_bus, services=services, clock=clock)
    services.focus = FocusSessions(bus=fake_bus, services=services, platform=fake_platform,
                                   clock=clock)
    return services


def test_schemas_match_legacy(assert_matches_legacy):
    for name in ("manage_monitor", "sentry_monitor", "screen_monitor", "sentry_focus",
                 "focus_protocol"):
        assert_matches_legacy(name)


def test_manage_monitor_add_list_remove(call_tool, wired):
    assert call_tool("manage_monitor", action="list") == "No topics are being monitored."
    assert call_tool("manage_monitor", action="add", topic="Mars mission").startswith(
        "Now monitoring Mars mission.")
    assert call_tool("manage_monitor", action="list") == "Monitoring: Mars mission."
    assert call_tool("manage_monitor", action="remove", topic="mars") == \
        "Stopped monitoring Mars mission."
    assert call_tool("manage_monitor", action="add") == "Which topic should I monitor?"
    assert call_tool("manage_monitor", action="explode").startswith("Unknown action 'explode'")


def test_sentry_monitor_actions_and_aliases(call_tool, wired):
    assert call_tool("sentry_monitor", action="status") == "Nothing is being watched."
    assert call_tool("sentry_monitor", action="start") == "What should I keep an eye on?"
    assert call_tool("sentry_monitor", action="watch", target="the build finishes",
                     interval_seconds=5) == \
        "Watching the screen for: the build finishes. I look every 30 seconds."
    assert "do not run commands" in call_tool("sentry_monitor", action="start",
                                              target="run 'make deploy'")
    assert "the build finishes" in call_tool("sentry_monitor", action="what are you monitoring")
    assert call_tool("sentry_monitor", action="quieter") == \
        "I now look at the screen every 60 seconds."
    assert call_tool("sentry_monitor", action="louder") == \
        "I now look at the screen every 30 seconds."
    assert call_tool("sentry_monitor", action="remove_target") == "Which watch should I stop?"
    assert call_tool("sentry_monitor", action="stop", target="render") == \
        "I am not watching for render."
    assert call_tool("sentry_monitor", action="remove_target", target="build") == \
        "Stopped watching for build."
    assert call_tool("sentry_monitor", action="stop") == "No screen watch is running."


def test_screen_monitor_maps_onto_screen_watches(call_tool, wired):
    assert call_tool("screen_monitor", action="start") == \
        "Watching the screen for: the task on screen has finished. I look every 60 seconds."
    call_tool("screen_monitor", action="start", goal="the download completes")
    assert "the download completes" in call_tool("screen_monitor", action="status")
    assert wired.watch.summary() == call_tool("sentry_monitor", action="status")  # one system
    assert call_tool("screen_monitor", action="stop") == "Stopped 2 screen watches."


def test_sentry_focus_actions_and_aliases(call_tool, wired, fake_platform):
    fake_platform.answers["frontmost"] = ("Xcode", "main.swift")
    assert call_tool("sentry_focus", action="status") == "No focus session is running."
    assert call_tool("sentry_focus", action="focus", duration_minutes=30, intent="the report") \
        == "Focus session started: 30 minutes on the report. Locked on Xcode."
    assert call_tool("sentry_focus", action="stay on this tab") == "Locked on Xcode, this tab."
    assert call_tool("sentry_focus", action="pause") == "Focus paused with 30 minutes left."
    assert call_tool("sentry_focus", action="unpause") == "Focus resumed. 30 minutes left."
    assert call_tool("sentry_focus", action="extend") == "Added 10 minutes. 40 minutes left."
    assert call_tool("sentry_focus", action="more_time", minutes=5) == \
        "Added 5 minutes. 45 minutes left."
    assert call_tool("sentry_focus", action="snooze", seconds=45) == "No nudges for 45 seconds."
    assert call_tool("sentry_focus", action="excuse", reason="research") == \
        "Noted. No nudges until you are back from research."
    assert call_tool("sentry_focus", action="cadence", seconds=500) == \
        "I will nudge at most every 120 seconds."
    assert call_tool("sentry_focus", action="be harsh") == "Nudges will be blunt."
    assert call_tool("sentry_focus", action="gentle") == "Nudges will be gentle."
    assert call_tool("sentry_focus", action="remaining") == \
        "45 minutes left on the report. 0 drifts so far."
    assert call_tool("sentry_focus", action="stop") == \
        "Focus session stopped with 45 minutes left."
    assert call_tool("sentry_focus", action="dance").startswith("Unknown action 'dance'")


def test_focus_protocol_is_the_same_session(call_tool, wired):
    assert call_tool("focus_protocol", action="start", task="Writing API docs") == \
        "Focus session started: 25 minutes on Writing API docs. Locked on Finder."
    assert call_tool("sentry_focus", action="status") == \
        "25 minutes left on Writing API docs. 0 drifts so far."
    assert call_tool("focus_protocol", action="status") == \
        "25 minutes left on Writing API docs. 0 drifts so far."
    assert call_tool("focus_protocol", action="start").startswith("A focus session is already")
    assert call_tool("focus_protocol", action="stop") == \
        "Focus session stopped with 25 minutes left."
    for word in ("end", "cancel"):
        call_tool("focus_protocol", action="start", duration_minutes=5)
        assert call_tool("focus_protocol", action=word) == \
            "Focus session stopped with 5 minutes left."
    assert wired.focus.status()["active"] is False


def test_missing_services_and_a_failing_platform_are_sentences(call_tool, services,
                                                               fake_bus, fake_platform, clock,
                                                               fake_store, fake_proc):
    assert call_tool("sentry_monitor", action="status") == "Watch is not available right now."
    assert call_tool("focus_protocol", action="status") == "Focus is not available right now."
    services.watch = Watcher(bus=fake_bus, services=services, clock=clock)
    assert call_tool("manage_monitor", action="add", topic="x") == \
        "Memory is not available right now."
    fake_platform.answers["frontmost"] = OSError("no window server")
    services.focus = FocusSessions(bus=fake_bus, services=services, platform=fake_platform,
                                   clock=clock)
    assert call_tool("sentry_focus", action="start").endswith(
        "I will lock on the next app you switch to.")
    assert fake_proc.calls == [] and fake_proc.spawned == []
