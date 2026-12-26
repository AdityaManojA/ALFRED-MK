"""Boot, wiring and shutdown: the one module that knows every package by name.

Main thread: Qt (alfred.ui.app.run_ui). Thread 'alfred-loop': one asyncio loop that
builds the Services bag and runs the session. Every package is imported by name inside
a try, so a missing or broken one costs one feature and never the boot.
"""
from __future__ import annotations

import asyncio
import importlib
import inspect
import itertools
import os
import signal
import socket
import sys
import threading
from typing import Any, Callable

from alfred import bus as ev
from alfred import log, paths, store, tools
from alfred.api import Services, ToolCall
from alfred.config import Config, set_config
from alfred.confirm import Confirm
from alfred.platform import get_platform
from alfred.tunables import Tunables

_log = log.get(__name__)

# (Services slot, module, class). A name that is not a slot lands in services.extra.
PARTS = (           # built before the session; the session drives the audio objects itself
    ("llm", "alfred.llm", "Gemini"),
    ("memory", "alfred.memory", "LongTermMemory"),
    ("audio_in", "alfred.audio.mic", "Mic"),
    ("audio_out", "alfred.audio.speaker", "Speaker"),
    ("ducker", "alfred.audio.duck", "MediaDucker"),
    ("wake", "alfred.audio.wake", "WakeWord"),
)
SERVICES = (        # built after the session; .start(loop) is called when it exists
    ("scheduler", "alfred.services.scheduler", "TaskScheduler"),
    ("proactive", "alfred.services.proactive", "Proactive"),
    ("watch", "alfred.services.watch", "Watcher"),
    ("focus", "alfred.services.focus", "FocusSessions"),
    ("vision", "alfred.services.vision", "VisionService"),
    ("video", "alfred.services.video", "VideoService"),
    ("music", "alfred.services.music", "MusicBridge"),
    ("market", "alfred.services.market", "MarketService"),
    ("search", "alfred.services.search", "WebSearch"),
    ("mail", "alfred.services.mail", "Gmail"),
    ("phone", "alfred.services.phone", "PhoneLink"),
)
_FORCE_EXIT_S = 2.0     # a second quit request stops waiting for the goodbye
_SPARE_S = 2.0          # on top of the goodbye budget before the loop is stopped anyway


def _load(module: str, name: str) -> Any:
    """The import seam: tests replace it to make packages fail or to hand in fakes."""
    return getattr(importlib.import_module(module), name)


def construct(cls: Callable[..., Any], pool: dict[str, Any]) -> Any:
    """cls(**kwargs) with exactly the pool entries its constructor declares by name."""
    named = (inspect.Parameter.POSITIONAL_OR_KEYWORD, inspect.Parameter.KEYWORD_ONLY)
    return cls(**{p.name: pool[p.name] for p in inspect.signature(cls).parameters.values()
                  if p.kind in named and pool.get(p.name) is not None})


def _quiet(fn: Callable[[], Any]) -> None:
    try:
        fn()
    except Exception:       # shutdown and wiring steps must not stop the ones after them
        _log.exception("%s failed", getattr(fn, "__qualname__", fn))


class Backend:
    """Everything that is not Qt. start() runs it on the 'alfred-loop' thread."""

    def __init__(self, config: Any, bus: Any, meter: Any, tunables: Any, *, check: bool = False,
                 loop_factory: Callable[[], Any] = asyncio.new_event_loop,
                 timer: Callable[..., Any] = threading.Timer,
                 exit_fn: Callable[[int], Any] = os._exit) -> None:
        self.config, self.bus, self.meter, self.tunables = config, bus, meter, tunables
        self.check = check                      # build everything, connect nothing
        self.services = Services()
        self.session: Any = None
        self.confirm: Any = None
        self.platform: Any = None
        self.loaded: dict[str, bool] = {}       # what --check prints
        self.ready = threading.Event()          # the bag is filled
        self.done = threading.Event()           # the loop is closed
        self.signal_sock: socket.socket | None = None
        self.thread: threading.Thread | None = None
        self._loop_factory, self._timer, self._exit = loop_factory, timer, exit_fn
        self._loop: Any = None
        self._stop = asyncio.Event()            # binds to the loop on first wait
        self._pool: dict[str, Any] = {}
        self._stoppable: list[Any] = []
        self._unsubs: list[Callable[[], None]] = []
        self._lock = threading.Lock()
        self._quits = 0
        self._shutting = self._down = False
        self._attached = ""
        self._steps = itertools.count(1)
        bus.subscribe(ev.QuitRequested, lambda e: self.quit())
        self._unsubs.append(bus.subscribe(ev.FileAttached, self._on_file))

    # ---- lifecycle ------------------------------------------------------------------
    def start(self) -> threading.Thread:
        self.thread = threading.Thread(target=self.run, name="alfred-loop", daemon=True)
        self.thread.start()
        return self.thread

    def run(self) -> None:
        """Thread body: owns the loop from creation to close."""
        loop = self._loop = self._loop_factory()
        try:
            asyncio.set_event_loop(loop)
            loop.set_exception_handler(log.loop_exception_handler)
            loop.run_until_complete(self._main())
            left = asyncio.all_tasks(loop)
            for task in left:
                task.cancel()
            loop.run_until_complete(asyncio.gather(*left, return_exceptions=True))
        except Exception:
            _log.exception("the backend stopped on an error")
        finally:
            asyncio.set_event_loop(None)
            loop.close()
            self.ready.set()
            self.done.set()

    async def _main(self) -> None:
        loop = asyncio.get_running_loop()
        try:
            try:
                self._build(loop)
            finally:
                self.ready.set()
            if self.check or self._shutting:
                return
            if self.signal_sock is not None:
                loop.add_reader(self.signal_sock, self._on_signal)
            runs = [asyncio.ensure_future(self._stop.wait())]
            if self.session is not None:
                runs.append(asyncio.ensure_future(self.session.run()))
            done, pending = await asyncio.wait(runs, return_when=asyncio.FIRST_COMPLETED)
            for task in pending:
                task.cancel()
            for task in done:
                if not task.cancelled() and task.exception() is not None:
                    _log.error("the session stopped on an error", exc_info=task.exception())
        finally:
            if self.signal_sock is not None:
                loop.remove_reader(self.signal_sock)
            self._teardown()

    def quit(self) -> None:
        """One quit request (window, tray, tool, Ctrl-C). The second one forces the exit."""
        with self._lock:
            self._quits += 1
            n = self._quits
        if n == 1:
            self.shutdown()
        elif n == 2:
            _log.warning("second quit request: forcing exit in %.0f s", _FORCE_EXIT_S)
            t = self._timer(_FORCE_EXIT_S, self._exit, (1,))
            t.daemon = True
            t.start()

    def shutdown(self) -> None:
        """Start the polite shutdown. Idempotent, any thread."""
        with self._lock:
            if self._shutting:
                return
            self._shutting = True
        try:        # from the loop, so a session that is still starting cannot miss it
            self._loop.call_soon_threadsafe(self._shutdown_on_loop)
        except (AttributeError, RuntimeError):      # no loop yet, or already closed
            self._say_down()

    def _shutdown_on_loop(self) -> None:
        self._say_down()
        t = self.tunables
        wait = 0.0 if self.session is None else t.goodbye_start_s + t.goodbye_finish_s + _SPARE_S
        self._loop.call_later(wait, self._stop.set)     # the session normally ends first

    def _say_down(self) -> None:
        with self._lock:
            first, self._down = not self._down, True
        if first:
            self.bus.publish(ev.ShuttingDown())

    def _on_signal(self) -> None:
        """Loop thread: the wakeup socket got the numbers of the signals that arrived."""
        try:
            numbers = self.signal_sock.recv(64)
        except OSError:
            return
        if any(n in (signal.SIGINT, signal.SIGTERM) for n in numbers):
            self.quit()

    def _teardown(self) -> None:
        """Loop thread, after the session ended: restore ducking, close audio, stop services."""
        self._say_down()
        for unsub in self._unsubs:
            _quiet(unsub)
        for obj in reversed(self._stoppable):
            if callable(getattr(obj, "stop", None)):
                _quiet(obj.stop)
        if self.confirm is not None:
            _quiet(self.confirm.cancel_all)
        for slot, method in (("wake", "stop"), ("ducker", "restore"), ("audio_in", "close"),
                             ("audio_out", "close")):
            obj = getattr(self.services, slot)
            if obj is not None:
                _quiet(getattr(obj, method))

    # ---- build (loop thread) --------------------------------------------------------
    def _build(self, loop: Any) -> None:
        s, bus = self.services, self.bus
        self.platform = get_platform()
        self._pool = {"config": self.config, "bus": bus, "services": s, "loop": loop,
                      "platform": self.platform, "tunables": self.tunables, "meter": self.meter}
        for slot, module, name in PARTS:
            self._part(slot, module, name)
        if s.ducker is not None:
            _quiet(s.ducker.restore)            # a killed run may have left players quiet
        self.loaded["tools"] = not tools.discover()
        try:
            self.session = s.session = construct(_load("alfred.session.session", "Session"), {
                **self._pool, "registry": tools.registry, "make_ctx": self.make_ctx,
                "link_factory": _load("alfred.session.link", "GeminiLink"),
                "prompt_builder": _load("alfred.prompt", "build_system_prompt"),
                "clock": loop.time})
        except Exception:
            _log.exception("the session could not be built")
            bus.publish(ev.Toast("Alfred could not start. The log has the details.", "error"))
        self.loaded["session"] = self.session is not None
        say = self.session.say if self.session is not None else lambda text: bus.publish(
            ev.Toast(text))
        self.confirm = Confirm(bus, timeout_s=self.tunables.confirm_timeout_s, announce=say)
        self._pool.update(session=self.session, confirm=self.confirm)
        for slot, module, name in SERVICES:
            self._part(slot, module, name, start=True)
        self._unsubs.append(bus.subscribe(ev.ConfigChanged, self._on_config,
                                          post=loop.call_soon_threadsafe))
        log.event(_log, "boot", **self.loaded)

    def _part(self, slot: str, module: str, name: str, start: bool = False) -> None:
        obj = None
        try:
            obj = construct(_load(module, name), self._pool)
            if start:
                if callable(getattr(obj, "start", None)):
                    obj.start(self._pool["loop"])
                self._stoppable.append(obj)
        except ModuleNotFoundError as e:
            _log.info("%s is not installed: %s", slot, e)
            obj = None
        except Exception:       # one broken package costs one feature, never the boot
            _log.exception("%s is unavailable", slot)
            obj = None
        if hasattr(self.services, slot):
            setattr(self.services, slot, obj)
        elif obj is not None:
            self.services.extra[slot] = obj
        self._pool[slot] = obj
        self.loaded[slot] = obj is not None

    # ---- wiring ---------------------------------------------------------------------
    def make_ctx(self, call_tool: Callable[[str, dict], str] | None = None) -> Any:
        """A fresh ToolContext. Its call_tool runs other tools through one Dispatcher per
        top-level call, so every step of a routine shares one loop guard and one cap."""
        ctx = tools.ToolContext(config=self.config, bus=self.bus, services=self.services,
                                platform=self.platform, confirm_gate=self.confirm,
                                attached_file=self._attached)
        if call_tool is None:
            nested: list[Any] = []

            def call_tool(name: str, args: dict) -> str:
                if not nested:
                    dispatcher = _load("alfred.session.dispatch", "Dispatcher")
                    nested.append(dispatcher(tools.registry, lambda: self.make_ctx(call_tool),
                                             self.tunables))
                call = ToolCall(f"step-{next(self._steps)}", name, dict(args or {}))
                return nested[0].run(call, epoch=0).text
        ctx.call_tool = call_tool
        return ctx

    def _on_file(self, e: Any) -> None:
        self._attached = e.path

    def _on_config(self, e: Any) -> None:
        if "start_at_login" in e.keys:          # may write a launch agent: off the loop
            self._loop.run_in_executor(None, _quiet, self._autostart)

    def _autostart(self) -> None:
        self.platform.set_autostart(self.config.flag("start_at_login"))


def _trust_ca() -> None:
    """Frozen and python.org builds have no system CA store: point TLS at certifi's."""
    try:
        import certifi
        for name in ("SSL_CERT_FILE", "REQUESTS_CA_BUNDLE"):
            os.environ.setdefault(name, certifi.where())
    except Exception:
        _log.warning("certifi is unavailable; using the system certificates")


def _data_root() -> None:
    """Pick the data root; a sibling checkout chosen for the first time is written down."""
    root = paths.discover_data_root()
    saved = store.read_json(paths.home_root() / "root.json", {}).get("root")
    if root != paths.code_root() and not os.environ.get("ALFRED_ROOT") and saved != str(root):
        try:
            paths.remember_data_root(root)
            return
        except OSError:
            _log.warning("could not write root.json")
    paths.set_roots(data=root)


def _watch_signals(backend: Backend) -> None:
    """Ctrl-C while Qt owns the main thread: Python-level handlers would wait for the
    next Python call, so the C-level handler writes to a socket the loop thread reads."""
    try:
        reader, writer = socket.socketpair()
        reader.setblocking(False)
        writer.setblocking(False)
        for number in (signal.SIGINT, signal.SIGTERM):
            signal.signal(number, lambda *_: None)
        signal.set_wakeup_fd(writer.fileno(), warn_on_full_buffer=False)
        backend.signal_sock, backend._signal_writer = reader, writer    # keep both alive
    except (ValueError, OSError):       # not the main thread, or no sockets
        _log.warning("signals are not handled")


def main(argv: list[str] | None = None) -> int:
    args = sys.argv[1:] if argv is None else list(argv)
    check = "--check" in args
    log.setup()
    bus = ev.Bus()
    log.install_crash_handler(lambda summary: bus.publish(ev.CrashReported(summary)))
    _trust_ca()
    os.environ.setdefault("LANG", "en_US.UTF-8")
    _data_root()
    config = Config()
    set_config(config)
    if config.flag("debug_timestamps"):
        log.setup(debug=True)
    meter, tunables = ev.Meter(), Tunables()
    config.on_change(lambda keys: bus.publish(ev.ConfigChanged(frozenset(keys))))
    backend = Backend(config, bus, meter, tunables, check=check)
    if check:
        backend.run()
        sys.stdout.write("".join(f"{name}: {'ok' if ok else 'not loaded'}\n"
                                 for name, ok in backend.loaded.items()))
        return 0
    _watch_signals(backend)
    code = 1
    try:
        from alfred.ui.app import qt_post, run_ui
        qt_post(backend.start)      # runs once the window is up: nothing published is missed
        code = run_ui(bus, config, meter, get_platform())
    except Exception:
        _log.exception("the window failed")
    backend.shutdown()
    if backend.thread is not None:      # the goodbye is still being spoken
        backend.done.wait(tunables.goodbye_start_s + tunables.goodbye_finish_s + 2 * _SPARE_S)
    return code
