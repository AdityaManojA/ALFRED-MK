"""Speaker verification and enrolment: CAM++ embeddings against ~/.alfred/voice_profiles."""
from __future__ import annotations

import functools
import os
import threading
import time
from typing import TYPE_CHECKING, Any, Callable

from alfred import AlfredError, log, paths, store
from alfred import bus as bus_mod

if TYPE_CHECKING:
    import numpy as np

RATE = 16000
MIN_S, MAX_S, MIN_RMS, MAX_CLIP = 0.40, 4.00, 50.0, 0.01
DEFAULT_THRESHOLD = 0.52
SAMPLES = 3            # clips per enrolment
CLIP_S = 2.0           # length of one enrolment clip

Embed = Callable[["np.ndarray"], "np.ndarray"]   # int16 mono 16 kHz -> embedding vector
_log = log.get(__name__)


@functools.lru_cache(maxsize=1)
def _mel() -> "np.ndarray":
    import numpy as np
    top = 2595 * np.log10(1 + (RATE / 2) / 700)
    hz = 700 * (10 ** (np.linspace(0, top, 82) / 2595) - 1)
    bins = np.floor(513 * hz / RATE).astype(int)
    bank = np.zeros((80, 257))
    for m in range(80):
        lo, mid, hi = (int(b) for b in bins[m:m + 3])
        for k in range(lo, mid):
            bank[m, k] = (k - lo) / (mid - lo + 1e-9)
        for k in range(mid, hi):
            bank[m, k] = (hi - k) / (hi - mid + 1e-9)
    return bank


def fbank(audio: "np.ndarray") -> "np.ndarray":
    """80-bin log mel features, mean-normalised, shape [1, T, 80].

    Must stay numerically equal to the legacy numpy path (25 ms Hamming, 10 ms hop,
    512 FFT, HTK mel): the profiles already on disk were enrolled with it."""
    import numpy as np
    x = np.asarray(audio, dtype=np.float32).ravel()
    if len(x) < 6400:
        x = np.pad(x, (0, 6400 - len(x)))
    n = 1 + (len(x) - 400) // 160
    frames = x[np.arange(400)[None, :] + (np.arange(n) * 160)[:, None]] * np.hamming(400)
    power = np.abs(np.fft.rfft(frames, n=512)) ** 2 / 512
    fb = power @ _mel().T
    fb = 10 * np.log10(np.where(fb == 0, np.finfo(float).eps, fb))
    fb -= fb.mean(axis=0, keepdims=True)
    return fb.astype(np.float32)[None]


class _Campplus:
    """models/speaker_verifier.onnx on the CPU; the session is created on first use."""

    def __init__(self) -> None:
        self._session: Any = None
        self._lock = threading.Lock()

    def __call__(self, audio: "np.ndarray") -> "np.ndarray":
        with self._lock:
            if self._session is None:
                path = paths.model("speaker_verifier.onnx")
                if not path.is_file():
                    raise FileNotFoundError(path.name)
                import onnxruntime as ort
                opts = ort.SessionOptions()
                opts.inter_op_num_threads = 1
                opts.intra_op_num_threads = 2
                self._session = ort.InferenceSession(
                    str(path), sess_options=opts, providers=["CPUExecutionProvider"])
            session = self._session
        return session.run(None, {session.get_inputs()[0].name: fbank(audio)})[0][0]


def _pcm(audio: "bytes | np.ndarray") -> "np.ndarray":
    import numpy as np
    if isinstance(audio, (bytes, bytearray, memoryview)):
        return np.frombuffer(audio, dtype=np.int16)
    return np.asarray(audio, dtype=np.int16).ravel()


def _rms(x: "np.ndarray") -> float:
    import numpy as np
    return float(np.sqrt(np.mean(x.astype(np.float32) ** 2))) if len(x) else 0.0


def _unit(vec: Any) -> "np.ndarray":
    import numpy as np
    v = np.asarray(vec, dtype=np.float32).ravel()
    norm = float(np.linalg.norm(v))
    return v / norm if norm > 1e-9 else np.zeros_like(v)


def fuse(vec: "np.ndarray", profile: dict[str, Any]) -> float | None:
    """0.50 centroid + 0.35 best template + 0.15 mean of the top three templates.
    None when the profile holds no usable vector."""
    def cos(other: Any) -> float | None:
        u = _unit(other)
        return float(vec @ u) if u.any() and len(u) == len(vec) else None

    centroid = cos(profile.get("centroid_embedding") or [0.0])
    scored = [cos(t) for t in profile.get("template_embeddings") or []]
    top = sorted((s for s in scored if s is not None), reverse=True)[:3]
    if not top:
        return centroid
    mean3 = sum(top) / len(top)
    if centroid is None:
        return 0.70 * top[0] + 0.30 * mean3
    return 0.50 * centroid + 0.35 * top[0] + 0.15 * mean3


def check_sample(audio: "bytes | np.ndarray") -> str:
    """'' when the clip is good enough to enrol from, else what was wrong with it."""
    import numpy as np
    x = _pcm(audio)
    seconds = len(x) / RATE
    if seconds < MIN_S:
        return "That was too short. Say the whole phrase."
    if seconds > MAX_S:
        return "That was too long. Say only the phrase."
    if _rms(x) < MIN_RMS:
        return "I could not hear that. Speak up a little."
    if float(np.mean(np.abs(x.astype(np.int32)) >= 32700)) > MAX_CLIP:
        return "The microphone clipped. Lower the input volume."
    return ""


class Voiceprint:
    """Verifies a clip against the enrolled profiles and writes new profiles."""

    def __init__(self, embed: Embed | None = None) -> None:
        self._embed: Embed = embed or _Campplus()

    def profiles(self) -> list[dict[str, Any]]:
        """Every usable profile, read from disk on each call (legacy schema 1, unchanged)."""
        found = []
        for path in sorted(paths.voice_profiles_dir().glob("*.json")):
            try:
                data = store.read_json(path, {})
                model = (data.get("metadata") or {}).get("model", "campplus")
            except (OSError, AttributeError):      # unreadable, or metadata is not an object
                continue
            usable = data.get("template_embeddings") or data.get("centroid_embedding")
            if usable and data.get("schema_version", 1) == 1 and model == "campplus":
                found.append(data)
        return found

    def has_profile(self) -> bool:
        return bool(self.profiles())

    def verify(self, audio: "bytes | np.ndarray") -> tuple[bool, float]:
        """(any profile matched at its own threshold, best fused score). Never raises:
        any failure, including a missing model or a damaged profile, is a refusal."""
        try:
            profiles, x = self.profiles(), _pcm(audio)
            if not profiles or len(x) < 0.30 * RATE or _rms(x) < 40.0:
                return False, 0.0
            vec = _unit(self._embed(x))
            best, matched = -1.0, False
            for profile in profiles:
                score = fuse(vec, profile)
                if score is not None:
                    limit = float(profile.get("threshold") or 0)
                    matched |= score >= (limit if limit > 0 else DEFAULT_THRESHOLD)
                    best = max(best, score)
        except Exception as exc:
            _log.warning("speaker check failed: %s", exc)
            return False, 0.0
        return matched, max(0.0, best)

    def enrol(self, name: str, samples: "list[bytes | np.ndarray]") -> dict[str, Any]:
        """Build and save a profile from two or more clips of the same voice. Raises
        AlfredError with a sentence the user can act on. Keeps no recording."""
        import numpy as np
        name = name.strip() or "User"
        if len(samples) < 2:
            raise AlfredError("I need at least two voice samples.")
        for i, sample in enumerate(samples, 1):
            problem = check_sample(sample)
            if problem:
                raise AlfredError(f"Sample {i}: {problem}")
        try:
            vecs = [_unit(self._embed(_pcm(s))) for s in samples]
        except Exception as exc:
            _log.warning("speaker embedding failed: %s", exc)
            raise AlfredError("The voice model is not available.") from None
        n = len(vecs)
        floor = 0.32 if n >= 7 else 0.35 if n > 3 else 0.40
        sims = [float(vecs[i] @ vecs[j]) for i in range(n) for j in range(i + 1, n)]
        if min(sims) < floor:
            raise AlfredError("Those samples do not sound like the same voice. Please start again.")
        mean = float(np.mean(sims))
        profile_id = name.lower().replace(" ", "_")
        profile = {
            "schema_version": 1,
            "profile_id": profile_id,
            "user_name": name,
            "enrolled_at": time.time(),
            "template_embeddings": [v.tolist() for v in vecs],
            "centroid_embedding": _unit(np.mean(vecs, axis=0)).tolist(),
            "threshold": float(np.clip(mean * 0.85, 0.48, 0.58)),
            "sample_count": n,
            "metadata": {"avg_pairwise_sim": mean, "model": "campplus"},
        }
        safe = "".join(c for c in profile_id if c.isalnum() or c in "-_") or "user"
        path = paths.voice_profiles_dir() / f"{safe}.json"
        store.atomic_write_json(path, profile)
        try:                       # a voiceprint is biometric data: owner-only, as legacy did
            os.chmod(path.parent, 0o700)
            os.chmod(path, 0o600)
        except OSError:
            pass
        return profile


class Enrolment:
    """EnrolVoiceRequested -> record SAMPLES clips from the open mic -> save a profile.
    Publishes EnrolVoiceProgress for each step and once with done=True."""

    def __init__(self, bus: bus_mod.Bus, services: Any = None, config: Any = None,
                 voiceprint: Voiceprint | None = None, *, clip_s: float = CLIP_S,
                 wait_s: float = 6.0) -> None:
        self._bus, self._services, self._config = bus, services, config
        self._voiceprint = voiceprint or Voiceprint()
        self._clip_bytes = int(clip_s * RATE) * 2
        self._wait_s = wait_s
        self._busy = threading.Lock()
        self.thread: threading.Thread | None = None
        bus.subscribe(bus_mod.EnrolVoiceRequested, self._on_request)

    def active(self) -> bool:
        return self._busy.locked()

    def _on_request(self, _event: Any) -> None:
        # the publisher is the UI thread: hand off at once; a second request mid-run is ignored
        if self._busy.acquire(blocking=False):
            self.thread = threading.Thread(target=self._run, name="enrol", daemon=True)
            self.thread.start()

    def _say(self, step: int, message: str, *, done: bool = False, ok: bool = False) -> None:
        self._bus.publish(bus_mod.EnrolVoiceProgress(step, SAMPLES, message, done, ok))

    def _run(self) -> None:
        try:
            self._flow()
            self._say(SAMPLES, "Voice profile saved.", done=True, ok=True)
        except AlfredError as exc:
            self._say(0, str(exc), done=True)
        except Exception:
            _log.exception("voice enrolment failed")
            self._say(0, "Voice enrolment failed.", done=True)
        finally:
            self._busy.release()

    def _flow(self) -> None:
        mic = getattr(self._services, "audio_in", None)
        if mic is None or not mic.is_open():
            raise AlfredError("The microphone is off. Unmute or wake me, then try again.")
        phrase = f"Hey {getattr(self._config, 'assistant_name', '') or 'Alfred'}"
        samples: list[bytes] = []
        retries, note = 0, ""
        while len(samples) < SAMPLES:
            step = len(samples) + 1
            self._say(step, f"{note}Sample {step} of {SAMPLES}. Say '{phrase}' now.")
            clip = self._record(mic)
            problem = check_sample(clip) if clip else "I got no audio from the microphone."
            if not problem:
                samples.append(clip)
                note = ""
                continue
            retries += 1
            if retries >= 3 or not clip:
                raise AlfredError(problem)
            note = problem + " "
        self._voiceprint.enrol(getattr(self._config, "user_name", "") or "User", samples)

    def _record(self, mic: Any) -> bytes:
        buf, full, need = bytearray(), threading.Event(), self._clip_bytes

        def tap(pcm: bytes) -> None:       # audio thread
            if not full.is_set():
                buf.extend(pcm)
                if len(buf) >= need:
                    full.set()

        remove = mic.add_tap(tap)
        try:
            full.wait(self._wait_s)
        finally:
            remove()
        return bytes(buf[:need]) if full.is_set() else b""
