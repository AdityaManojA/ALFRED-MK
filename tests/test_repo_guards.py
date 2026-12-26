"""Repo-wide rules of ARCHITECTURE section 13, checked on source text: nothing here needs
a display, the network or a second process. A guard over a file that is not built yet skips."""
from __future__ import annotations

import ast
import asyncio
import functools
import json
import re
import sys
import threading
from pathlib import Path
from typing import Iterator

import pytest

import fake_link
from alfred import app, proc, tools
from alfred.bus import LinkStatus, Meter
from alfred.config import get_config
from alfred.tunables import Tunables
from conftest import GOLDEN, FakeBus

ROOT = Path(__file__).resolve().parents[1]
SOURCES = sorted((ROOT / "alfred").rglob("*.py"))
TOOL_FILES = [p for p in SOURCES if p.parent.name == "tools" and p.name != "__init__.py"]
FOUNDATION = {"alfred", "alfred.paths", "alfred.config", "alfred.store", "alfred.bus",
              "alfred.log", "alfred.tunables", "alfred.proc", "alfred.net", "alfred.cache",
              "alfred.guard", "alfred.api", "alfred.confirm", "alfred.tools", "alfred.platform",
              "alfred.AlfredError", "alfred.__version__"}
DROPPED = {"my_plugin", "screen_capture", "shutdown_jarvis"}
PERSONA = re.compile(r"\bsir\b|\bmadam\b|master wayne|heavenly restriction", re.I)
LOOP_PHRASES = re.compile(r"\b(has|have|was|were) been delivered\b|\bbriefing delivered\b|"
                          r"\bcall (this|the) tool again\b", re.I)
_SCOPES = (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda)


def rel(path: Path) -> str:
    return path.relative_to(ROOT).as_posix()


@functools.cache
def tree(path: Path) -> ast.Module:
    return ast.parse(path.read_text(encoding="utf-8"), str(path))


def nodes(node: ast.AST, top: bool) -> Iterator[ast.AST]:
    """Every node; with top=True only what runs at import time (no function bodies)."""
    for child in ast.iter_child_nodes(node):
        if top and (isinstance(child, _SCOPES) or isinstance(child, ast.If)
                    and "TYPE_CHECKING" in ast.unparse(child.test)):
            continue
        yield child
        yield from nodes(child, top)


def imports(path: Path, top: bool = False) -> list[str]:
    """Dotted names imported by a file; 'from alfred import x' counts as 'alfred.x'."""
    found: list[str] = []
    for node in nodes(tree(path), top):
        if isinstance(node, ast.Import):
            found += [a.name for a in node.names]
        elif isinstance(node, ast.ImportFrom):
            base = node.module or ""
            if node.level:                       # relative: resolve against the file's package
                package = rel(path.parent).split("/")[:len(path.parent.parts)]
                base = ".".join(package[:len(package) - node.level + 1] + ([base] if base else []))
            found += [f"{base}.{a.name}" for a in node.names] if base in ("alfred", "google") \
                else [base]
    return found


def under(name: str, root: str) -> bool:
    return name == root or name.startswith(root + ".")


@pytest.mark.parametrize("module, allowed", [
    ("subprocess", ("alfred/proc.py",)),
    ("requests", ("alfred/net.py",)),
    ("google.genai", ("alfred/session/link.py", "alfred/llm.py")),
    ("PyQt6", ("alfred/ui/",)),
    ("alfred.ui", ("alfred/ui/", "alfred/app.py")),
])
def test_single_seam_imports(module, allowed):
    bad = [rel(p) for p in SOURCES if not rel(p).startswith(allowed)
           and any(under(name, module) for name in imports(p))]
    assert not bad, f"only {allowed} may import {module}: {bad}"


def test_import_alfred_loads_no_heavy_module():
    """Module-level imports are the stdlib and alfred itself (plus PyQt6 inside alfred/ui),
    so importing any alfred module pulls in nothing heavy. Everything else is lazy."""
    bad = []
    for path in SOURCES:
        ui = rel(path).startswith("alfred/ui/")
        for name in imports(path, top=True):
            root = name.split(".")[0]
            ok = root in sys.stdlib_module_names or root == "alfred" or (ui and root == "PyQt6")
            if not ok or (under(name, "alfred.ui") and not ui):
                bad.append(f"{rel(path)}: {name}")
    assert not bad, f"heavy or third-party import at module level: {bad}"
    assert not any(isinstance(n, ast.Import | ast.ImportFrom) for n in tree(
        ROOT / "alfred" / "__init__.py").body[1:] if not isinstance(n, ast.ImportFrom)
        or n.module != "__future__"), "alfred/__init__.py imports nothing"


def test_tool_files_import_only_the_foundation():
    bad = []
    for path in TOOL_FILES:
        for node in nodes(tree(path), top=False):
            if isinstance(node, ast.ImportFrom) and node.module == "alfred.platform":
                bad += [f"{rel(path)}: alfred.platform.{a.name}" for a in node.names
                        if a.name not in ("Platform", "PlatformError")]
        bad += [f"{rel(path)}: {name}" for name in imports(path)
                if under(name, "alfred") and name not in FOUNDATION]
    assert not bad, f"tool files may import only the foundation modules: {bad}"


def test_file_and_repo_size():
    files = [*SOURCES, *(ROOT / "alfred").rglob("*.txt"), *(ROOT / "alfred").rglob("*.html"),
             *(ROOT / "tests").rglob("*.py"), *(ROOT / "scripts").rglob("*.py"), ROOT / "main.py"]
    sizes = {rel(p): len(p.read_text(encoding="utf-8").splitlines()) for p in files}
    assert not {name: n for name, n in sizes.items() if n > 800}, "no file over 800 lines"
    assert sum(sizes.values()) < 30_000, f"{sum(sizes.values())} lines; the cap is 30,000"


def test_sources_use_lf_and_no_print():
    bad = [rel(p) for p in SOURCES if b"\r\n" in p.read_bytes()]
    bad += [f"{rel(p)}:{n.lineno} print" for p in SOURCES for n in nodes(tree(p), False)
            if isinstance(n, ast.Call) and isinstance(n.func, ast.Name) and n.func.id == "print"]
    assert not bad


def test_only_the_session_sends_on_the_link():
    sends = {"send_audio", "end_audio", "send_tool_response"}
    allowed = ("alfred/session/session.py", "alfred/session/link.py")
    bad = [f"{rel(p)}:{n.lineno}" for p in SOURCES if rel(p) not in allowed
           for n in nodes(tree(p), False)
           if isinstance(n, ast.Call) and isinstance(n.func, ast.Attribute) and n.func.attr in sends]
    assert not bad, f"Session._send is the only caller of the link's send methods: {bad}"


def test_tool_sources_have_no_persona_words_or_loop_phrases():
    bad = [f"{rel(p)}:{n.lineno} {n.value[:60]!r}" for p in TOOL_FILES for n in nodes(tree(p), False)
           if isinstance(n, ast.Constant) and isinstance(n.value, str)
           and (PERSONA.search(n.value) or LOOP_PHRASES.search(n.value))]
    assert not bad


# ---- the registry after discover() ----------------------------------------------------
def planned_tools() -> dict[str, str]:
    """tool name -> owning file, from the table in ARCHITECTURE 5.2."""
    text = (ROOT / "docs" / "ARCHITECTURE.md").read_text(encoding="utf-8")
    rows = re.findall(r"^\| `tools/(\w+\.py)` \| \w+ \| \d+ \| (.+?) \|$", text, re.M)
    return {name.strip(): file for file, names in rows for name in names.split(",")}


@pytest.fixture(scope="module")
def failed_modules() -> list[str]:
    return tools.discover()


def test_every_golden_tool_is_registered_with_parity(failed_modules, assert_matches_legacy):
    golden = json.loads(GOLDEN.read_text(encoding="utf-8"))
    planned = planned_tools()
    assert len(golden) == 84 and set(planned) == set(golden)
    built = {p.name for p in TOOL_FILES}
    assert not failed_modules, f"tool modules that fail to import: {failed_modules}"
    for name in sorted(golden):
        if planned[name] in built:
            assert_matches_legacy(name)
    names = set(tools.registry.names())
    assert names <= set(golden), f"tools that legacy never had: {sorted(names - set(golden))}"
    assert not names & DROPPED and not [n for n in names if "alexa" in n or "echo" in n]
    missing = sorted({f for f in planned.values() if f not in built})
    if missing:
        pytest.skip(f"{len(names)} of 84 tools checked; not built yet: {', '.join(missing)}")
    assert len(tools.registry.declarations("darwin")) <= 84 and len(names) == 84


def test_tool_descriptions_are_short(failed_modules):
    long = {n: len(tools.registry.get(n).description) for n in tools.registry.names()
            if len(tools.registry.get(n).description) > 400}
    assert not long, f"descriptions over 400 characters: {long}"
    assert all(tools.registry.get(n).description.strip() for n in tools.registry.names())


# ---- ten idle minutes ------------------------------------------------------------------
class FastLoop(asyncio.SelectorEventLoop):
    """Virtual time: with jump on, an idle loop moves its clock to the next timer."""
    jump = False
    _ahead = 0.0

    def time(self) -> float:
        return super().time() + self._ahead

    def _run_once(self) -> None:
        if self.jump and not self._ready and self._scheduled:
            self._ahead += max(0.0, self._scheduled[0].when() - self.time())
        super()._run_once()


def test_ten_idle_minutes_launch_no_process_and_start_no_thread(monkeypatch, fake_platform,
                                                                fake_proc, failed_modules):
    """The real backend (every service that exists) against a fake link, platform and
    process runner, with no audio devices: connected, then asleep, then parked."""
    link = fake_link.FakeLink()
    real_load = app._load

    def load(module: str, name: str):
        if module in ("alfred.audio.mic", "alfred.audio.speaker", "alfred.audio.wake"):
            raise ModuleNotFoundError(module)        # no PortAudio and no model in a test
        return (lambda: link) if module == "alfred.session.link" else real_load(module, name)
    monkeypatch.setattr(app, "_load", load)
    get_config().set("gemini_api_key", "test-key")
    bus = FakeBus()
    loop = FastLoop()
    backend = app.Backend(get_config(), bus, Meter(), Tunables(), loop_factory=lambda: loop)
    seen: dict[str, object] = {}

    async def idle() -> None:
        for _ in range(2000):                        # real time: boot and connect
            if any(e.status == "online" for e in bus.of(LinkStatus)):
                break
            await asyncio.sleep(0.005)
        seen["online"] = [e.status for e in bus.of(LinkStatus)]
        threads, launches, sent = set(threading.enumerate()), proc.launches(), len(link.sent)
        loop.jump = True
        started = loop.time()
        await asyncio.sleep(600)
        loop.jump = False
        seen.update(elapsed=loop.time() - started, launches=proc.launches() - launches,
                    threads=[t.name for t in set(threading.enumerate()) - threads],
                    kinds={s[0] for s in link.sent[sent:]})
        backend.shutdown()

    loop.call_soon(lambda: asyncio.ensure_future(idle()))
    backend.run()
    assert backend.loaded["session"] and "online" in seen["online"]
    assert seen["elapsed"] >= 600
    assert seen["launches"] == 0 and fake_proc.calls == [] and fake_proc.spawned == []
    assert seen["threads"] == [], f"threads started while idle: {seen['threads']}"
    assert seen["kinds"] <= {"audio", "end_audio"}, "only keepalive silence is sent while idle"
    assert link.violations == [] and backend.done.is_set()
