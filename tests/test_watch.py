from __future__ import annotations

import time

import pytest
from conftest import FakeClock

from alfred import AlfredError, proc
from alfred.api import Capture
from alfred.bus import WatchChanged
from alfred.memory import LongTermMemory
from alfred.services import watch as watch_mod
from alfred.services.watch import Watcher

DAY = 86400.0


class Handle:
    def __init__(self, when, fn):
        self.when, self.fn, self.cancelled = when, fn, False

    def cancel(self):
        self.cancelled = True


class FakeLoop:
    """Loop time is the fake clock; executor work and thread-safe calls run inline."""
    def __init__(self, clock):
        self.clock, self.timers = clock, []

    def time(self):
        return self.clock()

    def call_at(self, when, fn):
        self.timers.append(Handle(when, fn))
        return self.timers[-1]

    def call_soon_threadsafe(self, fn, *args):
        fn(*args)

    def run_in_executor(self, pool, fn, *args):
        fn(*args)

    def live(self):
        return [h for h in self.timers if not h.cancelled]

    def advance(self, seconds):
        target = self.clock() + seconds
        while True:
            due = sorted((h for h in self.live() if h.when <= target), key=lambda h: h.when)
            if not due:
                break
            due[0].cancelled = True
            self.clock.now = max(self.clock.now, due[0].when)
            due[0].fn()
        self.clock.now = target


class FakeSearch:
    def __init__(self):
        self.calls, self.title, self.error = [], "First headline", None

    def news(self, query, max_results=5):
        self.calls.append(query)
        if self.error:
            raise self.error
        return [{"title": self.title, "source": "Wire", "url": "", "snippet": "", "date": ""}]


class FakeVision:
    def __init__(self):
        self.shots, self.error = 0, None

    def screen(self, monitor=1):
        self.shots += 1
        if self.error:
            raise self.error
        return Capture(b"jpeg", "[IMAGE SOURCE: SCREEN CAPTURE]", "[WINDOW_CONTEXT] App: Xcode")


@pytest.fixture
def clock():
    """Nine in the morning, local time: day arithmetic must not depend on the time zone."""
    return FakeClock(time.mktime((2026, 12, 26, 9, 0, 0, 0, 0, -1)))


@pytest.fixture
def rig(services, fake_bus, clock, fake_store):
    services.memory = LongTermMemory()
    services.search = FakeSearch()
    services.vision = FakeVision()
    loop = FakeLoop(clock)
    watcher = Watcher(bus=fake_bus, services=services, clock=clock)
    watcher.start(loop)
    return watcher, loop


def test_topics_keep_the_legacy_shape_in_the_memory_file(rig, services, fake_store):
    watcher, _ = rig
    legacy = {"mars_mission": {"topic": "Mars mission", "added": "2026-01-02",
                               "last_check": "", "last_hash": ""}}
    services.memory.set_section("monitors", legacy)
    assert watcher.topics() == ["Mars mission"]
    assert watcher.add_topic("Formula 1!") == \
        "Now monitoring Formula 1!. I check once a day and speak up when the news changes."
    assert watcher.add_topic("formula 1").startswith("Already monitoring")
    data = fake_store.files[services.memory.path]["monitors"]
    assert data["mars_mission"] == legacy["mars_mission"]
    assert set(data["formula_1"]) == {"topic", "added", "last_check", "last_hash"}
    assert data["formula_1"]["topic"] == "Formula 1!" and len(data["formula_1"]["added"]) == 10
    assert watcher.remove_topic("mars") == "Stopped monitoring Mars mission."
    assert watcher.remove_topic("mars") == "I am not monitoring mars."
    assert "coincidence" in watcher.add_topic("coincidence tokens")      # no crypto block list
    with pytest.raises(AlfredError):
        watcher.add_topic("  ")


def test_one_check_a_day_no_alert_first_then_alert_on_a_new_headline(
        rig, services, fake_session, fake_store):
    watcher, loop = rig
    watcher.add_topic("Mars mission")
    loop.advance(299)
    assert services.search.calls == []
    loop.advance(2)                                 # first round, 300 s after start
    assert services.search.calls == ["Mars mission"]
    assert fake_session.said == []                  # a first check never alerts
    entry = fake_store.files[services.memory.path]["monitors"]["mars_mission"]
    assert len(entry["last_hash"]) == 12 and len(entry["last_check"]) == 10
    services.search.title = "Second headline"
    loop.advance(4 * 1800)                          # same day: no second search
    assert len(services.search.calls) == 1
    loop.advance(DAY)
    assert len(services.search.calls) == 2
    assert [(t, kw["key"]) for t, kw in fake_session.said] == \
        [("News on Mars mission: Second headline (Wire).", "monitor_mars_mission")]
    loop.advance(DAY)                               # same headline next day: silent
    assert len(services.search.calls) == 3 and len(fake_session.said) == 1


def test_topic_round_is_skipped_while_busy_and_retried_after_a_failed_search(
        rig, services, fake_session):
    watcher, loop = rig
    watcher.add_topic("Mars mission")
    fake_session.busy = True
    loop.advance(301)
    assert services.search.calls == []
    fake_session.busy = False
    fake_session.seconds_since_user = lambda: 10.0  # the user spoke a moment ago
    loop.advance(1800)
    assert services.search.calls == []
    fake_session.seconds_since_user = lambda: 999.0
    services.search.error = OSError("offline")
    loop.advance(1800)
    assert len(services.search.calls) == 1
    services.search.error = None
    loop.advance(1800)                              # the failed check did not use up the day
    assert len(services.search.calls) == 2
    assert len(loop.live()) == 1                    # one timer, never a pile


def test_screen_watch_cap_interval_floor_and_shell_targets(rig, fake_bus):
    watcher, loop = rig
    assert watcher.watch_screen("the build finishes", 3) == \
        "Watching the screen for: the build finishes. I look every 30 seconds."
    assert watcher.watch_screen("The build finishes").startswith("I am already")
    watcher.watch_screen("the download is done", 90)
    watcher.watch_screen("tests pass")
    with pytest.raises(AlfredError, match="3 screen watches"):
        watcher.watch_screen("a fourth thing")
    for target in ("run 'rm -rf /'", "command make test", "shell command ls",
                   "Execute the command `make`"):
        with pytest.raises(AlfredError, match="do not run commands"):
            watcher.watch_screen(target)
    assert fake_bus.last(WatchChanged).count == 3
    assert "the build finishes (every 30 seconds)" in watcher.summary()
    assert watcher.stop_screen("download") == 1
    assert watcher.stop_all() == 2
    assert fake_bus.last(WatchChanged) == WatchChanged(0, "")
    assert watcher.summary() == "Nothing is being watched."
    assert len(loop.live()) == 1                    # only the topic timer is left


def test_screen_watch_reports_once_with_the_tag_and_ends(rig, services, fake_llm, fake_session):
    watcher, loop = rig
    fake_llm.replies = [{"state": "waiting", "note": "Still compiling."},
                        {"state": "reached", "note": "The build succeeded."}]
    watcher.watch_screen("the build finishes", 30)
    loop.advance(31)
    assert services.vision.shots == 1 and fake_session.said == []
    assert "Goal: the build finishes" in fake_llm.prompts[0]
    loop.advance(30)
    text, kw = fake_session.said[0]
    assert text == ("Goal: the build finishes. Status: reached. The build succeeded. "
                    "This watch has ended.")
    assert kw["tag"] == "SCREEN MONITOR CHECK"
    loop.advance(600)
    assert services.vision.shots == 2 and watcher.stop_all() == 0


def test_screen_watch_gives_up_after_three_failed_checks(rig, services, fake_session):
    watcher, loop = rig
    services.vision.error = AlfredError("Screen recording is not allowed.")
    watcher.watch_screen("the render is done", 30)
    loop.advance(61)
    assert fake_session.said == []
    loop.advance(30)
    assert "Screen recording is not allowed." in fake_session.said[0][0]
    assert "tag" not in fake_session.said[0][1]
    loop.advance(300)
    assert services.vision.shots == 3


def test_quieter_and_louder_change_the_pace(rig, services, fake_llm):
    watcher, loop = rig
    assert watcher.pace(2.0) == "No screen watch is running."
    fake_llm.default = {"state": "waiting", "note": ""}
    watcher.watch_screen("the build finishes", 60)
    assert watcher.pace(2.0) == "I now look at the screen every 120 seconds."
    loop.advance(119)
    assert services.vision.shots == 0
    loop.advance(2)
    assert services.vision.shots == 1
    assert watcher.pace(0.5) == "I now look at the screen every 60 seconds."
    assert watcher.pace(0.25) == "I now look at the screen every 30 seconds."


def test_idle_watcher_launches_no_process_and_stop_cancels_the_timer(rig, fake_proc):
    watcher, loop = rig
    before = proc.launches()
    loop.advance(10 * 60)
    assert proc.launches() == before and fake_proc.calls == [] and fake_proc.spawned == []
    watcher.stop()
    assert loop.live() == []
    assert watch_mod.slug("  Élan & Co: the *big* story, continued at length ")[:4] == "lan_"


def test_topics_and_goals_without_ascii_letters_get_their_own_key(rig, services, fake_store):
    watcher, _ = rig
    assert watcher.add_topic("क्रिकेट").startswith("Now monitoring क्रिकेट.")
    assert watcher.add_topic("日本の経済").startswith("Now monitoring 日本の経済.")
    assert watcher.add_topic("क्रिकेट") == "Already monitoring क्रिकेट."
    data = fake_store.files[services.memory.path]["monitors"]
    assert len(data) == 2 and all(k.startswith("t_") for k in data)
    assert watcher.remove_topic("क्रिकेट") == "Stopped monitoring क्रिकेट."
    assert watcher.topics() == ["日本の経済"]


def test_damaged_monitor_entry_and_odd_intervals_do_not_break_anything(rig, services):
    watcher, loop = rig
    services.memory.set_section("monitors", {"mars": "not a dict"})
    assert watcher.add_topic("Mars").startswith("Now monitoring Mars.")
    assert watcher.watch_screen("the export is done", float("nan")).endswith("every 60 seconds.")
    assert watcher.watch_screen("the upload is done", float("inf")).endswith("every 3600 seconds.")
    # screen goals that only mention a shell or a command prompt are not commands
    assert watcher.watch_screen("shell prompt comes back").startswith("Watching the screen")
    with pytest.raises(AlfredError, match="3 screen watches"):
        watcher.watch_screen("command prompt shows Done")
    loop.advance(61)
    assert services.vision.shots == 1
