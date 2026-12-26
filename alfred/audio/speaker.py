"""The speaker: one output stream fed from a byte ring, with prebuffer and drain detection."""
from __future__ import annotations

import threading
import time
from typing import Any, Callable

from alfred.audio import devices

_BYTES_PER_SAMPLE = 2
_PREBUFFER_WAIT_S = 0.12     # a reply shorter than the prebuffer still starts after this
_FALLBACK_LATENCY_S = 0.20   # used when the device does not report a sane latency


class Speaker:
    """Implements api.AudioOut. Outlives Gemini sessions and knows nothing about them."""

    def __init__(self, config: Any = None, bus: Any = None, tunables: Any = None,
                 meter: Any = None, stream_factory: Callable[..., Any] | None = None,
                 sd: Any = None, clock: Callable[[], float] = time.monotonic) -> None:
        """stream_factory(**kwargs) builds the stream (default sounddevice.RawOutputStream);
        sd stands in for the sounddevice module. meter defaults to the bus.Meter class."""
        if tunables is None:
            from alfred.tunables import Tunables
            tunables = Tunables()
        if meter is None:
            from alfred.bus import Meter
            meter = Meter
        self._config, self._bus, self._tunables, self._meter = config, bus, tunables, meter
        self._factory, self._sd, self._clock = stream_factory, sd, clock
        self._rate = tunables.out_rate * _BYTES_PER_SAMPLE           # bytes per second
        self._cap = int(tunables.out_queue_s * tunables.out_rate) * _BYTES_PER_SAMPLE
        self._lock = threading.Lock()        # held only for a slice or an append
        self._ring = bytearray()
        self._started = False                # past the prebuffer, audio is coming out
        self._first_at = 0.0                 # when the first byte of this run arrived
        self._idle_since: float | None = clock()
        self._played = False                 # something has reached the device
        self._latency = _FALLBACK_LATENCY_S
        self._stream: Any = None
        self._wanted = False                 # open() was called; a failure waits for reopen()
        self._name = ""
        self._np: Any = None
        self._drained: tuple[Callable[[], None], ...] = ()
        self._taps: tuple[Callable[[bytes], None], ...] = ()

    def open(self) -> None:
        if self._wanted:
            return
        self._wanted = True
        if self._np is None:
            import numpy
            self._np = numpy            # imported here so the audio thread never imports
        t = self._tunables

        def make(device: int | None) -> Any:
            factory = self._factory or devices.backend(self._sd).RawOutputStream
            return factory(samplerate=t.out_rate, channels=1, dtype="int16", blocksize=0,
                           device=device, latency=t.out_latency_s, callback=self._callback)

        stream, self._name = devices.open_stream("output", self._config, self._bus, make,
                                                 self._sd)
        try:
            latency = float(getattr(stream, "latency", 0.0) or 0.0)
        except (TypeError, ValueError):
            latency = 0.0
        self._latency = latency if 0.0 < latency < 1.0 else _FALLBACK_LATENCY_S
        self._stream = stream

    def close(self) -> None:
        self._wanted = False
        stream, self._stream = self._stream, None
        devices.close_stream(stream)
        self.flush()

    def reopen(self) -> None:
        self.close()
        devices.rescan(self._sd)
        self.open()

    def play(self, pcm: bytes) -> None:
        if not pcm:
            return
        for tap in self._taps:
            try:
                tap(pcm)
            except Exception:
                pass                     # the phone link must not break local playback
        stream = self._stream
        if stream is not None and not self._alive(stream):
            self.close()                 # unplugged mid-stream: say so, reopen() retries
            devices.report(self._bus, "output", self._name, False,
                           "Audio output stopped: the device went away")
        if self._stream is None:         # no device: nothing would ever drain the ring,
            self._fire_drained()         # so the turn must not wait for this audio
            return
        with self._lock:
            if not self._ring and not self._started:
                self._first_at = self._clock()
            self._ring += pcm
            over = len(self._ring) - self._cap
            if over > 0:                 # drop the oldest audio, on a sample boundary
                del self._ring[:over + over % _BYTES_PER_SAMPLE]
            self._idle_since = None

    @staticmethod
    def _alive(stream: Any) -> bool:
        try:
            return bool(getattr(stream, "active", True))     # one PortAudio query, no wait
        except Exception:
            return False

    def flush(self) -> None:
        with self._lock:
            was_playing = self._idle_since is None
            self._ring.clear()
            self._started = False
            if was_playing:
                self._idle_since = self._clock()
        self._meter.out = 0.0
        if was_playing:
            self._fire_drained()

    def _callback(self, outdata: Any, frames: int, time_info: Any, status: Any) -> None:
        """PortAudio thread: fills outdata from the ring, silence when there is none."""
        want = len(outdata)
        chunk, drained = b"", False
        with self._lock:
            ring = self._ring
            if not self._started and ring and (
                    len(ring) >= self._tunables.out_prebuffer_bytes
                    or self._clock() - self._first_at >= _PREBUFFER_WAIT_S):
                self._started = True
            if self._started:
                chunk = bytes(ring[:want])
                self._played = True
                del ring[:want]
                if not ring:             # ran dry: the next audio prebuffers again
                    self._started = False
                    self._idle_since = self._clock()
                    drained = True
        outdata[:len(chunk)] = chunk
        outdata[len(chunk):] = bytes(want - len(chunk))
        try:
            self._meter.out = devices.level(chunk, self._np) if chunk else 0.0
        except Exception:
            self._meter.out = 0.0
        if drained:
            self._fire_drained()

    def _fire_drained(self) -> None:
        for fn in self._drained:
            try:
                fn()
            except Exception:
                pass                     # runs on the audio thread: never raise into it

    def pending_s(self) -> float:
        """Seconds of audio still to come out: the ring plus what the device holds."""
        with self._lock:
            queued, idle = len(self._ring), self._idle_since
        if idle is None:
            return queued / self._rate + self._latency
        if not self._played or self._stream is None:
            return 0.0
        return max(0.0, self._latency - (self._clock() - idle))

    def idle_since(self) -> float | None:
        return self._idle_since

    def on_drained(self, fn: Callable[[], None]) -> None:
        """fn runs every time the ring runs dry, once per drain. Adding it twice is one."""
        if fn not in self._drained:
            self._drained = (*self._drained, fn)

    def add_tap(self, fn: Callable[[bytes], None]) -> Callable[[], None]:
        self._taps = (*self._taps, fn)

        def remove() -> None:
            self._taps = tuple(t for t in self._taps if t is not fn)
        return remove

    def device_name(self) -> str:
        return self._name
