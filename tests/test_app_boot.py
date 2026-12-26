from __future__ import annotations

import asyncio
import signal
import socket
import sys
import threading
import time

import pytest

import fake_link
from alfred import app, log, paths, store, tools
from alfred.bus import (ConfigChanged, CrashReported, FileAttached, LinkStatus, Meter,
                        NeedsSetup, QuitRequested, ShuttingDown, Toast)
from alfred.config import get_config
from alfred.session.session import Session
from alfred.tunables import Tunables
from conftest import FakeBus


class Ducker:
    restored = 0

    def __init__(self, platform=None) -> None:
        self.platform = platform

    def duck(self) -> None: ...

    def restore(self) -> None:
        Ducker.restored += 1


class Service:
    """Declares only some of what the app offers, plus one thing it cannot offer."""
    made: list["Service"] = []

    def __init__(self, bus, *, session=None, config=None, clock=time.time) -> None:
        self.kw = {"bus": bus, "session": session, "config": config, "clock": clock}
        self.started = self.stopped = None
        Service.made.append(self)

    def start(self, loop) -> None:
        self.started = loop

    def stop(self) -> None:
        self.stopped = True


class Needy:
    def __init__(self, bus, database) -> None: ...


@pytest.fixture
def boot(monkeypatch, fake_platform):
    """boot(**parts) -> Backend on its thread; every package not named fails to import."""
    made: list[app.Backend] = []
    links: list[fake_link.FakeLink] = []
    Ducker.restored, Service.made = 0, []

    def link_factory() -> fake_link.FakeLink:
        links.append(fake_link.FakeLink())
        return links[-1]

    def start(**parts) -> app.Backend:
        core = {"alfred.session.session": Session, "alfred.session.link": link_factory,
                "alfred.prompt": lambda *a, **k: "prompt", **parts}

        def load(module: str, name: str):
            if module == "alfred.session.dispatch":
                return getattr(__import__(module, fromlist=[name]), name)
            if core.get(module) is None:
                raise ModuleNotFoundError(f"No module named {module!r}")
            return core[module]
        monkeypatch.setattr(app, "_load", load)
        monkeypatch.setattr(tools, "discover", lambda: [])
        b = app.Backend(get_config(), FakeBus(), Meter(), Tunables.fast(),
                        exit_fn=lambda code: None)
        b.links = links
        made.append(b)
        b.start()
        assert b.ready.wait(5)
        return b
    yield start
    for b in made:
        b.shutdown()
        assert b.done.wait(5), "the backend did not stop"


def _wait(bus, etype, match=lambda e: True) -> None:
    """Until the loop thread has published a matching event."""
    seen = threading.Event()
    unsub = bus.subscribe(etype, lambda e: match(e) and seen.set())
    if not any(match(e) for e in bus.of(etype)):
        assert seen.wait(5), f"no {etype.__name__}"
    unsub()


def test_boot_without_any_optional_package_or_key_waits_for_setup(boot):
    b = boot()
    assert isinstance(b.session, Session) and b.services.session is b.session
    _wait(b.bus, NeedsSetup)
    assert b.bus.last(NeedsSetup).reason == "missing_key"
    assert b.links == []                                 # no connect attempt without a key
    assert b.thread.name == "alfred-loop" and b.thread.is_alive()
    assert b.loaded["session"] and not b.loaded["llm"] and not b.loaded["scheduler"]
    assert b.services.llm is None and b.services.audio_in is None and b.confirm is not None
    b.bus.publish(QuitRequested())
    assert b.done.wait(5) and not b.thread.is_alive()
    assert b.bus.of(ShuttingDown) == [ShuttingDown()] and b._loop.is_closed()


def test_services_get_only_what_they_declare_and_shutdown_restores_ducking(boot):
    get_config().update({"gemini_api_key": "test-key", "wake_word_enabled": False})   # awake
    b = boot(**{"alfred.audio.duck": Ducker, "alfred.services.scheduler": Service,
                "alfred.services.proactive": Service, "alfred.services.watch": Needy})
    scheduler, proactive = Service.made
    assert scheduler.kw == {"bus": b.bus, "session": b.session, "config": b.config,
                            "clock": time.time}          # clock is not ours to give
    assert scheduler.started is b._loop
    assert b.services.scheduler is scheduler and b.services.extra["proactive"] is proactive
    assert b.services.watch is None and b.loaded["watch"] is False       # Needy: one feature lost
    assert b.services.ducker.platform is b.platform and Ducker.restored == 1   # stale state, boot
    _wait(b.bus, LinkStatus, lambda e: e.status == "online")
    assert len(b.links) == 1 and b.links[0].setups[0].system_prompt == "prompt"
    b.bus.publish(QuitRequested())
    assert b.done.wait(5)
    assert Ducker.restored == 2 and scheduler.stopped and proactive.stopped
    assert b.links[0].violations == [] and b._loop.is_closed()
    assert any("Goodbye" in text for (text,) in b.links[0].of("text"))


def test_without_a_session_boot_survives_and_quits(boot):
    b = boot(**{"alfred.session.session": None, "alfred.services.market": Service})
    assert b.session is None and b.loaded["session"] is False
    assert b.bus.last(Toast).level == "error"
    assert Service.made[0].kw["session"] is None
    b.shutdown()
    assert b.done.wait(5) and Service.made[0].stopped


def test_second_quit_forces_the_exit_once():
    timers: list[tuple] = []
    exits: list[int] = []

    class Timer:
        def __init__(self, delay, fn, args) -> None:
            timers.append((delay, fn, args))

        def start(self) -> None: ...

    bus = FakeBus()
    b = app.Backend(get_config(), bus, Meter(), Tunables.fast(), timer=Timer, exit_fn=exits.append)
    bus.publish(QuitRequested())
    assert bus.of(ShuttingDown) == [ShuttingDown()] and timers == []
    bus.publish(QuitRequested())
    bus.publish(QuitRequested())
    assert len(timers) == 1 and timers[0][0] == 2.0 and bus.of(ShuttingDown) == [ShuttingDown()]
    timers[0][1](*timers[0][2])
    assert exits == [1]


def test_sigint_on_the_wakeup_socket_is_a_quit_request():
    b = app.Backend(get_config(), FakeBus(), Meter(), Tunables.fast())
    b.signal_sock, writer = socket.socketpair()
    b.signal_sock.setblocking(False)
    writer.send(bytes([signal.SIGCHLD]))
    b._on_signal()
    assert b.bus.of(ShuttingDown) == []
    writer.send(bytes([signal.SIGINT]))
    b._on_signal()
    assert b.bus.of(ShuttingDown) == [ShuttingDown()]
    b._on_signal()                                       # nothing to read: no second request
    assert b._quits == 1
    writer.close()
    b.signal_sock.close()


def test_make_ctx_tracks_the_attached_file_and_nests_through_the_dispatcher(monkeypatch,
                                                                            fake_platform):
    reg = tools.Registry()
    monkeypatch.setattr(tools, "registry", reg)
    reg.add(tools.ToolSpec("echo", "", {"text": tools.S()}, (), lambda a, c: f"echo {a['text']}"))
    reg.add(tools.ToolSpec("again", "", {"n": tools.I()}, (),
                           lambda a, c: c.call_tool("again", {"n": a["n"] + 1})))
    bus = FakeBus()
    b = app.Backend(get_config(), bus, Meter(), Tunables.fast())
    b.platform = fake_platform
    assert b.make_ctx().attached_file == ""
    bus.publish(FileAttached("/tmp/a.pdf"))
    ctx = b.make_ctx()
    assert ctx.attached_file == "/tmp/a.pdf" and ctx.services is b.services
    assert ctx.call_tool("echo", {"text": "hi"}) == "echo hi"
    assert ctx.call_tool("echo", {"text": "hi"}).startswith("[ALREADY_DONE]")   # one loop guard
    assert b.make_ctx().call_tool("echo", {"text": "hi"}) == "echo hi"          # per top-level call
    assert "Too many tool calls" in b.make_ctx().call_tool("again", {"n": 0})   # recursion is capped
    assert ctx.call_tool("nope", {}) == "Unknown tool: nope"


def test_construct_passes_only_declared_names():
    pool = {"bus": 1, "config": 2, "loop": 3, "llm": None}
    assert app.construct(Service, pool).kw == {"bus": 1, "session": None, "config": 2,
                                               "clock": time.time}
    assert app.construct(lambda llm="default": llm, pool) == "default"   # None means "not there"
    with pytest.raises(TypeError):
        app.construct(Needy, pool)


def test_data_root_remembers_a_sibling_checkout_once(tmp_paths, monkeypatch):
    app._data_root()
    assert paths.data_root() == tmp_paths / "code" and not (tmp_paths / "home" / "root.json").exists()
    sibling = tmp_paths / "Alfred-Mark-IX"
    (sibling / "config").mkdir(parents=True)
    (sibling / "config" / "api_keys.json").write_text("{}")
    app._data_root()
    assert paths.data_root() == sibling
    assert store.read_json(tmp_paths / "home" / "root.json", {}) == {"root": str(sibling)}
    monkeypatch.setattr(paths, "remember_data_root", lambda p: pytest.fail("written twice"))
    app._data_root()
    assert paths.data_root() == sibling


def test_certifi_env_is_set_but_never_overridden(monkeypatch):
    monkeypatch.delenv("SSL_CERT_FILE", raising=False)
    monkeypatch.setenv("REQUESTS_CA_BUNDLE", "/mine.pem")
    app._trust_ca()
    import os
    assert os.path.isfile(os.environ["SSL_CERT_FILE"])
    assert os.environ["REQUESTS_CA_BUNDLE"] == "/mine.pem"


def test_check_flag_boots_without_ui_or_network_and_exits_zero(monkeypatch, capsys,
                                                               fake_platform):
    for name in ("LANG", "SSL_CERT_FILE", "REQUESTS_CA_BUNDLE"):
        monkeypatch.setenv(name, "kept")
    crash: list = []
    monkeypatch.setattr(log, "setup", lambda **kw: None)
    monkeypatch.setattr(log, "install_crash_handler", crash.append)
    monkeypatch.setitem(sys.modules, "alfred.ui.app", None)      # importing the UI would fail
    made: list = []

    class Sess:
        def __init__(self, config, bus, services, clock) -> None:
            made.append(self)
            self.bus, self.clock = bus, clock

        def say(self, text: str, **kw) -> None: ...

        async def run(self) -> None:
            pytest.fail("--check must not run the session")

    def load(module: str, name: str):
        if module == "alfred.audio.duck":
            return Ducker
        if module.startswith("alfred.audio") or module.startswith("alfred.services"):
            raise ImportError(module)
        return Sess if name == "Session" else (lambda *a, **k: "")
    monkeypatch.setattr(app, "_load", load)
    monkeypatch.setattr(tools, "discover", lambda: [])
    assert app.main(["--check"]) == 0
    out = capsys.readouterr().out.splitlines()
    assert "session: ok" in out and "ducker: ok" in out and "tools: ok" in out
    assert "audio_in: not loaded" in out and "phone: not loaded" in out
    assert len(out) == len(app.PARTS) + len(app.SERVICES) + 2
    bus = made[0].bus
    assert bus.has_subscribers(QuitRequested) and callable(made[0].clock)
    crash[0]("boom")                                     # crashes reach the UI as an event
    seen: list = []
    bus.subscribe(CrashReported, seen.append)
    bus.subscribe(ConfigChanged, seen.append)
    crash[0]("boom")
    get_config().set("city", "Pune")                     # Config.on_change -> ConfigChanged
    assert seen == [CrashReported("boom"), ConfigChanged(frozenset({"city"}))]


def test_start_at_login_reaches_the_platform_off_the_loop(fake_platform):
    get_config().set("start_at_login", True)
    b = app.Backend(get_config(), FakeBus(), Meter(), Tunables.fast())
    b.platform = fake_platform
    ran: list = []

    class Loop:
        def run_in_executor(self, pool, fn, *args) -> None:
            ran.append(pool)
            fn(*args)
    b._loop = Loop()
    b._on_config(ConfigChanged(frozenset({"city"})))
    assert ran == []
    b._on_config(ConfigChanged(frozenset({"start_at_login"})))
    assert ran == [None] and fake_platform.called("set_autostart") == [(True,)]


def test_shutdown_before_the_loop_runs_skips_the_session(monkeypatch, fake_platform):
    ran: list = []

    class Sess:
        def __init__(self, bus) -> None: ...

        def say(self, text: str, **kw) -> None: ...

        async def run(self) -> None:
            ran.append(1)
    monkeypatch.setattr(app, "_load", lambda m, n: Sess if n == "Session" else (lambda: None))
    monkeypatch.setattr(tools, "discover", lambda: [])
    b = app.Backend(get_config(), FakeBus(), Meter(), Tunables.fast(),
                    loop_factory=asyncio.new_event_loop)
    b.shutdown()
    b.run()
    assert ran == [] and b.done.is_set() and b.bus.of(ShuttingDown) == [ShuttingDown()]
