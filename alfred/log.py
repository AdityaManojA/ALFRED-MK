"""Logging to ~/.alfred/logs, secret redaction and the crash handler."""
from __future__ import annotations

import logging
import os
import re
import sys
import threading
import traceback
from typing import Any, Callable

from alfred import paths

FORMAT = "%(asctime)s %(levelname).1s %(name)s %(message)s"
_KEY_SHAPES = re.compile(r"AIza[0-9A-Za-z_-]{20,}|sk-[A-Za-z0-9]{20,}")
_handlers: list[logging.Handler] = []
_setup_for: list[Any] = []


def strict() -> bool:
    return os.environ.get("ALFRED_STRICT") == "1"


def __getattr__(name: str) -> Any:      # STRICT is read at access time, never cached
    if name == "STRICT":
        return strict()
    raise AttributeError(name)


def redact(text: str) -> str:
    """Replaces every Config.secret_values() occurrence of 4 or more characters and
    anything matching AIza[0-9A-Za-z_-]{20,} / sk-[A-Za-z0-9]{20,} with '***'."""
    text = str(text)
    try:
        from alfred.config import get_config
        secrets = sorted(set(get_config().secret_values()), key=len, reverse=True)
    except Exception:
        secrets = []
    for secret in secrets:
        if len(secret) >= 4:      # a 1-3 character value would blank ordinary words
            text = text.replace(secret, "***")
    return _KEY_SHAPES.sub("***", text)


class _Redacting(logging.Formatter):
    """Redacts the finished line, so arguments and tracebacks are covered too."""
    def format(self, record: logging.LogRecord) -> str:
        return redact(super().format(record))


def setup(*, debug: bool = False) -> None:
    """Idempotent. Rotating file ~/.alfred/logs/alfred.log (2 MB x 3), format
    '%(asctime)s %(levelname).1s %(name)s %(message)s'. stderr handler when debug
    or ALFRED_DEBUG=1. Installs the redaction filter."""
    from logging.handlers import RotatingFileHandler
    debug = debug or os.environ.get("ALFRED_DEBUG") == "1"
    wanted = (paths.log_dir(), debug)
    if _setup_for == [wanted]:
        return
    root = logging.getLogger("alfred")
    for old in _handlers:
        root.removeHandler(old)
        old.close()
    _handlers.clear()
    try:
        paths.log_dir().mkdir(parents=True, exist_ok=True)
        _handlers.append(RotatingFileHandler(paths.log_dir() / "alfred.log", maxBytes=2_000_000,
                                             backupCount=3, encoding="utf-8", delay=True))
    except OSError:
        debug = True      # nowhere to write: stderr is better than silence
    if debug:
        _handlers.append(logging.StreamHandler(sys.stderr))
    for handler in _handlers:
        handler.setFormatter(_Redacting(FORMAT))
        root.addHandler(handler)
    root.setLevel(logging.DEBUG if debug else logging.INFO)
    _setup_for[:] = [wanted]


def get(name: str) -> logging.Logger:
    """A logger under 'alfred', so setup()'s handlers see it."""
    return logging.getLogger(name if name.split(".")[0] == "alfred" else f"alfred.{name}")


def event(logger: logging.Logger, what: str, **fields: object) -> None:
    """One line: 'what key=value key=value'. Values repr'd, cut to 200 chars."""
    logger.info("%s", " ".join([what, *(f"{k}={repr(v)[:200]}" for k, v in fields.items())]))


def _report(exc: BaseException | None, on_crash: Callable[[str], Any] | None,
            where: str = "") -> None:
    """Append a redacted traceback to the crash log and tell on_crash. Never raises."""
    try:
        from logging.handlers import RotatingFileHandler
        trace = "".join(traceback.format_exception(exc)) if exc else ""
        summary = redact(f"{where} {type(exc).__name__ if exc else ''}: {exc or ''}".strip())[:200]
        paths.crash_log().parent.mkdir(parents=True, exist_ok=True)
        out = RotatingFileHandler(paths.crash_log(), maxBytes=2_000_000, backupCount=3,
                                  encoding="utf-8")
        out.setFormatter(_Redacting("%(asctime)s %(message)s"))
        try:
            out.handle(logging.makeLogRecord({"msg": f"{summary}\n{trace}"}))
        finally:
            out.close()
        if on_crash:
            on_crash(summary)
    except Exception:
        pass


_on_crash: list[Callable[[str], Any] | None] = [None]


def install_crash_handler(on_crash: Callable[[str], Any] | None = None) -> None:
    """sys.excepthook, threading.excepthook. Appends a redacted traceback to
    paths.crash_log() and calls on_crash(summary). Never raises."""
    _on_crash[0] = on_crash

    def hook(exc_type: type[BaseException], exc: BaseException, tb: Any) -> None:
        if issubclass(exc_type, KeyboardInterrupt):
            sys.__excepthook__(exc_type, exc, tb)
        else:
            _report(exc, on_crash)

    def thread_hook(args: threading.ExceptHookArgs) -> None:
        if args.exc_value is not None and not issubclass(args.exc_type, SystemExit):
            _report(args.exc_value, on_crash, f"thread {getattr(args.thread, 'name', '?')}")

    sys.excepthook = hook
    threading.excepthook = thread_hook


def loop_exception_handler(loop: Any, context: dict[str, Any]) -> None:
    """For loop.set_exception_handler: same crash log, same on_crash."""
    exc = context.get("exception")
    _report(exc, _on_crash[0], f"loop {context.get('message', '')}".strip())
