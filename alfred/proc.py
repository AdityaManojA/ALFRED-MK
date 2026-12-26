"""Child processes. The ONLY module that imports subprocess."""
from __future__ import annotations

import os
import shutil
import subprocess
from dataclasses import dataclass
from typing import Any, Mapping, Sequence

_backend: Any = None
_launches = 0
# Windows: no console window flashes up for a child.
_HIDDEN = getattr(subprocess, "CREATE_NO_WINDOW", 0)


@dataclass(frozen=True)
class ProcResult:
    code: int
    out: str
    err: str

    @property
    def ok(self) -> bool:
        return self.code == 0


def run(argv: Sequence[str], *, timeout: float = 10.0, input: str | bytes | None = None,
        env: Mapping[str, str] | None = None, cwd: str | None = None,
        binary: bool = False) -> ProcResult:
    """Never shell=True. Never raises: a missing program (or empty argv) gives code
    127, a timeout code 124 with err='timeout' (the child is killed), any other OS
    error 126. Hidden window on Windows. With binary=True, out is bytes."""
    global _launches
    _launches += 1
    if _backend is not None:
        return _backend.run(argv, timeout=timeout, input=input, env=env, cwd=cwd, binary=binary)
    empty: Any = b"" if binary else ""
    if isinstance(input, str) and binary:
        input = input.encode("utf-8")
    elif isinstance(input, bytes) and not binary:
        input = input.decode("utf-8", "replace")
    text = {} if binary else {"text": True, "encoding": "utf-8", "errors": "replace"}
    try:
        done = subprocess.run([str(a) for a in argv], input=input, capture_output=True,
                              stdin=None if input is not None else subprocess.DEVNULL,
                              timeout=timeout, env=dict(env) if env is not None else None,
                              cwd=cwd, creationflags=_HIDDEN, **text)
    except subprocess.TimeoutExpired:
        return ProcResult(124, empty, "timeout")
    except (FileNotFoundError, NotADirectoryError, IndexError):
        return ProcResult(127, empty, "not found")
    except (OSError, ValueError) as exc:
        return ProcResult(126, empty, str(exc))
    err = done.stderr.decode("utf-8", "replace") if binary else done.stderr
    return ProcResult(done.returncode, done.stdout, err)


def spawn(argv: Sequence[str], *, env: Mapping[str, str] | None = None,
          cwd: str | None = None) -> int:
    """Detached, no pipes. Returns the pid, or 0 on failure."""
    global _launches
    _launches += 1
    if _backend is not None:
        return _backend.spawn(argv, env=env, cwd=cwd)
    null = subprocess.DEVNULL
    detached = _HIDDEN | getattr(subprocess, "DETACHED_PROCESS", 0)
    try:
        return subprocess.Popen([str(a) for a in argv], stdin=null, stdout=null, stderr=null,
                                env=dict(env) if env is not None else None, cwd=cwd,
                                start_new_session=os.name == "posix",
                                creationflags=detached).pid
    except (OSError, ValueError, IndexError):
        return 0


def which(name: str) -> str | None:
    """Path of a program, or None. A test backend that has which() answers instead."""
    probe = getattr(_backend, "which", None)
    return probe(name) if probe else shutil.which(name)


def osascript(script: str, *args: str, timeout: float = 10.0) -> ProcResult:
    """macOS: script on stdin, args as argv (never interpolated into the script)."""
    return run(["osascript", "-", *args], input=script, timeout=timeout)


def launches() -> int:
    """Count of run+spawn calls since start (idle-budget test)."""
    return _launches


def use(backend: Any) -> None:
    """Tests: backend has run(argv, **kw) -> ProcResult and spawn(argv, **kw) -> int,
    and optionally which(name) -> str | None. None restores real processes."""
    global _backend
    _backend = backend
