"""Shared fixtures. No test may touch the real home, network, processes or devices."""
from __future__ import annotations

import copy
import json
import logging
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import pytest

from alfred import bus as bus_mod
from alfred import cache, config, net, paths, proc, store
from alfred.api import Services
from alfred.confirm import Confirm
from alfred.platform import set_platform
from alfred.platform.base import BasePlatform
from alfred.tools import ToolContext, registry

GOLDEN = Path(__file__).parent / "golden" / "legacy_tools.json"
_dumps = json.dumps
_current: dict[str, Any] = {}          # the autouse fakes of the running test


class FakeClock:
    def __init__(self, now: float = 1000.0) -> None:
        self.now = now

    def __call__(self) -> float:
        return self.now

    def advance(self, seconds: float) -> float:
        self.now += seconds
        return self.now


class FakeBus(bus_mod.Bus):
    """A real Bus that also records everything published. Handlers run inline."""
    def __init__(self) -> None:
        super().__init__()
        self.events: list[Any] = []

    def publish(self, event: Any) -> None:
        self.events.append(event)
        super().publish(event)

    def of(self, etype: type) -> list[Any]:
        return [e for e in self.events if isinstance(e, etype)]

    def last(self, etype: type) -> Any:
        found = self.of(etype)
        assert found, f"no {etype.__name__} was published"
        return found[-1]


class FakeStore(store.Backend):
    """In-memory store backend. .files maps path -> JSON-able object."""
    def __init__(self) -> None:
        self.files: dict[Path, Any] = {}
        self.writes = 0

    def read(self, path: Path) -> Any:
        if path not in self.files:
            raise FileNotFoundError(path)
        return copy.deepcopy(self.files[path])

    def write(self, path: Path, obj: Any, indent: int) -> None:
        json.dumps(obj)                       # must be serialisable, like the disk backend
        self.files[path] = copy.deepcopy(obj)
        self.writes += 1


class FakeProc:
    """Replaces alfred.proc. Unplanned commands fail the test."""
    def __init__(self) -> None:
        self.calls: list[list[str]] = []
        self.kw: list[dict] = []              # keywords of each run(), same order as calls
        self.spawned: list[list[str]] = []
        self._plans: list[tuple[tuple[str, ...], proc.ProcResult]] = []
        self.strict = True
        self.missing: set[str] = set()        # programs proc.which() reports as not installed
        self.unplanned: list[str] = []        # checked at teardown: a tool may swallow the raise

    def on(self, *argv_prefix: str, out: str = "", err: str = "", code: int = 0) -> None:
        self._plans.append((argv_prefix, proc.ProcResult(code, out, err)))

    def run(self, argv, **kw) -> proc.ProcResult:
        argv = [str(a) for a in argv]
        self.calls.append(argv)
        self.kw.append(kw)
        for prefix, result in reversed(self._plans):
            if tuple(argv[:len(prefix)]) == prefix:
                return result
        if self.strict:
            self.unplanned.append(f"process {argv}")
            raise AssertionError(f"unplanned process: {argv}")
        return proc.ProcResult(127, "", "not found")

    def which(self, name: str) -> str | None:
        """The bare name (so run([which(x), ...]) still matches a plan), or None."""
        return None if name in self.missing else name

    def spawn(self, argv, **kw) -> int:
        self.spawned.append([str(a) for a in argv])
        return 4242


@dataclass
class FakeResponse:
    status: int = 200
    text: str = ""
    content: bytes = b""
    _json: Any = None

    def json(self) -> Any:
        return self._json if self._json is not None else json.loads(self.text)


class FakeHttp:
    """Replaces alfred.net. Unplanned URLs fail the test."""
    def __init__(self) -> None:
        self.calls: list[tuple[str, str, dict]] = []
        self._plans: list[tuple[str, FakeResponse | Exception]] = []
        self.unplanned: list[str] = []

    def on(self, url_part: str, *, json: Any = None, text: str = "", content: bytes = b"",
           status: int = 200, error: Exception | None = None) -> None:
        body = text or ("" if json is None else _dumps(json))
        self._plans.append((url_part, error or FakeResponse(status, body,
                                                            content or body.encode(), json)))

    def request(self, method: str, url: str, **kw) -> FakeResponse:
        self.calls.append((method.upper(), url, kw))
        for part, planned in reversed(self._plans):
            if part in url:
                if isinstance(planned, Exception):
                    raise planned
                return planned
        self.unplanned.append(f"request {method} {url}")
        raise AssertionError(f"unplanned request: {method} {url}")


def _noop() -> None:
    """What the fake returns as an unsubscribe / unregister function."""


class FakePlatform(BasePlatform):
    """Records every call as (method, args); keyword values are appended to args.
    Queries answer from .answers; an Exception stored there is raised instead."""
    name = "fake"
    page = None
    ax = None
    can_move_windows = True

    def __init__(self) -> None:
        self.calls: list[tuple[str, tuple]] = []
        self.answers: dict[str, Any] = {"get_volume": 50, "frontmost": ("Finder", "Desktop"),
                                        "windows": [], "running_apps": [], "media_volumes": {},
                                        "screen_size": (1440, 900), "toggle": "on",
                                        "open_app": None, "focus_window": True,
                                        "default_browser": "", "permissions": {},
                                        "on_frontmost_changed": _noop, "register_hotkey": _noop}

    def __getattribute__(self, item: str) -> Any:
        attr = object.__getattribute__(self, item)
        if item.startswith("_") or item in ("calls", "answers", "name", "page", "ax", "called",
                                            "can_move_windows") or not callable(attr):
            return attr

        def recorded(*args: Any, **kw: Any) -> Any:
            self.calls.append((item, args + tuple(kw.values())))
            if item in self.answers:
                answer = self.answers[item]
                if isinstance(answer, Exception):
                    raise answer
                return args[0] if answer is None and args else answer
            return None
        return recorded

    def called(self, method: str) -> list[tuple]:
        return [args for name, args in self.calls if name == method]


class FakeLLM:
    def __init__(self) -> None:
        self.prompts: list[str] = []
        self.replies: list[Any] = []          # consumed in order; then .default
        self.default: Any = ""

    def _next(self, prompt: str) -> Any:
        self.prompts.append(prompt)
        return self.replies.pop(0) if self.replies else self.default

    def text(self, prompt: str, **kw) -> str:
        out = self._next(prompt)
        return out if isinstance(out, str) else json.dumps(out)

    def json(self, prompt: str, **kw) -> Any:
        return self._next(prompt) or None

    def search(self, query: str, **kw) -> str:
        return str(self._next(query) or "")


class FakeSession:
    def __init__(self) -> None:
        self.said: list[tuple[str, dict]] = []
        self.actions: list[str] = []
        self.awake = True
        self.busy = False

    def say(self, text: str, **kw) -> None:
        self.said.append((text, kw))

    def send_user_text(self, text: str, **kw) -> None:
        self.actions.append(f"user:{text}")

    def send_image(self, jpeg: bytes, note: str) -> None:
        self.actions.append(f"image:{note}")

    def __getattr__(self, name: str) -> Any:      # interrupt, sleep, wake, reconnect, ...
        def record(*args: Any, **kw: Any) -> None:
            self.actions.append(name)
        return record

    def state(self) -> str:
        return "idle" if self.awake else "sleeping"

    def is_awake(self) -> bool:
        return self.awake

    def is_busy(self) -> bool:
        return self.busy

    def seconds_since_user(self) -> float:
        return 999.0


@pytest.fixture(autouse=True)
def _isolate(tmp_path: Path, monkeypatch: pytest.MonkeyPatch):
    """Every test: temp roots, no real processes, no real network, clean globals."""
    (tmp_path / "code").mkdir()
    (tmp_path / "data").mkdir()
    (tmp_path / "home").mkdir()
    (tmp_path / "user").mkdir()
    monkeypatch.setenv("HOME", str(tmp_path / "user"))          # Path.home(), alfred.guard
    monkeypatch.setenv("USERPROFILE", str(tmp_path / "user"))
    paths.set_roots(code=tmp_path / "code", data=tmp_path / "data", home=tmp_path / "home")
    monkeypatch.delenv("GEMINI_API_KEY", raising=False)
    monkeypatch.delenv("ALFRED_ROOT", raising=False)
    monkeypatch.setenv("ALFRED_STRICT", "1")
    fp, fh = FakeProc(), FakeHttp()
    proc.use(fp)
    net.use(fh)
    cache.clear()
    store.clear_undo()
    config.set_config(config.Config())
    _current.update(proc=fp, http=fh)
    yield
    proc.use(None)
    net.use(None)
    store.use(None)
    set_platform(None)
    config.set_config(None)
    paths.reset_roots()
    assert not fp.unplanned + fh.unplanned, f"unplanned calls: {fp.unplanned + fh.unplanned}"


@pytest.fixture
def tmp_paths(tmp_path: Path) -> Path:
    """The temp tree: tmp_paths/'code', /'data', /'home' (~/.alfred), /'user' (the OS home)."""
    return tmp_path


@pytest.fixture
def fake_proc() -> FakeProc:
    return _current["proc"]


@pytest.fixture
def fake_http() -> FakeHttp:
    return _current["http"]


@pytest.fixture
def fake_store() -> FakeStore:
    fs = FakeStore()
    store.use(fs)
    return fs


@pytest.fixture
def fake_bus() -> FakeBus:
    return FakeBus()


@pytest.fixture
def clock() -> FakeClock:
    return FakeClock()


@pytest.fixture
def fake_platform() -> FakePlatform:
    p = FakePlatform()
    set_platform(p)
    return p


@pytest.fixture
def fake_llm() -> FakeLLM:
    return FakeLLM()


@pytest.fixture
def fake_session() -> FakeSession:
    return FakeSession()


@pytest.fixture
def services(fake_llm: FakeLLM, fake_session: FakeSession) -> Services:
    return Services(session=fake_session, llm=fake_llm)


@pytest.fixture
def confirm(fake_bus: FakeBus, fake_session: FakeSession) -> Confirm:
    """A gate with a 'window': something subscribes to ConfirmRequested."""
    fake_bus.subscribe(bus_mod.ConfirmRequested, lambda e: None)
    return Confirm(fake_bus, announce=lambda text: fake_session.say(text),
                   timer_factory=lambda delay, fn: _NoTimer(), run_inline=True)


class _NoTimer:
    def start(self) -> None: ...
    def cancel(self) -> None: ...


@pytest.fixture
def ctx(fake_bus: FakeBus, fake_platform: FakePlatform, services: Services,
        confirm: Confirm) -> ToolContext:
    return ToolContext(config=config.get_config(), bus=fake_bus, services=services,
                       platform=fake_platform, confirm_gate=confirm,
                       log=logging.getLogger("test"))


@pytest.fixture
def call_tool(ctx: ToolContext):
    """call_tool('name', key=value, ...) -> the spoken text. call_tool.result has the
    full ToolResult of the last call."""
    def call(name: str, **args: Any) -> str:
        call.result = registry.call(name, args, ctx)
        return call.result.text
    call.result = None
    return call


def _shape(schema: dict) -> dict:
    """A parameter schema without its descriptions, nested ones included."""
    return {k: ({n: _shape(p) for n, p in v.items()} if k == "properties" else
                _shape(v) if k == "items" else v)
            for k, v in schema.items() if k != "description"}


@pytest.fixture
def assert_matches_legacy():
    """assert_matches_legacy('tool') -> parameter names, types, required, behavior,
    scheduling and nested array items equal the legacy declaration."""
    golden = json.loads(GOLDEN.read_text(encoding="utf-8"))

    def check(name: str) -> None:
        spec = registry.get(name)
        assert spec is not None, f"{name} is not registered"
        want = golden[name]
        got = {k: v["type"] for k, v in spec.params.items()}
        assert got == want["params"], f"{name}: parameters differ from legacy"
        assert sorted(spec.required) == sorted(want["required"]), f"{name}: required differs"
        assert spec.declaration().get("behavior") == want.get("behavior"), f"{name}: behavior"
        assert spec.scheduling == want.get("scheduling"), f"{name}: scheduling"
        for key, items in want.get("items", {}).items():
            assert _shape(spec.params[key].get("items") or {}) == items, f"{name}: items of {key}"
    return check
