"""Mic, Speaker and device picking against fake streams. PortAudio is never opened."""
from __future__ import annotations

import sys
from types import SimpleNamespace
from typing import Any

import numpy as np
import pytest

from alfred.audio import devices
from alfred.audio.mic import Mic
from alfred.audio.speaker import Speaker
from alfred.bus import AudioStatus
from alfred.tunables import Tunables


class FakeStream:
    latency = 0.05

    def __init__(self, sd: "FakeSD", **kw: Any) -> None:
        if kw["device"] in sd.broken:
            raise OSError("PortAudio error -9986")
        self.kw, self.running, self.closed = kw, False, False

    def start(self) -> None:
        self.running = True

    def stop(self) -> None:
        self.running = False

    def close(self) -> None:
        self.closed = True

    def feed(self, pcm: bytes) -> None:
        """What PortAudio does with a captured block."""
        self.kw["callback"](pcm, len(pcm) // 2, None, None)

    def pull(self, nbytes: int) -> bytes:
        """What PortAudio does when it wants nbytes of output."""
        out = bytearray(b"\xff" * nbytes)
        self.kw["callback"](out, nbytes // 2, None, None)
        return bytes(out)


class FakeSD:
    """Stands in for the sounddevice module."""
    def __init__(self) -> None:
        self.devs = [{"name": "Built-in Mic", "max_input_channels": 1, "max_output_channels": 0},
                     {"name": "Built-in Out", "max_input_channels": 0, "max_output_channels": 2},
                     {"name": "USB Mic", "max_input_channels": 1, "max_output_channels": 0},
                     {"name": "USB Mic", "max_input_channels": 1, "max_output_channels": 0},
                     {"name": "Headphones", "max_input_channels": 0, "max_output_channels": 2}]
        self.default = SimpleNamespace(device=(0, 1))
        self.broken: set[Any] = set()
        self.streams: list[FakeStream] = []
        self.rescans = 0

    def query_devices(self, index: int | None = None) -> Any:
        return self.devs if index is None else self.devs[index]

    def _make(self, **kw: Any) -> FakeStream:
        self.streams.append(FakeStream(self, **kw))
        return self.streams[-1]

    RawInputStream = RawOutputStream = _make

    def _terminate(self) -> None:
        self.rescans += 1

    def _initialize(self) -> None:
        pass


class Meter:
    mic = 0.0
    out = 0.0


def tone(rms: int, samples: int = 512) -> bytes:
    return np.full(samples, rms, dtype=np.int16).tobytes()


@pytest.fixture
def sd() -> FakeSD:
    devices._live.clear()
    return FakeSD()


@pytest.fixture
def cfg() -> dict:
    return {"input_device": "", "output_device": ""}


def test_no_heavy_import_at_module_load() -> None:
    assert "sounddevice" not in sys.modules


# ---- devices ---------------------------------------------------------------
@pytest.mark.parametrize("rms,want", [(0, 0.0), (60, 0.0), (1330, 0.5), (2600, 1.0), (30000, 1.0)])
def test_level_formula(rms: int, want: float) -> None:
    assert devices.level(tone(rms)) == pytest.approx(want)
    assert devices.level(b"") == 0.0


def test_list_and_pick(sd: FakeSD) -> None:
    assert devices.list_devices("input", sd) == ["Built-in Mic", "USB Mic"]
    assert devices.list_devices("output", sd) == ["Built-in Out", "Headphones"]
    assert devices.pick({"input_device": "USB Mic"}, "input", sd) == (2, "USB Mic")
    assert devices.pick({"output_device": "Headphones"}, "output", sd) == (4, "Headphones")
    assert devices.pick({"input_device": "Unplugged"}, "input", sd) == (None, "Built-in Mic")
    assert devices.pick({"output_device": ""}, "output", sd) == (None, "Built-in Out")
    sd.devs[4]["name"] = "Headphones (Bluetooth Hands-Free) v2"
    saved = {"output_device": "Headphones (Bluetooth Hands-Free)"}
    assert devices.pick(saved, "output", sd)[0] == 4          # 24-character prefix
    sd.query_devices = lambda *a: 1 / 0
    assert devices.list_devices("input", sd) == []


# ---- mic -------------------------------------------------------------------
def test_mic_opens_once_and_reports(sd: FakeSD, cfg: dict, fake_bus: Any) -> None:
    got: list[tuple[bytes, float]] = []
    tapped: list[bytes] = []
    mic = Mic(cfg, fake_bus, meter=Meter, sd=sd)
    remove = mic.add_tap(tapped.append)
    mic.open(lambda pcm, lvl: got.append((pcm, lvl)))
    mic.open(lambda pcm, lvl: 1 / 0)                           # no-op
    assert len(sd.streams) == 1 and mic.is_open() and mic.device_name() == "Built-in Mic"
    kw = sd.streams[0].kw
    assert (kw["samplerate"], kw["blocksize"], kw["channels"], kw["dtype"], kw["device"]) == (
        16000, 512, 1, "int16", None)
    status = fake_bus.last(AudioStatus)
    assert status.ok and status.input_name == "Built-in Mic"
    sd.streams[0].feed(tone(1330))
    assert got == [(tone(1330), pytest.approx(0.5))] and tapped == [tone(1330)]
    assert Meter.mic == pytest.approx(0.5)
    remove()
    sd.streams[0].feed(tone(0))
    assert len(got) == 2 and len(tapped) == 1


def test_mic_reopen_swaps_the_device(sd: FakeSD, cfg: dict, fake_bus: Any) -> None:
    got: list[bytes] = []
    mic = Mic(cfg, fake_bus, meter=Meter, sd=sd)
    mic.open(lambda pcm, lvl: got.append(pcm))
    cfg["input_device"] = "USB Mic"
    mic.reopen()
    old, new = sd.streams
    assert old.closed and not old.running and new.running and new.kw["device"] == 2
    assert mic.device_name() == "USB Mic" and sd.rescans == 1
    assert fake_bus.last(AudioStatus).input_name == "USB Mic"
    new.feed(tone(100))
    old.feed(tone(200))                                        # a late block from the old one
    assert got == [tone(100), tone(200)] or got == [tone(100)]


def test_closed_mic_produces_no_callbacks(sd: FakeSD, cfg: dict) -> None:
    got: list[bytes] = []
    mic = Mic(cfg, meter=Meter, sd=sd)
    mic.open(lambda pcm, lvl: got.append(pcm))
    stream = sd.streams[0]
    mic.close()
    stream.feed(tone(900))
    assert got == [] and stream.closed and not stream.running and not mic.is_open()
    assert Meter.mic == 0.0 and not devices._live


def test_mic_falls_back_to_default_then_fails_softly(sd: FakeSD, cfg: dict,
                                                     fake_bus: Any) -> None:
    cfg["input_device"] = "USB Mic"
    sd.broken = {2}
    mic = Mic(cfg, fake_bus, meter=Meter, sd=sd)
    mic.open(lambda pcm, lvl: None)
    assert mic.is_open() and mic.device_name() == "Built-in Mic"
    mic.close()
    sd.broken = {2, None}
    mic.open(lambda pcm, lvl: None)                            # must not raise
    status = fake_bus.last(AudioStatus)
    assert not status.ok and "-9986" in status.detail and not mic.is_open()
    count = len(fake_bus.of(AudioStatus))
    mic.open(lambda pcm, lvl: None)                            # retried only by reopen()
    assert len(fake_bus.of(AudioStatus)) == count
    sd.broken = set()
    mic.reopen()
    assert mic.is_open() and fake_bus.last(AudioStatus).ok


def test_stream_factory_is_injectable(sd: FakeSD, cfg: dict) -> None:
    made: list[dict] = []
    mic = Mic(cfg, stream_factory=lambda **kw: made.append(kw) or FakeStream(sd, **kw), sd=sd)
    mic.open(lambda pcm, lvl: None)
    assert len(made) == 1 and not sd.streams


# ---- speaker ---------------------------------------------------------------
def speaker(sd: FakeSD, cfg: dict, clock: Any, bus: Any = None, **tun: Any) -> Speaker:
    spk = Speaker(cfg, bus, Tunables(**tun), Meter, sd=sd, clock=clock)
    spk.open()
    return spk


def test_ring_keeps_order_and_prebuffers(sd: FakeSD, cfg: dict, clock: Any) -> None:
    spk = speaker(sd, cfg, clock, out_prebuffer_bytes=8)
    stream = sd.streams[0]
    assert (stream.kw["samplerate"], stream.kw["latency"], stream.kw["dtype"]) == (
        24000, 0.08, "int16")
    spk.play(b"\x01\x02\x03\x04")
    assert stream.pull(4) == bytes(4)                          # under the prebuffer: silence
    assert spk.idle_since() is None
    spk.play(b"\x05\x06\x07\x08")
    spk.play(b"\x09\x0a")
    assert stream.pull(6) == b"\x01\x02\x03\x04\x05\x06"
    assert stream.pull(6) == b"\x07\x08\x09\x0a\x00\x00"       # tail padded with silence
    assert stream.pull(4) == bytes(4)


def test_short_reply_starts_after_the_prebuffer_wait(sd: FakeSD, cfg: dict, clock: Any) -> None:
    spk = speaker(sd, cfg, clock)
    spk.play(b"\x01\x02")
    assert sd.streams[0].pull(2) == bytes(2)
    clock.advance(0.13)
    assert sd.streams[0].pull(2) == b"\x01\x02"


def test_ring_drops_oldest_at_cap(sd: FakeSD, cfg: dict, clock: Any) -> None:
    spk = speaker(sd, cfg, clock, out_rate=4, out_queue_s=1.0, out_prebuffer_bytes=2)
    for chunk in (b"\x01\x01", b"\x02\x02", b"\x03\x03", b"\x04\x04", b"\x05\x05\x06\x06"):
        spk.play(chunk)                                        # 12 bytes into a cap of 8
    assert sd.streams[0].pull(8) == b"\x03\x03\x04\x04\x05\x05\x06\x06"


def test_flush_empties(sd: FakeSD, cfg: dict, clock: Any) -> None:
    spk = speaker(sd, cfg, clock, out_prebuffer_bytes=2)
    fired: list[int] = []
    spk.on_drained(lambda: fired.append(1))
    spk.play(b"\x01\x02\x03\x04")
    spk.flush()
    assert sd.streams[0].pull(4) == bytes(4) and spk.idle_since() == clock.now
    spk.flush()
    assert fired == [1]


def test_on_drained_fires_exactly_once_per_drain(sd: FakeSD, cfg: dict, clock: Any) -> None:
    spk = speaker(sd, cfg, clock, out_prebuffer_bytes=2)
    fired: list[int] = []
    on_drained = lambda: fired.append(1)                       # noqa: E731
    spk.on_drained(on_drained)
    spk.on_drained(on_drained)
    stream = sd.streams[0]
    stream.pull(4)
    assert fired == []                                         # silence is not a drain
    spk.play(tone(1330, 4))
    stream.pull(4)
    assert fired == [] and Meter.out == pytest.approx(0.5) and spk.idle_since() is None
    clock.advance(1.0)
    stream.pull(8)
    assert fired == [1] and spk.idle_since() == clock.now
    stream.pull(8)
    stream.pull(8)
    assert fired == [1] and Meter.out == 0.0
    spk.play(tone(500, 4))
    stream.pull(8)
    assert fired == [1, 1]


def test_pending_s_math(sd: FakeSD, cfg: dict, clock: Any) -> None:
    spk = speaker(sd, cfg, clock)
    assert spk.pending_s() == 0.0                              # idle since long ago
    spk.play(bytes(24000))                                     # 0.5 s of audio
    assert spk.pending_s() == pytest.approx(0.5 + 0.05)        # plus the stream's latency
    sd.streams[0].pull(24000)
    assert spk.pending_s() == pytest.approx(0.05)              # the device is still emptying
    clock.advance(0.03)
    assert spk.pending_s() == pytest.approx(0.02)
    clock.advance(1.0)
    assert spk.pending_s() == 0.0


def test_latency_falls_back_when_the_device_does_not_say(sd: FakeSD, cfg: dict,
                                                         clock: Any) -> None:
    spk = Speaker(cfg, sd=sd, clock=clock,
                  stream_factory=lambda **kw: SimpleNamespace(start=lambda: None, latency=0.0))
    spk.open()
    spk.play(bytes(48000))
    assert spk.pending_s() == pytest.approx(1.0 + 0.20)


def test_taps_hear_what_is_played(sd: FakeSD, cfg: dict, clock: Any) -> None:
    spk = speaker(sd, cfg, clock)
    heard: list[bytes] = []
    remove = spk.add_tap(heard.append)
    spk.play(b"\x01\x02")
    remove()
    spk.play(b"\x03\x04")
    assert heard == [b"\x01\x02"]


def test_portaudio_error_becomes_a_status_not_an_exception(sd: FakeSD, cfg: dict, clock: Any,
                                                           fake_bus: Any) -> None:
    cfg["output_device"] = "Headphones"
    sd.broken = {4, None}
    spk = speaker(sd, cfg, clock, fake_bus)
    status = fake_bus.last(AudioStatus)
    assert not status.ok and status.output_name == "Headphones" and "-9986" in status.detail
    spk.play(bytes(100))                                       # dropped, never blocks
    assert spk.idle_since() is not None and spk.pending_s() == 0.0
    sd.broken = {4}
    spk.reopen()
    assert fake_bus.last(AudioStatus) == AudioStatus(status.input_name, "Built-in Out", True)
    assert spk.device_name() == "Built-in Out"
    spk.close()
    assert sd.streams[-1].closed and not devices._live


# ---- review regressions ----------------------------------------------------
def test_reopen_leaves_a_closed_mic_closed(sd: FakeSD, cfg: dict) -> None:
    mic = Mic(cfg, meter=Meter, sd=sd)
    mic.reopen()                                               # never opened
    mic.open(lambda pcm, lvl: None)
    mic.close()
    cfg["input_device"] = "USB Mic"
    mic.reopen()                                               # device changed while asleep
    assert len(sd.streams) == 1 and not mic.is_open()
    mic.open(lambda pcm, lvl: None)
    assert sd.streams[-1].kw["device"] == 2                    # the next open uses the new one


def test_stream_that_will_not_start_is_closed(sd: FakeSD, cfg: dict, fake_bus: Any) -> None:
    made: list[FakeStream] = []

    def factory(**kw: Any) -> FakeStream:
        made.append(FakeStream(sd, **kw))
        made[-1].start = lambda: 1 / 0                         # type: ignore[method-assign]
        return made[-1]

    mic = Mic(cfg, fake_bus, meter=Meter, stream_factory=factory, sd=sd)
    mic.open(lambda pcm, lvl: None)
    assert not mic.is_open() and not fake_bus.last(AudioStatus).ok
    assert made and all(s.closed for s in made) and not devices._live


def test_no_speaker_still_reports_a_drain(sd: FakeSD, cfg: dict, clock: Any) -> None:
    sd.broken = {None}
    spk = speaker(sd, cfg, clock)
    fired: list[int] = []
    spk.on_drained(lambda: fired.append(1))
    spk.play(bytes(100))                                       # dropped: the turn must not wait
    assert fired == [1] and spk.idle_since() is not None and spk.pending_s() == 0.0


def test_unplugged_speaker_is_reported_and_reopens(sd: FakeSD, cfg: dict, clock: Any,
                                                   fake_bus: Any) -> None:
    spk = speaker(sd, cfg, clock, fake_bus)
    fired: list[int] = []
    spk.on_drained(lambda: fired.append(1))
    spk.play(bytes(100))
    dead = sd.streams[0]
    dead.active = False                                        # PortAudio stopped the stream
    spk.play(bytes(100))
    status = fake_bus.last(AudioStatus)
    assert not status.ok and "went away" in status.detail and dead.closed
    assert fired and spk.idle_since() is not None and spk.pending_s() == 0.0
    spk.reopen()
    sd.streams[-1].active = True
    spk.play(b"\x01\x02")
    assert fake_bus.last(AudioStatus).ok and spk.idle_since() is None
