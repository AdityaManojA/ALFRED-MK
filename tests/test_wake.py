"""Wake word thread: detection rules, queue, lifecycle, voice gate. Fake model, no audio."""
from __future__ import annotations

import sys
import threading
from pathlib import Path

import numpy as np
import pytest

from alfred import bus as bus_mod
from alfred import proc
from alfred.audio.wake import FLUSH_FRAMES, FRAME_BYTES, QUEUE_CAP, WakeWord
from alfred.tunables import Tunables
from conftest import FakeBus, FakeClock

REPO = Path(__file__).resolve().parents[1]
HIT, MISS = 0.5, 0.01


def frame(score: float, loud: bool = True) -> bytes:
    """One 80 ms frame; the fake model reads its score from the first sample."""
    data = np.full(1280, 1000 if loud else 0, dtype=np.int16)
    data[0] = int(score * 1000)
    return data.tobytes()


class FakeModel:
    def __init__(self) -> None:
        self.seen = 0              # non-silent frames
        self.flushed = 0           # all-zero frames
        self._cond = threading.Condition()

    def predict(self, x: np.ndarray) -> dict[str, float]:
        assert x.dtype == np.int16 and len(x) == 1280
        with self._cond:
            if x.any():
                self.seen += 1
            else:
                self.flushed += 1
            self._cond.notify_all()
        return {"alfred": x[0] / 1000.0}

    def wait_seen(self, n: int) -> None:
        with self._cond:
            assert self._cond.wait_for(lambda: self.seen >= n, timeout=2), self.seen


class FakeVerifier:
    def __init__(self, profile: bool = False, match: bool = True) -> None:
        self.profile, self.match = profile, match
        self.clips: list[bytes] = []

    def has_profile(self) -> bool:
        return self.profile

    def verify(self, pcm: bytes) -> tuple[bool, float]:
        self.clips.append(pcm)
        return self.match, 0.9 if self.match else 0.1


class Rig:
    def __init__(self, verifier: FakeVerifier | None = None, **kw) -> None:
        self.model, self.clock, self.bus = FakeModel(), FakeClock(), FakeBus()
        self.verifier = verifier or FakeVerifier()
        self.wakes: list[float] = []
        self.woke = threading.Event()
        kw.setdefault("load", lambda: self.model)
        self.w = WakeWord(bus=self.bus, tunables=Tunables(), verifier=self.verifier,
                          clock=self.clock, **kw)
        self.fed = 0

    def on_wake(self, score: float) -> None:
        self.wakes.append(score)
        self.woke.set()

    def start(self) -> "Rig":
        self.w.start(self.on_wake)
        return self

    def play(self, *frames: bytes) -> None:
        """Feed frames plus a marker and wait until the thread is past all of them."""
        for f in (*frames, frame(MISS)):
            for i in range(0, FRAME_BYTES, 1024):      # 512-sample blocks, as the mic sends
                self.w.feed(f[i:i + 1024])
        self.fed += len(frames) + 1
        self.model.wait_seen(self.fed)

    def hit(self) -> None:
        self.woke.clear()
        for f in (frame(HIT), frame(HIT)):
            self.w.feed(f)
        assert self.woke.wait(2)
        self.fed = self.model.seen

    def close(self) -> None:
        thread = self.w.thread
        self.w.stop()
        if thread is not None:
            thread.join(2)
            assert not thread.is_alive()


@pytest.fixture
def rig():
    r = Rig()
    yield r
    r.close()


def test_two_consecutive_frames_needed(rig: Rig) -> None:
    rig.start()
    rig.play(frame(HIT), frame(MISS), frame(HIT), frame(MISS))
    assert rig.wakes == []
    rig.hit()
    assert rig.wakes == [HIT]
    assert rig.w.status() == "ready" and rig.bus.last(bus_mod.WakeStatus).status == "ready"


def test_threshold_is_inclusive_and_below_is_ignored(rig: Rig) -> None:
    rig.start()
    rig.play(frame(0.037), frame(0.037), frame(0.037))
    assert rig.wakes == []
    rig.woke.clear()
    rig.w.feed(frame(0.038) + frame(0.038))
    assert rig.woke.wait(2)


def test_rms_floor_blocks_quiet_audio_but_window_remembers_speech(rig: Rig) -> None:
    rig.start()
    rig.play(frame(HIT, loud=False), frame(HIT, loud=False), frame(HIT, loud=False))
    assert rig.wakes == []
    # the word was loud, the score arrives on frames that are already quiet
    rig.woke.clear()
    rig.w.feed(frame(MISS) + frame(HIT, loud=False) + frame(HIT, loud=False))
    assert rig.woke.wait(2)


def test_cooldown_and_flush_after_hit(rig: Rig) -> None:
    rig.start()
    rig.hit()
    rig.play()                                          # marker: the post-hit flush is done
    assert rig.model.flushed == 2 * FLUSH_FRAMES        # at start and after the hit
    rig.clock.advance(1.0)
    rig.play(frame(HIT), frame(HIT))
    assert len(rig.wakes) == 1
    rig.clock.advance(0.3)
    rig.hit()
    assert len(rig.wakes) == 2


def test_queue_drops_oldest_and_feed_never_blocks() -> None:
    gate = threading.Event()
    model = FakeModel()

    def slow_load() -> FakeModel:
        gate.wait(2)
        return model

    rig = Rig(load=slow_load).start()
    assert rig.w.status() == "loading"
    for i in range(QUEUE_CAP + 10):
        rig.w.feed(i.to_bytes(2, "little") * 512)
    q = rig.w._q
    assert q.qsize() == QUEUE_CAP
    assert q.queue[0][:2] == (10).to_bytes(2, "little")
    assert q.queue[-1][:2] == (QUEUE_CAP + 9).to_bytes(2, "little")
    gate.set()
    rig.close()


def test_no_thread_before_start_or_after_stop(rig: Rig) -> None:
    def wake_threads() -> list[threading.Thread]:
        return [t for t in threading.enumerate() if t.name == "wake"]

    assert rig.w.thread is None and wake_threads() == [] and rig.w.status() == "off"
    rig.w.feed(frame(HIT))                              # ignored, nothing queued
    assert rig.w._q is None
    rig.start()
    rig.start()                                         # second start: still one thread
    assert len(wake_threads()) == 1
    rig.play(frame(MISS))
    rig.close()
    assert wake_threads() == [] and rig.w.status() == "off"
    assert [e.status for e in rig.bus.of(bus_mod.WakeStatus)] == ["loading", "ready", "off"]
    rig.start()                                         # restart reuses the loaded model
    rig.hit()
    assert rig.wakes == [HIT]


def test_stop_during_load_never_reports_ready() -> None:
    gate = threading.Event()
    model = FakeModel()

    def slow_load() -> FakeModel:
        gate.wait(2)
        return model

    rig = Rig(load=slow_load).start()
    thread = rig.w.thread
    rig.w.stop()
    gate.set()
    thread.join(2)
    assert not thread.is_alive() and rig.w.status() == "off"
    assert "ready" not in [e.status for e in rig.bus.of(bus_mod.WakeStatus)]


def test_import_failure_is_unavailable_not_an_exception() -> None:
    def broken() -> None:
        raise ImportError("No module named 'openwakeword'")

    rig = Rig(load=broken).start()
    rig.w.thread.join(2)
    assert not rig.w.thread.is_alive()
    assert rig.w.status() == "unavailable"
    assert rig.bus.last(bus_mod.WakeStatus) == bus_mod.WakeStatus("unavailable")
    rig.w.feed(frame(HIT))
    rig.w.stop()
    assert rig.w.status() == "unavailable"


def test_missing_model_file_is_unavailable() -> None:
    bus = FakeBus()
    w = WakeWord(bus=bus)                               # real loader, empty temp code root
    w.start(lambda score: None)
    w.thread.join(2)
    assert w.status() == "unavailable" and bus.last(bus_mod.WakeStatus).status == "unavailable"


def test_voice_gate_blocks_other_voices() -> None:
    rig = Rig(FakeVerifier(profile=True, match=False)).start()
    rig.play(frame(MISS), frame(HIT), frame(HIT))
    assert rig.wakes == []
    assert len(rig.verifier.clips) == 1 and len(rig.verifier.clips[0]) == 3 * FRAME_BYTES
    rig.close()


def test_voice_gate_passes_the_owner_and_is_skipped_without_profile() -> None:
    owner = Rig(FakeVerifier(profile=True, match=True)).start()
    owner.hit()
    assert owner.wakes == [HIT] and len(owner.verifier.clips) == 1
    owner.close()
    nobody = Rig(FakeVerifier(profile=False, match=False)).start()
    nobody.hit()
    assert nobody.wakes == [HIT] and nobody.verifier.clips == []
    nobody.close()


def test_no_wake_after_stop_during_the_voice_check() -> None:
    gate, entered = threading.Event(), threading.Event()

    class Slow(FakeVerifier):
        def verify(self, pcm: bytes) -> tuple[bool, float]:
            entered.set()
            gate.wait(2)
            return True, 0.9

    rig = Rig(Slow(profile=True)).start()
    rig.w.feed(frame(HIT) + frame(HIT))
    assert entered.wait(2)
    thread = rig.w.thread
    rig.w.stop()                                        # e.g. woken by hand meanwhile
    gate.set()
    thread.join(2)
    assert not thread.is_alive() and rig.wakes == []


def test_restart_waits_for_the_old_thread_before_touching_the_model() -> None:
    rig = Rig()
    gate, entered = threading.Event(), threading.Event()

    def slow_handler(score: float) -> None:
        entered.set()
        gate.wait(2)

    rig.w.start(slow_handler)
    rig.w.feed(frame(HIT) + frame(HIT))
    assert entered.wait(2)
    old = rig.w.thread
    rig.w.stop()
    rig.start()                                         # asleep again while the old one is busy
    old.join(0.1)
    assert old.is_alive() and rig.model.flushed == FLUSH_FRAMES   # the new thread is waiting
    assert rig.w.status() == "off"
    gate.set()
    old.join(2)
    rig.fed = rig.model.seen
    rig.play()                                          # the new thread took over
    assert rig.model.flushed == 2 * FLUSH_FRAMES        # the stopped thread did not flush again
    rig.clock.advance(2.0)                              # past the cooldown of the first hit
    rig.w.start(rig.on_wake)
    rig.hit()
    assert rig.wakes == [HIT] and rig.w.status() == "ready"
    rig.close()


def test_candidates_are_ignored_while_enrolment_records() -> None:
    rig = Rig(FakeVerifier(profile=True, match=True)).start()
    assert rig.w.enrolment._busy.acquire(blocking=False)     # an enrolment is running
    rig.play(frame(HIT), frame(HIT))
    assert rig.wakes == [] and rig.verifier.clips == []
    rig.w.enrolment._busy.release()
    rig.clock.advance(2.0)
    rig.hit()
    assert rig.wakes == [HIT]
    rig.close()


def test_failing_wake_handler_does_not_kill_the_thread(rig: Rig) -> None:
    calls: list[float] = []

    def boom(score: float) -> None:
        calls.append(score)
        rig.woke.set()
        raise RuntimeError("handler bug")

    rig.w.start(boom)
    rig.hit()
    rig.play(frame(MISS))
    assert calls == [HIT] and rig.w.thread.is_alive()


def test_import_loads_no_heavy_module(tmp_path: Path) -> None:
    code = (
        "import sys, threading\n"
        "import alfred.audio.wake, alfred.audio.voiceprint\n"
        "heavy = {'numpy', 'openwakeword', 'onnxruntime', 'scipy', 'sounddevice'}\n"
        "print(sorted(heavy & set(sys.modules)), threading.active_count())\n"
    )
    proc.use(None)
    result = proc.run([sys.executable, "-c", code], cwd=str(REPO), timeout=30,
                      env={"HOME": str(tmp_path), "PYTHONDONTWRITEBYTECODE": "1"})
    assert (result.code, result.out.strip()) == (0, "[] 1"), result.err
