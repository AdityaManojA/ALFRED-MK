"""Proactive: every behaviour is gated by its flag, the session state and its cooldown."""
from __future__ import annotations

import datetime as dt

import pytest
from conftest import FakeSession
from test_scheduler import BASE, FakeLoop, wall

from alfred import bus as bus_mod
from alfred import config
from alfred.services.proactive import CPU_STREAK, Proactive
from alfred.tunables import Tunables

T = Tunables.fast()        # silence 9 s, check-in cooldown 12 s, alert cooldown 3 s, sample 0.6 s


class Session(FakeSession):
    def __init__(self):
        super().__init__()
        self.since, self.mode, self.fail = 999.0, "idle", False

    def say(self, text, **kw):
        if self.fail:
            raise RuntimeError("link down")
        super().say(text, **kw)

    def state(self):
        return self.mode if self.awake else "sleeping"

    def seconds_since_user(self):
        return self.since


@pytest.fixture
def loop(clock):
    return FakeLoop(clock)


@pytest.fixture
def sess():
    return Session()


@pytest.fixture
def samples():
    return {"reading": {"cpu": 5.0, "ram": 40.0}, "count": 0}


@pytest.fixture
def pro(clock, loop, sess, fake_bus, samples):
    def sampler():
        samples["count"] += 1
        return dict(samples["reading"])
    return Proactive(config=config.get_config(), session=sess, bus=fake_bus, tunables=T,
                     now=wall(clock), sampler=sampler)


def on(*flags):
    config.get_config().update({f: True for f in flags})


def tags(sess):
    return [kw.get("tag") for _, kw in sess.said]


def test_everything_off_arms_nothing_and_samples_nothing(pro, loop, sess, samples, fake_bus):
    pro.start(loop)
    fake_bus.publish(bus_mod.StateChanged("idle"))
    assert loop.armed() == []
    loop.advance(5000)
    assert sess.said == [] and samples["count"] == 0


def test_checkin_after_silence_then_cooldown(pro, loop, sess):
    on("proactive_checkins")
    sess.since = 0.0
    pro.start(loop)
    assert [h.when for h in loop.armed()] == [loop.time() + T.checkin_silence_s]
    loop.advance(8.9)
    assert sess.said == []
    sess.since = 999.0
    loop.advance(0.2)
    assert tags(sess) == ["PROACTIVE_CHECK"]
    assert sess.said[0][1]["key"] == "checkin" and sess.said[0][1]["needs_awake"] is True
    loop.advance(T.checkin_cooldown_s - 0.3)
    assert len(sess.said) == 1
    loop.advance(0.3)
    assert len(sess.said) == 2
    assert sess.said[0][0] != sess.said[1][0]        # the focus rotates


@pytest.mark.parametrize("block", ["asleep", "speaking", "busy", "recent"])
def test_checkin_never_while_blocked(pro, loop, sess, block):
    on("proactive_checkins")
    if block == "asleep":
        sess.awake = False
    elif block == "speaking":
        sess.mode = "speaking"
    elif block == "busy":
        sess.busy = True
    else:
        sess.since = 1.0
    pro.start(loop)
    loop.advance(200)
    assert sess.said == []


def test_asleep_checkin_arms_no_timer_until_wake(pro, loop, sess, fake_bus):
    on("proactive_checkins")
    sess.awake = False
    pro.start(loop)
    assert loop.armed() == []
    sess.awake = True
    fake_bus.publish(bus_mod.StateChanged("idle"))
    assert len(loop.armed()) == 1
    loop.advance(1)
    assert tags(sess) == ["PROACTIVE_CHECK"]


def test_failed_say_does_not_cost_the_cooldown(pro, loop, sess):
    on("proactive_checkins")
    sess.fail = True
    pro.start(loop)
    loop.advance(1)
    assert sess.said == []
    sess.fail = False
    loop.advance(1)                                   # one retry period, far less than 12 s
    assert len(sess.said) == 1


def test_switching_checkins_off_cancels_the_timer(pro, loop, sess, fake_bus):
    on("proactive_checkins")
    sess.since = 0.0
    pro.start(loop)
    config.get_config().set("proactive_checkins", False)
    fake_bus.publish(bus_mod.ConfigChanged(frozenset({"proactive_checkins"})))
    assert loop.armed() == []
    on("system_alerts")
    fake_bus.publish(bus_mod.ConfigChanged(frozenset({"system_alerts"})))
    assert len(loop.armed()) == 1
    pro.stop()
    assert loop.armed() == []


def test_morning_brief_once_a_day_on_first_wake(pro, loop, sess, fake_bus, clock):
    on("morning_brief_enabled")
    pro.start(loop)
    fake_bus.publish(bus_mod.StateChanged("listening"))
    assert sess.said == []
    fake_bus.publish(bus_mod.StateChanged("idle"))
    fake_bus.publish(bus_mod.StateChanged("idle"))
    assert tags(sess) == ["STARTUP_BRIEFING"]
    assert sess.said[0][1]["tools_allowed"] is True
    # a restart on the same day does not brief again
    again = Proactive(config=config.get_config(), session=sess, bus=fake_bus, tunables=T,
                      now=wall(clock))
    again._morning_brief()
    assert len(sess.said) == 1
    clock.advance(86400)
    fake_bus.publish(bus_mod.StateChanged("idle"))
    assert len(sess.said) == 2
    assert loop.armed() == []                        # the brief needs no timer


def test_morning_brief_not_while_asleep_and_retried_after_failure(pro, loop, sess, fake_bus):
    on("morning_brief_enabled")
    pro.start(loop)
    sess.awake = False
    fake_bus.publish(bus_mod.StateChanged("idle"))
    sess.awake, sess.fail = True, True
    fake_bus.publish(bus_mod.StateChanged("idle"))
    assert sess.said == []
    sess.fail = False
    fake_bus.publish(bus_mod.StateChanged("idle"))
    assert tags(sess) == ["STARTUP_BRIEFING"]


def test_alert_and_its_cooldown(pro, loop, sess, samples):
    on("system_alerts")
    samples["reading"] = {"cpu": 5.0, "ram": 95.0, "temp": 91.0}
    pro.start(loop)
    assert samples["count"] == 0
    loop.advance(0.6)
    assert samples["count"] == 1 and tags(sess) == ["SYSTEM_ALERT"]
    assert "95 percent" in sess.said[0][0] and "91 degrees" in sess.said[0][0]
    loop.advance(T.alert_cooldown_s - 0.7)
    assert len(sess.said) == 1 and samples["count"] > 2
    loop.advance(1.3)
    assert len(sess.said) == 2


def test_cpu_needs_a_streak(pro, loop, sess, samples):
    on("system_alerts")
    samples["reading"] = {"cpu": 99.0, "ram": 10.0}
    pro.start(loop)
    loop.advance(0.6 * (CPU_STREAK - 1) + 0.01)
    assert sess.said == []
    loop.advance(0.6)
    assert "Processor load" in sess.said[0][0]


@pytest.mark.parametrize("block", ["asleep", "speaking", "busy", "recent"])
def test_alert_never_while_blocked(pro, loop, sess, samples, block):
    on("system_alerts")
    samples["reading"] = {"cpu": 5.0, "ram": 99.0}
    if block == "asleep":
        sess.awake = False
    elif block == "speaking":
        sess.mode = "speaking"
    elif block == "busy":
        sess.busy = True
    else:
        sess.since = 1.0
    pro.start(loop)
    loop.advance(10)
    assert sess.said == []
    if block == "asleep":
        assert samples["count"] == 0
    sess.awake, sess.mode, sess.busy, sess.since = True, "idle", False, 999.0
    if block == "asleep":                             # the session announces the wake
        pro._on_state(bus_mod.StateChanged("idle"))
    loop.advance(0.6)
    assert tags(sess) == ["SYSTEM_ALERT"]            # not lost, only held back


def test_real_sampler_shape():
    from alfred.services.proactive import sample
    reading = sample()
    assert {"cpu", "ram"} <= set(reading) and all(isinstance(v, float) for v in reading.values())


def test_wall_clock_helper_matches_base(clock):
    assert wall(clock)() == BASE and isinstance(BASE, dt.datetime)


def test_alerts_arm_no_timer_while_asleep(pro, loop, sess, samples, fake_bus):
    on("system_alerts")
    pro.start(loop)
    assert len(loop.armed()) == 1
    sess.awake = False
    loop.advance(50)                                  # the pending tick ends the chain
    assert loop.armed() == [] and samples["count"] == 0
    sess.awake = True
    fake_bus.publish(bus_mod.StateChanged("idle"))
    assert len(loop.armed()) == 1
    loop.advance(T.alert_cooldown_s / 5)
    assert samples["count"] == 1


def test_morning_brief_reads_its_file_once_a_day(pro, loop, sess, fake_bus, monkeypatch):
    from alfred import store
    on("morning_brief_enabled")
    pro.start(loop)
    fake_bus.publish(bus_mod.StateChanged("idle"))
    assert tags(sess) == ["STARTUP_BRIEFING"]
    monkeypatch.setattr(store, "load", lambda *a: pytest.fail("read again on a later idle"))
    fake_bus.publish(bus_mod.StateChanged("idle"))
    assert len(sess.said) == 1
