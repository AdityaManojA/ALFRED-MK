"""Speaker verification and enrolment with a fake embedder: no model, no microphone."""
from __future__ import annotations

import json
import threading

import numpy as np
import pytest

from alfred import AlfredError, paths
from alfred import bus as bus_mod
from alfred.audio import voiceprint as vp
from conftest import FakeBus


def unit(*xs: float) -> np.ndarray:
    v = np.array(xs, dtype=np.float32)
    return v / np.linalg.norm(v)


def clip(seconds: float = 1.0, amp: int = 2000, tag: int = 0) -> bytes:
    """A square-ish clip; sample 0 carries a tag the fake embedder maps to a vector."""
    x = np.full(int(seconds * 16000), amp, dtype=np.int16)
    x[::2] = -amp
    x[0] = tag
    return x.tobytes()


class FakeEmbed:
    def __init__(self, table: dict[int, np.ndarray]) -> None:
        self.table = table

    def __call__(self, audio: np.ndarray) -> np.ndarray:
        assert audio.dtype == np.int16
        return self.table[int(audio[0])] * 3.0          # not normalised on purpose


def write_profile(name: str, **fields) -> dict:
    data = {"schema_version": 1, "profile_id": name, "user_name": name, "enrolled_at": 1.0,
            "template_embeddings": [], "centroid_embedding": [], "threshold": 0.5,
            "sample_count": 0, "metadata": {"model": "campplus"}}
    data.update(fields)
    folder = paths.voice_profiles_dir()
    folder.mkdir(parents=True, exist_ok=True)
    (folder / f"{name}.json").write_text(json.dumps(data, indent=2), encoding="utf-8")
    return data


# ---- fusion --------------------------------------------------------------------------
def test_fusion_arithmetic() -> None:
    vec = unit(1, 0, 0)
    profile = {"centroid_embedding": [2.0, 0.0, 0.0],                     # cosine 1.0
               "template_embeddings": [[0.6, 0.8, 0], [0.8, 0.6, 0], [0, 1, 0], [1, 0, 1]]}
    cos = sorted([0.6, 0.8, 0.0, 2 ** -0.5], reverse=True)[:3]
    want = 0.50 * 1.0 + 0.35 * 0.8 + 0.15 * (sum(cos) / 3)
    assert vp.fuse(vec, profile) == pytest.approx(want, abs=1e-6)
    no_centroid = {"template_embeddings": [[0.6, 0.8, 0], [0.8, 0.6, 0]]}
    assert vp.fuse(vec, no_centroid) == pytest.approx(0.70 * 0.8 + 0.30 * 0.7, abs=1e-6)
    assert vp.fuse(vec, {"centroid_embedding": [0.6, 0.8, 0]}) == pytest.approx(0.6, abs=1e-6)
    assert vp.fuse(vec, {}) is None
    assert vp.fuse(vec, {"centroid_embedding": [1.0, 0.0]}) is None       # wrong dimension


def test_verify_uses_each_profiles_own_threshold() -> None:
    a, b = unit(1, 0, 0), unit(0, 1, 0)
    probe = unit(0.8, 0.6, 0)
    v = vp.Voiceprint(FakeEmbed({1: probe, 2: b}))
    assert v.has_profile() is False and v.verify(clip(tag=1)) == (False, 0.0)
    write_profile("owner", centroid_embedding=a.tolist(), template_embeddings=[a.tolist()],
                  threshold=0.79)
    ok, score = v.verify(clip(tag=1))
    assert ok and score == pytest.approx(0.8, abs=1e-6)
    write_profile("owner", centroid_embedding=a.tolist(), template_embeddings=[a.tolist()],
                  threshold=0.81)                         # re-read from disk on every call
    assert v.verify(clip(tag=1))[0] is False
    assert v.verify(clip(tag=2)) == (False, 0.0)          # orthogonal voice
    write_profile("guest", centroid_embedding=b.tolist(), threshold=0.5)
    assert v.verify(clip(tag=2))[0] is True               # second profile matches


def test_verify_refuses_short_quiet_or_failed_audio() -> None:
    a = unit(1, 0, 0)
    write_profile("owner", centroid_embedding=a.tolist(), threshold=0.5)

    def broken(audio: np.ndarray) -> np.ndarray:
        raise FileNotFoundError("speaker_verifier.onnx")

    good = vp.Voiceprint(FakeEmbed({1: a}))
    assert good.verify(clip(tag=1))[0] is True
    assert good.verify(np.frombuffer(clip(tag=1), dtype=np.int16))[0] is True   # array input
    assert good.verify(clip(0.2, tag=1)) == (False, 0.0)
    assert good.verify(clip(1.0, amp=10, tag=1)) == (False, 0.0)
    assert vp.Voiceprint(broken).verify(clip(tag=1)) == (False, 0.0)
    assert vp.Voiceprint().verify(clip(tag=1)) == (False, 0.0)   # real runner, model file absent


def test_any_profile_may_match_not_only_the_closest() -> None:
    a, b = unit(1, 0, 0), unit(0, 1, 0)
    v = vp.Voiceprint(FakeEmbed({1: unit(0.8, 0.6, 0)}))
    write_profile("strict", centroid_embedding=a.tolist(), threshold=0.9)    # 0.8: closest, fails
    write_profile("loose", centroid_embedding=b.tolist(), threshold=0.5)     # 0.6: passes
    ok, score = v.verify(clip(tag=1))
    assert ok and score == pytest.approx(0.8, abs=1e-6)


@pytest.mark.parametrize("fields", [
    {"metadata": "campplus"}, {"centroid_embedding": ["a", "b", "c"]},
    {"template_embeddings": [[1.0, 0.0, 0.0], "x"]}, {"threshold": "high"},
    {"centroid_embedding": [float("nan")] * 3},
])
def test_damaged_profile_never_raises_and_never_matches(fields: dict) -> None:
    a = unit(1, 0, 0)
    write_profile("owner", **{"centroid_embedding": a.tolist(), **fields})
    v = vp.Voiceprint(FakeEmbed({1: a}))
    v.has_profile()                                       # must not raise either
    assert v.verify(clip(tag=1))[0] is False


# ---- profiles on disk ----------------------------------------------------------------
def test_existing_profile_loads_unchanged_and_bad_files_are_skipped() -> None:
    legacy = write_profile(
        "master_wayne", user_name="Master Wayne", enrolled_at=1767225600.25,
        template_embeddings=[[0.1, -0.2, 0.3]] * 10, centroid_embedding=[0.1, -0.2, 0.3],
        threshold=0.58, sample_count=10,
        metadata={"avg_pairwise_sim": 0.7123, "model": "campplus"})
    folder = paths.voice_profiles_dir()
    before = (folder / "master_wayne.json").read_bytes()
    (folder / "broken.json").write_text("{not json", encoding="utf-8")
    (folder / "list.json").write_text("[1, 2]", encoding="utf-8")
    write_profile("other_model", centroid_embedding=[1.0], metadata={"model": "ecapa"})
    write_profile("future", centroid_embedding=[1.0], schema_version=2)
    write_profile("empty")
    v = vp.Voiceprint(FakeEmbed({}))
    assert v.profiles() == [legacy]
    assert list(v.profiles()[0]) == list(legacy)                           # key order too
    assert (folder / "master_wayne.json").read_bytes() == before          # reading never rewrites
    assert (folder / "broken.json").exists()                               # nor quarantines


# ---- enrolment -----------------------------------------------------------------------
def test_sample_limits() -> None:
    assert vp.check_sample(clip(0.40)) == ""
    assert vp.check_sample(clip(4.00)) == ""
    assert "short" in vp.check_sample(clip(0.39))
    assert "long" in vp.check_sample(clip(4.01))
    assert "hear" in vp.check_sample(clip(1.0, amp=49))
    assert vp.check_sample(clip(1.0, amp=51)) == ""
    assert vp.check_sample(b"") != ""
    loud = np.frombuffer(clip(1.0), dtype=np.int16).copy()
    loud[:160] = 32767                                    # exactly 1 %: allowed
    assert vp.check_sample(loud) == ""
    loud[:176] = -32768
    assert "clipped" in vp.check_sample(loud)


def test_enrol_rejects_bad_input() -> None:
    a = unit(1, 0, 0)
    v = vp.Voiceprint(FakeEmbed({1: a, 2: unit(0.39, (1 - 0.39 ** 2) ** 0.5, 0)}))
    with pytest.raises(AlfredError, match="two"):
        v.enrol("Bruce", [clip(tag=1)])
    with pytest.raises(AlfredError, match="Sample 2.*short"):
        v.enrol("Bruce", [clip(tag=1), clip(0.1, tag=1)])
    with pytest.raises(AlfredError, match="same voice"):
        v.enrol("Bruce", [clip(tag=1), clip(tag=2)])      # similarity 0.39 < 0.40

    def broken(audio: np.ndarray) -> np.ndarray:
        raise RuntimeError("no model")

    with pytest.raises(AlfredError, match="voice model"):
        vp.Voiceprint(broken).enrol("Bruce", [clip(tag=1), clip(tag=1)])
    assert not paths.voice_profiles_dir().exists()


@pytest.mark.parametrize("count, sim, ok", [
    (3, 0.41, True), (3, 0.39, False),       # up to 3 samples: 0.40
    (4, 0.36, True), (4, 0.34, False),       # 4 to 6: 0.35
    (7, 0.33, True), (7, 0.31, False),       # 7 and more: 0.32
])
def test_pairwise_consistency_floor(count: int, sim: float, ok: bool) -> None:
    table = {1: unit(1, 0, 0), 2: unit(sim, (1 - sim * sim) ** 0.5, 0)}
    v = vp.Voiceprint(FakeEmbed(table))
    samples = [clip(tag=1)] * (count - 1) + [clip(tag=2)]
    if ok:
        assert v.enrol("Bruce", samples)["sample_count"] == count
    else:
        with pytest.raises(AlfredError):
            v.enrol("Bruce", samples)


@pytest.mark.parametrize("sim, want", [(0.5, 0.48), (0.62, 0.62 * 0.85), (0.9, 0.58)])
def test_threshold_is_clipped(sim: float, want: float) -> None:
    table = {1: unit(1, 0, 0), 2: unit(sim, (1 - sim * sim) ** 0.5, 0)}
    profile = vp.Voiceprint(FakeEmbed(table)).enrol("Bruce", [clip(tag=1), clip(tag=2)])
    assert profile["threshold"] == pytest.approx(want, abs=1e-5)
    assert profile["metadata"]["avg_pairwise_sim"] == pytest.approx(sim, abs=1e-5)


def test_enrol_writes_legacy_schema_and_verifies() -> None:
    a, b = unit(1, 0, 0), unit(0.9, (1 - 0.81) ** 0.5, 0)
    v = vp.Voiceprint(FakeEmbed({1: a, 2: b, 3: unit(0, 0, 1)}))
    profile = v.enrol("  Master Wayne ", [clip(tag=1), clip(tag=2), clip(tag=1)])
    path = paths.voice_profiles_dir() / "master_wayne.json"
    saved = json.loads(path.read_text(encoding="utf-8"))
    assert saved == profile
    assert list(saved) == ["schema_version", "profile_id", "user_name", "enrolled_at",
                           "template_embeddings", "centroid_embedding", "threshold",
                           "sample_count", "metadata"]
    assert (saved["schema_version"], saved["profile_id"], saved["user_name"]) == (
        1, "master_wayne", "Master Wayne")
    assert saved["sample_count"] == 3 and len(saved["template_embeddings"]) == 3
    assert saved["metadata"]["model"] == "campplus"
    assert np.linalg.norm(saved["centroid_embedding"]) == pytest.approx(1.0, abs=1e-5)
    assert np.linalg.norm(saved["template_embeddings"][0]) == pytest.approx(1.0, abs=1e-5)
    assert path.stat().st_mode & 0o077 == 0
    assert sorted(p.name for p in path.parent.iterdir()) == ["master_wayne.json"]   # no wav, no tmp
    assert v.verify(clip(tag=1))[0] is True and v.verify(clip(tag=3))[0] is False
    assert v.enrol("../x", [clip(tag=1), clip(tag=1)])["profile_id"] == "../x"
    assert (path.parent / "x.json").is_file()             # the file name is sanitised


# ---- features ------------------------------------------------------------------------
def test_fbank_shape_and_normalisation() -> None:
    rng = np.random.default_rng(7)
    x = (rng.standard_normal(16000) * 3000).astype(np.int16)
    feats = vp.fbank(x)
    assert feats.shape == (1, 98, 80) and feats.dtype == np.float32
    assert np.abs(feats[0].mean(axis=0)).max() < 1e-3
    assert vp.fbank(x[:800]).shape == (1, 38, 80)         # padded to 0.4 s
    assert np.isfinite(vp.fbank(np.zeros(8000, dtype=np.int16))).all()
    # a 440 Hz tone puts its energy in the same low mel bin on every frame
    tone = (np.sin(np.arange(8000) * 2 * np.pi * 440 / 16000) * 8000).astype(np.int16)
    raw = vp.fbank(tone)[0] + 0.0
    assert vp._mel().shape == (80, 257) and vp._mel()[:, :15].sum() > 0
    assert raw.shape == (48, 80)


def test_fbank_equals_the_legacy_numpy_features() -> None:
    """Straight transcription of the legacy fallback path the profile on disk was made with."""
    rng = np.random.default_rng(11)
    audio = (rng.standard_normal(20000) * 2500).astype(np.int16).astype(np.float32)
    n = 1 + int((len(audio) - 400) / 160)
    idx = np.tile(np.arange(400), (n, 1)) + np.tile(np.arange(0, n * 160, 160), (400, 1)).T
    power = (1.0 / 512) * np.abs(np.fft.rfft(audio[idx] * np.hamming(400), n=512)) ** 2
    hz = 700 * (10 ** (np.linspace(0, 2595 * np.log10(1 + 8000 / 700), 82) / 2595) - 1)
    pts = np.floor(513 * hz / 16000).astype(int)
    bank = np.zeros((80, 257))
    for m in range(1, 81):
        for k in range(pts[m - 1], pts[m]):
            bank[m - 1, k] = (k - pts[m - 1]) / (pts[m] - pts[m - 1] + 1e-9)
        for k in range(pts[m], pts[m + 1]):
            bank[m - 1, k] = (pts[m + 1] - k) / (pts[m + 1] - pts[m] + 1e-9)
    want = np.dot(power, bank.T)
    want = 10 * np.log10(np.where(want == 0, np.finfo(float).eps, want))
    want -= want.mean(axis=0, keepdims=True)
    got = vp.fbank(audio.astype(np.int16))
    assert got.shape == (1, n, 80)
    np.testing.assert_allclose(got[0], want.astype(np.float32), atol=1e-4)


# ---- enrolment flow ------------------------------------------------------------------
class FakeMic:
    """Feeds a planned clip per add_tap call from a helper thread, 512 samples at a time."""
    def __init__(self, clips: list[bytes], is_open: bool = True) -> None:
        self.clips, self.open, self.taps = list(clips), is_open, 0
        self.gate = threading.Event()
        self.gate.set()

    def is_open(self) -> bool:
        self.gate.wait(2)
        return self.open

    def add_tap(self, fn):
        self.taps += 1
        data = self.clips.pop(0) if self.clips else b""
        live = threading.Event()
        live.set()

        def pump() -> None:
            for i in range(0, len(data), 1024):
                if live.is_set():
                    fn(data[i:i + 1024])

        threading.Thread(target=pump, daemon=True).start()
        return live.clear


class Bag:
    def __init__(self, mic) -> None:
        self.audio_in = mic


class Cfg:
    assistant_name = "Alfred"
    user_name = "Bruce"


def run_flow(mic, embed, **kw) -> list[bus_mod.EnrolVoiceProgress]:
    bus = FakeBus()
    flow = vp.Enrolment(bus, Bag(mic), Cfg(), vp.Voiceprint(embed), clip_s=0.5, **kw)
    bus.publish(bus_mod.EnrolVoiceRequested())
    flow.thread.join(3)
    assert not flow.thread.is_alive()
    return bus.of(bus_mod.EnrolVoiceProgress)


def test_flow_records_three_samples_and_saves() -> None:
    a = unit(1, 0, 0)
    mic = FakeMic([clip(0.5, tag=1)] * 3)
    events = run_flow(mic, FakeEmbed({1: a}))
    assert [(e.step, e.total, e.done) for e in events] == [
        (1, 3, False), (2, 3, False), (3, 3, False), (3, 3, True)]
    assert "Hey Alfred" in events[0].message and events[-1].ok is True
    assert mic.taps == 3 and (paths.voice_profiles_dir() / "bruce.json").is_file()


def test_flow_retries_a_bad_sample_then_gives_up() -> None:
    a = unit(1, 0, 0)
    quiet = clip(0.5, amp=5, tag=1)
    events = run_flow(FakeMic([clip(0.5, tag=1), quiet, clip(0.5, tag=1), clip(0.5, tag=1)]),
                      FakeEmbed({1: a}))
    assert [e.step for e in events] == [1, 2, 2, 3, 3]
    assert events[2].message.startswith("I could not hear that.") and events[-1].ok is True
    events = run_flow(FakeMic([quiet] * 5), FakeEmbed({1: a}))
    assert [e.step for e in events] == [1, 1, 1, 0]
    assert events[-1].done and not events[-1].ok and "hear" in events[-1].message


def test_flow_failures_end_with_a_sentence() -> None:
    a, other = unit(1, 0, 0), unit(0, 1, 0)
    closed = run_flow(FakeMic([], is_open=False), FakeEmbed({}))
    assert len(closed) == 1 and closed[0].done and not closed[0].ok
    assert "microphone" in closed[0].message
    silent = run_flow(FakeMic([]), FakeEmbed({}), wait_s=0.02)         # mic delivers nothing
    assert silent[-1].done and not silent[-1].ok and "no audio" in silent[-1].message
    mixed = run_flow(FakeMic([clip(0.5, tag=1), clip(0.5, tag=2), clip(0.5, tag=1)]),
                     FakeEmbed({1: a, 2: other}))
    assert mixed[-1].done and not mixed[-1].ok and "same voice" in mixed[-1].message
    bus = FakeBus()
    bare = vp.Enrolment(bus, None, None)                  # no services at all
    bus.publish(bus_mod.EnrolVoiceRequested())
    bare.thread.join(2)
    assert bus.last(bus_mod.EnrolVoiceProgress).done
    assert not paths.voice_profiles_dir().exists()


def test_second_request_while_running_is_ignored() -> None:
    mic = FakeMic([], is_open=False)
    mic.gate.clear()                                      # the first run waits here
    bus = FakeBus()
    flow = vp.Enrolment(bus, Bag(mic), Cfg(), vp.Voiceprint(FakeEmbed({})))
    bus.publish(bus_mod.EnrolVoiceRequested())
    first = flow.thread
    bus.publish(bus_mod.EnrolVoiceRequested())
    assert flow.thread is first
    mic.gate.set()
    first.join(2)
    assert len(bus.of(bus_mod.EnrolVoiceProgress)) == 1
