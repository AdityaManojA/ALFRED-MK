"""Wake word: one thread that owns openwakeword, fed 512-sample blocks by the audio thread."""
from __future__ import annotations

import collections
import queue
import threading
import time
from typing import Any, Callable

from alfred import bus as bus_mod
from alfred import log, paths
from alfred.audio import voiceprint
from alfred.tunables import Tunables

FRAME_BYTES = 1280 * 2     # openwakeword's native 80 ms frame
QUEUE_CAP = 60             # blocks; the oldest is dropped beyond this
WINDOW = 19                # frames (about 1.5 s) kept for the RMS floor and the voice check
FLUSH_FRAMES = 20          # silent frames that clear the model's rolling feature window

_log = log.get(__name__)


def _load_model() -> Any:
    path = paths.model("alfred.onnx")
    if not path.is_file():
        raise FileNotFoundError(path.name)
    from openwakeword.model import Model      # about 2.4 s: wake thread only
    return Model(wakeword_models=[str(path)], inference_framework="onnx")


class WakeWord:
    """Implements api.WakeListener. No thread exists before start() or after stop()."""

    def __init__(self, config: Any = None, bus: bus_mod.Bus | None = None, services: Any = None,
                 tunables: Tunables | None = None, *, verifier: Any = None,
                 load: Callable[[], Any] = _load_model,
                 clock: Callable[[], float] = time.monotonic) -> None:
        self._bus = bus
        self._t = tunables or Tunables()
        self._verifier = verifier or voiceprint.Voiceprint()
        self._load, self._clock = load, clock
        self._model: Any = None                 # kept across start/stop: loading is the slow part
        self._model_lock = threading.Lock()     # one thread at a time touches the model
        self._lock = threading.RLock()          # start/stop against the thread's status report
        self._status = "off"
        self._q: queue.Queue[bytes | None] | None = None
        self._stop: threading.Event | None = None
        self._on_wake: Callable[[float], None] | None = None
        self._quiet_until = 0.0
        self.thread: threading.Thread | None = None
        self.enrolment = (voiceprint.Enrolment(bus, services, config, self._verifier)
                          if bus is not None else None)

    def status(self) -> str:
        return self._status

    def _set(self, status: str) -> None:
        if status != self._status:
            self._status = status
            if self._bus is not None:
                self._bus.publish(bus_mod.WakeStatus(status))

    def start(self, on_wake: Callable[[float], None]) -> None:
        with self._lock:
            self._on_wake = on_wake
            if self._stop is not None:
                return
            self._q, self._stop = queue.Queue(maxsize=QUEUE_CAP), threading.Event()
            if self._model is None and self._status != "unavailable":
                self._set("loading")
            self.thread = threading.Thread(target=self._run, args=(self._q, self._stop),
                                           name="wake", daemon=True)
            self.thread.start()

    def stop(self) -> None:
        """Returns at once; the thread leaves at its next queue read (or when loading ends)."""
        with self._lock:
            q, stop = self._q, self._stop
            self._q = self._stop = None
            if stop is None or q is None:
                return
            stop.set()
            self._put(q, None)
            if self._status != "unavailable":
                self._set("off")

    def feed(self, pcm: bytes) -> None:
        q = self._q
        if q is not None:
            self._put(q, pcm)

    @staticmethod
    def _put(q: "queue.Queue[bytes | None]", item: bytes | None) -> None:
        while True:
            try:
                return q.put_nowait(item)
            except queue.Full:
                try:
                    q.get_nowait()
                except queue.Empty:
                    pass

    def _run(self, q: "queue.Queue[bytes | None]", stop: threading.Event) -> None:
        with self._model_lock:                 # a restart waits here until the old thread left
            self._listen(q, stop)

    def _listen(self, q: "queue.Queue[bytes | None]", stop: threading.Event) -> None:
        try:
            if self._model is None:
                self._model = self._load()
            model = self._model
            import numpy as np
            if not stop.is_set():
                self._flush(model)
        except Exception as exc:               # missing model, missing package, bad file
            _log.warning("wake word unavailable: %s", exc)
            with self._lock:
                if self._stop is stop:
                    self._q = self._stop = None
                    self._set("unavailable")
            return
        with self._lock:
            if self._stop is stop:
                self._set("ready")
        buf = bytearray()
        rms: collections.deque[float] = collections.deque(maxlen=WINDOW)
        audio: collections.deque[bytes] = collections.deque(maxlen=WINDOW)
        hits = 0
        while True:
            item = q.get()
            if item is None or stop.is_set():
                return
            buf += item
            while len(buf) >= FRAME_BYTES and not stop.is_set():
                raw = bytes(buf[:FRAME_BYTES])
                del buf[:FRAME_BYTES]
                frame = np.frombuffer(raw, dtype=np.int16)
                score = float(max(model.predict(frame).values(), default=0.0))
                rms.append(float(np.sqrt(np.mean(frame.astype(np.float32) ** 2))))
                audio.append(raw)
                # the score peaks after the word, when the current frame may already be
                # silent, so the level floor looks at the whole window
                loud = max(rms) >= self._t.wake_rms_min
                hits = hits + 1 if score >= self._t.wake_threshold and loud else 0
                if hits < self._t.wake_frames:
                    continue
                hits = 0
                now = self._clock()
                if now < self._quiet_until:
                    continue
                self._quiet_until = now + self._t.wake_cooldown_s
                self._candidate(score, b"".join(audio), q, stop)
                if not stop.is_set():
                    self._flush(model)
                rms.clear()
                audio.clear()
                buf.clear()

    def _candidate(self, score: float, pcm: bytes, q: "queue.Queue[bytes | None]",
                   stop: threading.Event) -> None:
        try:
            if self.enrolment is not None and self.enrolment.active():
                return                         # the phrase is being recorded, not spoken to us
            if self._verifier.has_profile():
                matched, voice = self._verifier.verify(pcm)
                if not matched:
                    log.event(_log, "wake_rejected", score=round(score, 3), voice=round(voice, 3))
                    return
            while True:                        # what is queued is the tail of the same utterance
                try:
                    if q.get_nowait() is None:
                        q.put_nowait(None)     # keep a stop request
                        break
                except queue.Empty:
                    break
            if stop.is_set():                  # stopped while the voice was being checked
                return
            log.event(_log, "wake", score=round(score, 3))
            if self._on_wake is not None:
                self._on_wake(score)
        except Exception:
            _log.exception("wake handler failed")

    @staticmethod
    def _flush(model: Any) -> None:
        import numpy as np
        silence = np.zeros(FRAME_BYTES // 2, dtype=np.int16)
        for _ in range(FLUSH_FRAMES):
            model.predict(silence)
