"""The microphone: one input stream, level metering, taps and a real reopen."""
from __future__ import annotations

from typing import Any, Callable

from alfred import log
from alfred.audio import devices


class Mic:
    """Implements api.AudioIn. Outlives Gemini sessions and knows nothing about them."""

    def __init__(self, config: Any = None, bus: Any = None, tunables: Any = None,
                 meter: Any = None, stream_factory: Callable[..., Any] | None = None,
                 sd: Any = None) -> None:
        """stream_factory(**kwargs) builds the stream (default sounddevice.RawInputStream);
        sd stands in for the sounddevice module. meter defaults to the bus.Meter class."""
        self._config, self._bus, self._tunables, self._meter = config, bus, tunables, meter
        self._factory, self._sd = stream_factory, sd
        self._stream: Any = None
        self._wanted = False                 # open() was called; a failure waits for reopen()
        self._on_chunk: Callable[[bytes, float], None] | None = None
        self._taps: tuple[Callable[[bytes], None], ...] = ()
        self._name = ""
        self._np: Any = None

    def open(self, on_chunk: Callable[[bytes, float], None]) -> None:
        if self._wanted:
            return
        self._wanted, self._on_chunk = True, on_chunk
        if self._tunables is None:
            from alfred.tunables import Tunables
            self._tunables = Tunables()
        if self._meter is None:
            from alfred.bus import Meter
            self._meter = Meter
        if self._np is None:
            import numpy
            self._np = numpy            # imported here so the audio thread never imports
        t = self._tunables

        def make(device: int | None) -> Any:
            factory = self._factory or devices.backend(self._sd).RawInputStream
            return factory(samplerate=t.mic_rate, channels=1, dtype="int16",
                           blocksize=t.mic_block, device=device, latency="low",
                           callback=self._callback)

        stream, self._name = devices.open_stream("input", self._config, self._bus, make,
                                                 self._sd)
        self._stream = stream

    def _callback(self, indata: Any, frames: int, time_info: Any, status: Any) -> None:
        """PortAudio thread: no locks, no logging."""
        on_chunk = self._on_chunk
        if self._stream is None or on_chunk is None:     # a late block after close()
            return
        pcm = bytes(indata)
        try:
            lvl = devices.level(pcm, self._np)
        except Exception:
            lvl = 0.0
        self._meter.mic = lvl
        for fn in (lambda p: on_chunk(p, lvl), *self._taps):
            try:
                fn(pcm)
            except Exception:
                pass                     # one bad listener must not stop the microphone

    def close(self) -> None:
        self._wanted = False
        stream, self._stream = self._stream, None        # callbacks stop at once
        devices.close_stream(stream)
        if self._meter is not None:
            self._meter.mic = 0.0

    def reopen(self) -> None:
        """Close for real, then open on the device config names now. A microphone that
        is closed stays closed: the next open() reads the new device anyway."""
        on_chunk, wanted = self._on_chunk, self._wanted
        self.close()
        devices.rescan(self._sd)
        if wanted and on_chunk is not None:
            self.open(on_chunk)
        else:
            log.get(__name__).debug("reopen() while closed: nothing to reopen")

    def is_open(self) -> bool:
        return self._stream is not None

    def add_tap(self, fn: Callable[[bytes], None]) -> Callable[[], None]:
        self._taps = (*self._taps, fn)       # replaced, never mutated: safe to iterate

        def remove() -> None:
            self._taps = tuple(t for t in self._taps if t is not fn)
        return remove

    def device_name(self) -> str:
        return self._name
