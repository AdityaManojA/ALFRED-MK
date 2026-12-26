"""alfred.store and alfred.bus."""
from __future__ import annotations

import dataclasses
import json
import os
import threading
from pathlib import Path

import pytest

from alfred import bus, paths, store


@pytest.fixture(autouse=True)
def roots(tmp_path: Path):
    for name in ("code", "data", "home"):
        (tmp_path / name).mkdir(exist_ok=True)
    paths.set_roots(code=tmp_path / "code", data=tmp_path / "data", home=tmp_path / "home")
    store.use(None)
    store.clear_undo()
    yield tmp_path
    store.use(None)
    store.clear_undo()
    paths.reset_roots()


# ---- store -------------------------------------------------------------------
def test_atomic_write_creates_parents_and_leaves_no_temp(tmp_path: Path) -> None:
    target = tmp_path / "a" / "b" / "note.json"
    store.atomic_write_json(target, {"name": "Zoë"})
    assert target.read_text(encoding="utf-8") == '{\n  "name": "Zoë"\n}\n'
    store.atomic_write_text(target, "second")
    assert target.read_text() == "second" and os.listdir(target.parent) == ["note.json"]


def test_permission_error_is_retried_five_times(tmp_path: Path,
                                                monkeypatch: pytest.MonkeyPatch) -> None:
    real, naps, failures = os.replace, [], [3]

    def flaky(src, dst):
        if failures[0]:
            failures[0] -= 1
            raise PermissionError("locked")
        real(src, dst)
    monkeypatch.setattr(store.os, "replace", flaky)
    monkeypatch.setattr(store.time, "sleep", naps.append)
    store.atomic_write_text(tmp_path / "x.txt", "ok")
    assert (tmp_path / "x.txt").read_text() == "ok" and naps == [0.05] * 3
    failures[0], naps[:] = 99, []
    with pytest.raises(PermissionError):
        store.atomic_write_text(tmp_path / "x.txt", "lost")
    assert naps == [0.05] * 5 and os.listdir(tmp_path).count("x.txt") == 1
    assert (tmp_path / "x.txt").read_text() == "ok"
    assert not [n for n in os.listdir(tmp_path) if ".tmp-" in n]


def test_read_json_defaults_and_quarantine(tmp_path: Path) -> None:
    (tmp_path / "box").mkdir()
    path, default = tmp_path / "box" / "list.json", [1]
    got = store.read_json(path, default)
    assert got == [1] and got is not default                       # missing
    path.write_text("{broken")
    assert store.read_json(path, default) == [1] and path.exists()  # no quarantine asked
    path.write_text('{"a": 1}')
    assert store.read_json(path, default) == [1]                   # wrong top-level type
    assert store.read_json(path, {}) == {"a": 1}
    path.write_bytes(b'\xef\xbb\xbf["bom"]')
    assert store.read_json(path, [], encoding="utf-8-sig") == ["bom"]
    path.write_text("{broken")
    assert store.read_json(path, default, quarantine=True) == [1] and not path.exists()
    (kept,) = path.parent.iterdir()
    assert kept.name.startswith("list.damaged-") and kept.suffix == ".json"
    assert kept.read_text() == "{broken"


def test_load_quarantines_a_damaged_store(roots: Path) -> None:
    damaged = paths.store_file("lists")
    damaged.write_text("not json at all")
    assert store.load("lists", {}) == {}
    assert [p.name.split("-")[0] for p in (roots / "home").iterdir()] == ["lists.damaged"]
    store.change("lists", {}, lambda d: d.setdefault("to-do", []).append({"text": "milk"}))
    assert store.load("lists", {}) == {"to-do": [{"text": "milk"}]}
    store.load("lists", {})["to-do"].clear()                       # always a deep copy
    assert store.load("lists", {})["to-do"]


def test_change_saves_only_when_changed(roots: Path) -> None:
    assert store.change("habits", {}, lambda d: d.get("run"), "peek") is None
    assert not paths.store_file("habits").exists() and store.undo_labels() == []
    assert store.change("habits", {}, lambda d: d.setdefault("run", ["2026-01-01"]), "run") \
        == ["2026-01-01"]
    path = paths.store_file("habits")
    os.utime(path, ns=(5, 5))
    store.change("habits", {}, lambda d: d.update(run=["2026-01-01"]), "same again")
    assert path.stat().st_mtime_ns == 5 and store.undo_labels() == ["run"]
    store.change("habits", {}, lambda d: d.clear())                # no label: no undo entry
    assert store.load("habits", {"x": 1}) == {} and store.undo_labels() == ["run"]


def test_change_file_and_undo_restore(tmp_path: Path) -> None:
    path = tmp_path / "data" / "data" / "watchlist.json"
    store.change_file(path, [], lambda d: d.append("BTC"), "add BTC", indent=4)
    assert path.read_text() == '[\n    "BTC"\n]\n'
    store.change_file(path, [], lambda d: d.append("ETH"), "x" * 300)
    assert store.undo_labels() == ["add BTC", "x" * 120]
    assert store.undo() == "Undone: " + "x" * 120
    assert store.load_file(path, []) == ["BTC"]
    assert store.undo() == "Undone: add BTC" and store.load_file(path, ["d"]) == []
    assert store.undo() == "Nothing to undo."


def test_undo_is_lifo_depth_ten_and_never_raises() -> None:
    for n in range(13):
        store.push_undo(f"step {n}", lambda n=n: f"undid {n}")
    assert store.MAX_UNDO == 10 and store.undo_labels() == [f"step {n}" for n in range(3, 13)]
    assert [store.undo() for _ in range(3)] == ["undid 12", "undid 11", "undid 10"]
    store.push_undo("bad", lambda: 1 / 0)
    assert store.undo() == "I could not undo bad."
    store.clear_undo()
    assert store.undo() == "Nothing to undo."


def test_backend_swap(roots: Path) -> None:
    class Memory(store.Backend):
        def __init__(self) -> None:
            self.files: dict[Path, object] = {}

        def read(self, path: Path):
            if path not in self.files:
                raise FileNotFoundError(path)
            return json.loads(json.dumps(self.files[path]))

        def write(self, path: Path, obj, indent: int) -> None:
            self.files[path] = obj
    mem = Memory()
    store.use(mem)
    store.change("budgets", {}, lambda d: d.update(food={"amount": 5.0, "currency": "USD"}), "b")
    assert mem.files == {paths.store_file("budgets"): {"food": {"amount": 5.0, "currency": "USD"}}}
    assert list((roots / "home").iterdir()) == []
    mem.files[paths.store_file("budgets")] = ["wrong type"]
    assert store.load("budgets", {}) == {}                         # nothing on disk to rename
    store.use(None)
    assert store.load("budgets", {}) == {}


# ---- bus ---------------------------------------------------------------------
def test_inline_delivery_by_exact_type_and_unsubscribe() -> None:
    b, got = bus.Bus(), []
    assert not b.has_subscribers(bus.Toast)
    off = b.subscribe(bus.Toast, got.append)
    b.subscribe(bus.Toast, lambda e: got.append(e.level))
    b.publish(bus.Toast("hello"))
    b.publish(bus.MicMuted(True))
    assert got == [bus.Toast("hello", "info"), "info"] and b.has_subscribers(bus.Toast)
    off()
    off()
    b.publish(bus.Toast("again", "warn"))
    assert got[2:] == ["warn"]


def test_post_hands_off_to_the_subscribers_thread() -> None:
    b, queued, got = bus.Bus(), [], []
    b.subscribe(bus.UserText, lambda e: got.append((e.text, threading.current_thread().name)),
                post=queued.append)
    worker = threading.Thread(target=b.publish, args=(bus.UserText("hi", "phone"),), name="pub")
    worker.start()
    worker.join()
    assert got == [] and len(queued) == 1                          # not run by the publisher
    queued.pop()()
    assert got == [("hi", threading.current_thread().name)]


def test_handler_exception_swallowed_unless_strict(monkeypatch: pytest.MonkeyPatch) -> None:
    b, got, queued = bus.Bus(), [], []

    def boom(event) -> None:
        raise RuntimeError("handler broke")

    def dead_post(thunk) -> None:
        raise RuntimeError("loop is closed")
    b.subscribe(bus.Interrupt, boom)
    b.subscribe(bus.Interrupt, boom, post=dead_post)
    b.subscribe(bus.Interrupt, boom, post=queued.append)
    b.subscribe(bus.Interrupt, got.append)
    monkeypatch.delenv("ALFRED_STRICT", raising=False)
    b.publish(bus.Interrupt())
    queued.pop()()
    assert got == [bus.Interrupt()]                                # later handlers still ran
    monkeypatch.setenv("ALFRED_STRICT", "1")
    with pytest.raises(RuntimeError, match="handler broke"):
        b.publish(bus.Interrupt())


def test_events_are_frozen_slotted_dataclasses() -> None:
    events = [v for v in vars(bus).values() if dataclasses.is_dataclass(v)]
    assert len(events) == 40
    for cls in events:
        assert cls.__dataclass_params__.frozen and "__slots__" in vars(cls), cls.__name__
    link = bus.LinkStatus("offline", retry_in_s=2.0)
    assert (link.status, link.detail, link.retry_in_s) == ("offline", "", 2.0)
    with pytest.raises(dataclasses.FrozenInstanceError):
        link.status = "online"
    assert bus.VideoRequested("u").headers == () and bus.ConfigChanged(frozenset({"a"})).keys
    assert bus.ShowImage("p").total == 1 and bus.EnrolVoiceProgress(1, 3, "m").done is False
    assert bus.STATES[0] == "offline" and len(bus.STATES) == 8
    assert (bus.Meter.mic, bus.Meter.out) == (0.0, 0.0)
