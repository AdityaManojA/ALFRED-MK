"""alfred.log, tunables, proc, net, cache, guard, and the import-hygiene check."""
from __future__ import annotations

import logging
import sys
import threading
from pathlib import Path

import pytest

import alfred
from alfred import AlfredError, cache, config, guard, log, net, paths, proc
from alfred.tunables import Tunables

REPO = Path(__file__).resolve().parent.parent


@pytest.fixture(autouse=True)
def roots(tmp_path: Path, monkeypatch: pytest.MonkeyPatch):
    for name in ("code", "data", "home"):
        (tmp_path / name).mkdir(exist_ok=True)
    paths.set_roots(code=tmp_path / "code", data=tmp_path / "data", home=tmp_path / "home")
    config.set_config(config.Config())
    cache.clear()
    hooks = sys.excepthook, threading.excepthook
    yield tmp_path
    sys.excepthook, threading.excepthook = hooks
    proc.use(None)
    net.use(None)
    config.set_config(None)
    paths.reset_roots()


# ---- import hygiene (the one real child process of this file) ----------------------
def test_foundation_imports_nothing_third_party_and_creates_nothing(tmp_path: Path) -> None:
    code = (
        "import sys, threading\n"
        "before = set(sys.modules)\n"
        "import alfred\n"
        "from alfred import paths, config, store, bus, log, tunables, proc, net, cache, guard\n"
        "new = {m.split('.')[0] for m in set(sys.modules) - before}\n"
        "print(sorted(new - set(sys.stdlib_module_names) - {'alfred'}), threading.active_count())\n"
    )
    proc.use(None)
    result = proc.run([sys.executable, "-c", code], cwd=str(REPO), timeout=30,
                      env={"HOME": str(tmp_path), "PYTHONDONTWRITEBYTECODE": "1"})
    assert (result.code, result.out.strip()) == (0, "[] 1"), result.err
    assert result.ok and list(tmp_path.joinpath("home").iterdir()) == []
    assert alfred.__version__ == "11.0.0" and issubclass(net.NetError, AlfredError)


# ---- proc ------------------------------------------------------------------------
def test_proc_never_raises(monkeypatch: pytest.MonkeyPatch) -> None:
    proc.use(None)
    seen: dict = {}

    def slow(argv, **kw):
        seen.update(kw, argv=argv)
        raise proc.subprocess.TimeoutExpired(argv, kw["timeout"])
    monkeypatch.setattr(proc.subprocess, "run", slow)
    assert proc.run(["sleep", 60], timeout=0.01) == proc.ProcResult(124, "", "timeout")
    assert seen["argv"] == ["sleep", "60"] and "shell" not in seen
    assert seen["stdin"] is proc.subprocess.DEVNULL
    assert proc.run(["x"], binary=True, timeout=0.01).out == b""
    monkeypatch.undo()
    proc.use(None)
    missing = proc.run(["alfred-no-such-program-xyz", "--version"])
    assert (missing.code, missing.ok) == (127, False)
    assert proc.run([]).code == 127
    assert proc.spawn(["alfred-no-such-program-xyz"]) == 0
    assert proc.which("alfred-no-such-program-xyz") is None


def test_proc_backend_and_launch_counter() -> None:
    class Fake:
        def __init__(self) -> None:
            self.calls: list = []

        def run(self, argv, **kw) -> proc.ProcResult:
            self.calls.append((list(argv), kw))
            return proc.ProcResult(0, "front", "")

        def spawn(self, argv, **kw) -> int:
            self.calls.append((list(argv), kw))
            return 4242
    fake, start = Fake(), proc.launches()
    proc.use(fake)
    assert proc.osascript("on run argv\nend run", "a b", timeout=3).out == "front"
    argv, kw = fake.calls[0]
    assert argv == ["osascript", "-", "a b"] and kw["input"].startswith("on run")
    assert kw["timeout"] == 3 and proc.spawn(["open", "-a", "Music"]) == 4242
    assert proc.launches() == start + 2


# ---- net -------------------------------------------------------------------------
class _Http:
    def __init__(self, reply) -> None:
        self.reply, self.calls = reply, []

    def request(self, method: str, url: str, **kw):
        self.calls.append((method, url, kw))
        if isinstance(self.reply, Exception):
            raise self.reply
        return self.reply


def test_net_helpers_through_a_backend() -> None:
    http = _Http(net.Response(200, '{"rate": 1.5}', b'{"rate": 1.5}'))
    net.use(http)
    assert net.get_json("https://api.example.com/v1", params={"q": 1}) == {"rate": 1.5}
    assert http.calls[0][0] == "GET" and http.calls[0][2]["params"] == {"q": 1}
    assert http.calls[0][2]["timeout"] == 8.0
    assert net.get_text("https://api.example.com/v1") == '{"rate": 1.5}'
    assert net.get_bytes("https://api.example.com/v1") == b'{"rate": 1.5}'
    assert net.post_json("https://api.example.com/v1", json={"a": 1}) == {"rate": 1.5}
    assert http.calls[-1][0] == "POST" and http.calls[-1][2]["json"] == {"a": 1}
    with pytest.raises(net.NetError, match="too large"):
        net.get_bytes("https://api.example.com/v1", max_bytes=3)
    http.reply = net.Response(204)
    assert net.post_json("https://api.example.com/v1") is None


def test_net_errors_are_speakable_and_hide_the_url() -> None:
    url = "https://api.example.com/v1?key=hunter2"
    http = _Http(net.Response(503, "down"))
    net.use(http)
    assert net.request("GET", url).status == 503                   # request() does not raise
    with pytest.raises(net.NetError) as bad:
        net.get_json(url)
    assert str(bad.value) == "api.example.com answered 503."
    http.reply = ConnectionError("refused " + url)
    with pytest.raises(net.NetError) as down:
        net.get_text(url)
    assert str(down.value) == "I could not reach api.example.com."
    http.reply = net.Response(200, "<html>")
    with pytest.raises(net.NetError, match="api.example.com sent an answer I could not read"):
        net.get_json(url)
    assert "requests" not in vars(net)


# ---- cache -----------------------------------------------------------------------
def test_cache_ttl(monkeypatch: pytest.MonkeyPatch) -> None:
    now = [100.0]
    monkeypatch.setattr(cache.time, "monotonic", lambda: now[0])
    k = cache.key("fx", to="EUR", base="USD")
    assert k == "fx:base=USD|to=EUR" and cache.get(k) is None
    cache.put(k, {"rate": 2}, 60)
    cache.put("weather:city=Gotham", "rain", 600)
    now[0] += 59
    assert cache.get(k) == {"rate": 2}
    now[0] += 2
    assert cache.get(k) is None and cache.get("weather:city=Gotham") == "rain"
    assert cache.invalidate("weather:") == 1 and cache.invalidate("weather:") == 0
    cache.put("a", 1, 5)
    cache.clear()
    assert cache.get("a") is None


# ---- tunables --------------------------------------------------------------------
def test_tunables_fast_divides_every_wait() -> None:
    t, fast = Tunables(), Tunables.fast()
    assert (t.mic_rate, t.out_rate, t.tool_timeout_s, t.wake_threshold) == (16000, 24000, 30.0,
                                                                            0.038)
    assert fast.tool_timeout_s == pytest.approx(0.3)
    assert fast.confirm_timeout_s == pytest.approx(0.9)
    assert fast.out_latency_s == 0.001                             # floor of 1 ms
    assert fast.out_queue_s == t.out_queue_s                       # a buffer length, not a wait
    assert (fast.mic_rate, fast.tool_pool, fast.backoff_jitter) == (16000, 4, 0.2)
    with pytest.raises(AttributeError):
        t.tool_pool = 9                                            # frozen


# ---- log -------------------------------------------------------------------------
def test_log_file_event_and_redaction(roots: Path) -> None:
    config.get_config().set("gemini_api_key", "super-secret-value")
    log.setup()
    log.setup()                                                    # idempotent
    logger = log.get("alfred.test")
    assert log.get("tools.money").name == "alfred.tools.money"
    assert len(logging.getLogger("alfred").handlers) == 1
    log.event(logger, "tool.done", name="weather", ms=12, note="x" * 500)
    logger.warning("key is %s", "super-secret-value")
    try:
        raise ValueError("boom super-secret-value")
    except ValueError:
        logger.exception("failed")
    for handler in logging.getLogger("alfred").handlers:
        handler.flush()
    text = (roots / "home" / "logs" / "alfred.log").read_text()
    line = text.splitlines()[0]
    assert " I alfred.test tool.done name='weather' ms=12 note='xxx" in line
    assert len(line) < 300 and "key is ***" in text and "ValueError: boom ***" in text
    assert "super-secret-value" not in text
    paths.set_roots(home=roots / "elsewhere")                      # a new root replaces handlers
    log.setup()
    assert len(logging.getLogger("alfred").handlers) == 1
    logging.getLogger("alfred").handlers[0].close()
    logging.getLogger("alfred").handlers.clear()
    log._setup_for.clear()


def test_strict_is_read_at_call_time(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv("ALFRED_STRICT", raising=False)
    assert log.strict() is False and log.STRICT is False
    monkeypatch.setenv("ALFRED_STRICT", "1")
    assert log.strict() is True and log.STRICT is True


def test_crash_handler_writes_redacted_traceback(roots: Path) -> None:
    config.get_config().set("spotify_client_secret", "hush-hush-1234")
    seen: list[str] = []
    log.install_crash_handler(seen.append)
    try:
        raise RuntimeError("it broke hush-hush-1234")
    except RuntimeError as exc:
        sys.excepthook(type(exc), exc, exc.__traceback__)
    worker = threading.Thread(target=lambda: 1 / 0, name="tool-1")
    worker.start()
    worker.join()
    log.loop_exception_handler(None, {"message": "task died", "exception": KeyError("k")})
    log.loop_exception_handler(None, {"message": "no exception here"})
    text = paths.crash_log().read_text()
    assert seen[0] == "RuntimeError: it broke ***" and "hush-hush-1234" not in text
    assert seen[1] == "thread tool-1 ZeroDivisionError: division by zero"
    assert seen[2].startswith("loop task died KeyError") and len(seen) == 4
    assert "Traceback (most recent call last)" in text and "ZeroDivisionError" in text
    log.install_crash_handler(lambda summary: 1 / 0)               # a bad callback is contained
    sys.excepthook(ValueError, ValueError("x"), None)


# ---- guard -----------------------------------------------------------------------
@pytest.fixture
def home(roots: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """A fake user home holding the data and code roots, as on a real machine."""
    user = (roots / "user").resolve()
    monkeypatch.setenv("HOME", str(user))
    monkeypatch.setenv("USERPROFILE", str(user))
    for name in ("Desktop", "Documents", "Library", ".ssh", ".alfred", "app/config", "repo"):
        (user / name).mkdir(parents=True)
    paths.set_roots(code=user / "repo", data=user / "app", home=user / ".alfred")
    return user


def test_resolve_shortcuts_and_never_the_cwd(home: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.chdir(home / "Library")
    assert guard.resolve("desktop") == home / "Desktop"
    assert guard.resolve("Downloads/sub/file.txt") == home / "Downloads" / "sub" / "file.txt"
    assert guard.resolve("home") == home and guard.resolve("~/x.txt") == home / "x.txt"
    assert guard.resolve("notes.txt") == home / "Desktop" / "notes.txt"
    assert guard.resolve("notes.txt", base=home / "Documents") == home / "Documents" / "notes.txt"
    assert guard.resolve("desktop/../.ssh/id") == home / ".ssh" / "id"   # normalised


def test_check_read_blocks_secrets(home: Path) -> None:
    assert guard.check_read("documents/report.pdf") == home / "Documents" / "report.pdf"
    for bad in ("~/.ssh/id_ed25519", "~/.gnupg", "~/Library/Keychains/login.keychain-db",
                str(paths.secrets_file()), str(paths.config_file()), "desktop/../.ssh/config"):
        with pytest.raises(AlfredError):
            guard.check_read(bad)


def test_check_write_policy(home: Path, tmp_path: Path) -> None:
    assert guard.check_write("desktop/new.txt") == home / "Desktop" / "new.txt"
    assert guard.check_write(home / "app" / "data" / "export.csv")
    for bad in (tmp_path / "outside.txt", "/etc/hosts", "~/Library/Preferences/x.plist",
                home / "app" / "config" / "protocols.yaml", home / "app" / "memory" / "x.json",
                home / "repo" / "alfred" / "app.py", "~/.ssh/authorized_keys"):
        with pytest.raises(AlfredError):
            guard.check_write(bad)
    with pytest.raises(AlfredError, match="I am not allowed to write there."):
        guard.check_write("/usr/local/bin/tool")


def test_symlink_cannot_escape_the_policy(home: Path) -> None:
    (home / "Desktop" / "keys").symlink_to(home / ".ssh")
    with pytest.raises(AlfredError):
        guard.check_read("desktop/keys/id_rsa")


def test_protected_roots(home: Path) -> None:
    for path in (home, home / "Desktop", home / "Documents", home / "Downloads", Path("/"),
                 Path("/Volumes/Backup")):
        assert guard.is_protected_root(path), path
    assert not guard.is_protected_root(home / "Desktop" / "old")
