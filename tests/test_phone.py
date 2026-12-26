"""Phone link: lazy start, pairing, bearer on every route, whitelist, upload cap, idle stop."""
from __future__ import annotations

import asyncio
import ssl
import subprocess
import sys
from pathlib import Path

import pytest

from alfred import bus, paths
from alfred.services import phone

IP = "192.168.7.20"


class Handle:
    def __init__(self, delay: float, fn) -> None:
        self.delay, self.fn, self.cancelled = delay, fn, False

    def cancel(self) -> None:
        self.cancelled = True


class FakeLoop:
    """Runs posted work inline and records timers instead of waiting."""
    def __init__(self) -> None:
        self.timers: list[Handle] = []

    def call_soon_threadsafe(self, fn, *args) -> None:
        fn(*args)

    def run_in_executor(self, _executor, fn, *args) -> None:
        fn(*args)

    def call_later(self, delay: float, fn, *args) -> Handle:
        self.timers.append(Handle(delay, fn))
        return self.timers[-1]

    def live(self) -> list[Handle]:
        return [t for t in self.timers if not t.cancelled]

    def fire(self) -> None:
        (timer,) = self.live()             # the link keeps exactly one
        timer.cancelled = True             # a fired timer is spent
        timer.fn()


class FakeServer:
    should_exit = False


class FakeOut:
    def __init__(self) -> None:
        self.taps: list = []

    def add_tap(self, fn):
        self.taps.append(fn)
        return lambda: self.taps.remove(fn)


@pytest.fixture
def link(fake_bus, services, clock, monkeypatch):
    """A PhoneLink whose network half is replaced: no socket is ever opened."""
    from alfred import config
    monkeypatch.setattr(phone, "_lan_ip", lambda: IP)
    services.audio_out = FakeOut()
    pl = phone.PhoneLink(config.get_config(), fake_bus, services, FakeLoop())
    pl._clock = clock
    pl.serve_calls = []

    def fake_serve(app, ip):
        pl.serve_calls.append(ip)
        pl.app = app
        return FakeServer(), 8765
    monkeypatch.setattr(pl, "_serve", fake_serve)
    return pl


@pytest.fixture
def client(link):
    from fastapi.testclient import TestClient
    link.start_pairing()
    return TestClient(link.app)            # in-process ASGI calls, no socket


def pair(link, client) -> dict:
    code = link._bus.last(bus.PhonePairing).code
    token = client.post("/pair", json={"code": code}).json()["token"]
    return {"Authorization": f"Bearer {token}"}


def test_import_loads_no_web_stack():
    code = ("import sys, alfred.services.phone; "
            "bad = [m for m in ('fastapi', 'uvicorn', 'starlette', 'cryptography', 'qrcode') "
            "if m in sys.modules]; sys.exit(repr(bad) if bad else 0)")
    done = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True,
                          cwd=Path(phone.__file__).parents[2])
    assert done.returncode == 0, done.stderr


def test_nothing_starts_before_pairing(link, fake_bus):
    assert link.serve_calls == [] and link._loop.timers == []
    assert not link.is_linked() and not fake_bus.of(bus.PhonePairing)
    assert not (paths.home_root() / "phone_cert").exists()


def test_pair_request_starts_once_and_publishes_qr(link, fake_bus):
    fake_bus.publish(bus.PairPhoneRequested())
    first = fake_bus.last(bus.PhonePairing)
    assert first.url == f"https://{IP}:8765/" and len(first.code) == 6
    assert set(first.code) <= set(phone.ALPHABET)
    png = Path(first.qr_png)
    assert png.exists() and png.read_bytes()[:4] == b"\x89PNG"
    assert paths.cache_dir() in png.parents
    fake_bus.publish(bus.PairPhoneRequested())
    assert link.serve_calls == [IP]                          # one server, a new code
    assert fake_bus.last(bus.PhonePairing).code != first.code
    assert len(link._loop.live()) == 1 and link._loop.live()[0].delay == phone.IDLE_S


def test_no_network_address_is_a_toast(link, fake_bus, monkeypatch):
    monkeypatch.setattr(phone, "_lan_ip", lambda: "")
    link.start_pairing()
    assert link.serve_calls == [] and "network address" in fake_bus.last(bus.Toast).text


def test_start_failure_is_a_toast_when_not_strict(link, fake_bus, monkeypatch):
    monkeypatch.setenv("ALFRED_STRICT", "0")
    monkeypatch.setattr(link, "_serve", lambda app, ip: 1 / 0)
    link.start_pairing()
    assert fake_bus.last(bus.Toast).level == "error" and link._server is None


def test_wrong_reused_and_expired_codes(link, client, fake_bus, clock):
    code = fake_bus.last(bus.PhonePairing).code
    assert client.post("/pair", json={"code": "ZZZZZZ"}).status_code == 403
    assert client.post("/pair", json={}).status_code == 403
    assert client.post("/pair", content=b"not json").status_code == 403
    ok = client.post("/pair", json={"code": code.lower()})    # typed by hand, any case
    assert ok.status_code == 200 and len(ok.json()["token"]) >= 40
    assert client.post("/pair", json={"code": code}).status_code == 403      # used
    link.start_pairing()
    code = fake_bus.last(bus.PhonePairing).code
    clock.advance(phone.CODE_TTL_S + 1)
    assert client.post("/pair", json={"code": code}).status_code == 403      # expired
    assert len(link._tokens) == 1


def test_code_is_void_after_too_many_guesses(link, client, fake_bus):
    code = fake_bus.last(bus.PhonePairing).code
    for _ in range(phone.CODE_TRIES):
        assert client.post("/pair", json={"code": "AAAAAA"}).status_code == 403
    assert client.post("/pair", json={"code": code}).status_code == 403


@pytest.mark.parametrize("method,path", [("GET", "/state"), ("POST", "/text"),
                                         ("POST", "/action"), ("POST", "/upload")])
def test_every_route_needs_the_bearer(link, client, fake_bus, method, path):
    pair(link, client)
    seen = len(fake_bus.events)
    for headers in ({}, {"Authorization": "Bearer nope"}, {"Authorization": "Basic x"},
                    {"Authorization": "Bearer "}):
        res = client.request(method, path, headers=headers, json={"text": "x", "action": "wake"})
        assert res.status_code == 401
    assert len(fake_bus.events) == seen
    assert not (paths.home_root() / "uploads").exists()


def test_only_the_listed_routes_exist(link, client):
    headers = pair(link, client)
    for path in ("/docs", "/openapi.json", "/redoc", "/uploads/x", "/api/action"):
        assert client.get(path, headers=headers).status_code == 404
    page = client.get("/")
    assert page.status_code == 200 and "<title>Alfred</title>" in page.text
    assert "http://" not in page.text and "https://" not in page.text     # no external assets
    assert page.headers["cache-control"] == "no-store"


def test_token_checks_are_constant_time(link, client, monkeypatch):
    calls: list[tuple] = []
    real = phone.hmac.compare_digest
    monkeypatch.setattr(phone.hmac, "compare_digest",
                        lambda a, b: calls.append((a, b)) or real(a, b))
    headers = pair(link, client)
    assert len(calls) == 1                                   # the code
    assert client.get("/state", headers=headers).status_code == 200
    assert client.get("/state", headers={"Authorization": "Bearer wrong"}).status_code == 401
    assert len(calls) == 3


def test_state(link, client, fake_bus, fake_session):
    headers = pair(link, client)
    assert client.get("/state", headers=headers).json() == {
        "state": "idle", "muted": False, "linked": False, "name": "Alfred"}
    fake_bus.publish(bus.StateChanged("speaking"))
    fake_bus.publish(bus.MicMuted(True))
    body = client.get("/state", headers=headers).json()
    assert body["state"] == "speaking" and body["muted"] is True


def test_text_becomes_user_text_from_phone(link, client, fake_bus):
    headers = pair(link, client)
    assert client.post("/text", json={"text": "  lights off  "}, headers=headers).status_code == 200
    assert fake_bus.last(bus.UserText) == bus.UserText("lights off", source="phone")
    assert client.post("/text", json={"text": "   "}, headers=headers).status_code == 400
    big = client.post("/text", content=b"x" * (phone.MAX_BODY + 1), headers=headers)
    assert big.status_code == 400 and len(fake_bus.of(bus.UserText)) == 1


def test_actions_are_a_fixed_whitelist(link, client, fake_bus, fake_session):
    headers = pair(link, client)

    def act(name):
        return client.post("/action", json={"action": name}, headers=headers).status_code
    assert [act(a) for a in ("interrupt", "mute", "unmute")] == [200, 200, 200]
    assert fake_bus.of(bus.Interrupt) == [bus.Interrupt()]
    assert fake_bus.of(bus.SetMuted) == [bus.SetMuted(True), bus.SetMuted(False)]
    assert act("wake") == 200 and not fake_bus.of(bus.ToggleAwake)      # already awake
    fake_session.awake = False
    assert act("wake") == 200 and len(fake_bus.of(bus.ToggleAwake)) == 1
    seen = len(fake_bus.events)
    for bad in ("screenshot", "open_app", "toggle_mute", "", "WAKE"):
        assert act(bad) == 400
    assert client.post("/action", json={"action": "wake", "params": {"tool": "x"}},
                       headers=headers).status_code == 200
    assert len(fake_bus.events) == seen + 1 and not fake_session.actions     # params ignored


def test_upload_lands_under_home_and_is_capped(link, client, fake_bus, monkeypatch):
    headers = pair(link, client)
    monkeypatch.setattr(phone, "MAX_UPLOAD", 10)
    folder = paths.home_root() / "uploads"
    res = client.post("/upload", content=b"0123456789",
                      headers={**headers, "X-Filename": "..%2F..%2Fnotes%20a.txt"})
    assert res.status_code == 200 and res.json()["name"] == "notes a.txt"
    assert (folder / "notes a.txt").read_bytes() == b"0123456789"
    assert fake_bus.last(bus.FileAttached).path == str(folder / "notes a.txt")
    again = client.post("/upload", content=b"abc", headers={**headers, "X-Filename": "notes a.txt"})
    assert again.json()["name"] == "notes a-1.txt"                       # never overwrites

    def chunks():                          # no Content-Length: the cap is counted while reading
        yield b"012345"
        yield b"678901"
    for body in (b"0" * 11, chunks()):
        res = client.post("/upload", content=body, headers={**headers, "X-Filename": "big.bin"})
        assert res.status_code == 413
    assert client.post("/upload", content=b"", headers=headers).status_code == 400
    assert sorted(p.name for p in folder.iterdir()) == ["notes a-1.txt", "notes a.txt"]
    assert len(fake_bus.of(bus.FileAttached)) == 2


def test_safe_name():
    assert phone._safe_name("C%3A%5CUsers%5Cme%5C.env") == "env"
    assert phone._safe_name("") == "upload" and phone._safe_name("..") == "upload"
    assert phone._safe_name("a/b/<img>.png") == "_img_.png"


def test_sockets_need_the_token(link, client, fake_bus):
    from starlette.websockets import WebSocketDisconnect
    headers = pair(link, client)
    token = headers["Authorization"][7:]
    for path in ("/ws/events", "/ws/audio"):
        with client.websocket_connect(path) as ws:
            ws.send_text("wrong")
            with pytest.raises(WebSocketDisconnect) as closed:
                ws.receive_text()
            assert closed.value.code == 4001
    assert not fake_bus.of(bus.PhoneLinked)
    link._history.append({"type": "transcript", "role": "user", "text": "hi", "final": True})
    with client.websocket_connect("/ws/events") as ws:
        ws.send_text(token)
        hello = ws.receive_json()
        assert hello["type"] == "hello" and hello["history"][0]["text"] == "hi"
        assert hello["linked"] is True and fake_bus.last(bus.PhoneLinked).linked is True
    assert fake_bus.last(bus.PhoneLinked).linked is False and not link.is_linked()


def test_phone_microphone_reaches_the_callback(link, client):
    headers = pair(link, client)
    heard: list[bytes] = []
    link.on_mic = heard.append
    with client.websocket_connect("/ws/audio") as ws:
        ws.send_text(headers["Authorization"][7:])
        ws.send_bytes(b"\x01\x00" * 4)
        ws.send_text("ignored")
    assert heard == [b"\x01\x00" * 4]


def test_mirror_and_voice_fan_out(link, fake_bus, services):
    link.start_pairing()
    feed, voice = asyncio.Queue(maxsize=2), asyncio.Queue(maxsize=2)
    services.audio_out.taps[0](b"dropped")                   # nobody listening: no work
    link._events.add(feed)
    link._audio.add(voice)
    fake_bus.publish(bus.Transcript("alfred", "Done.", final=True))
    assert '"text": "Done."' in feed.get_nowait() and link._history[-1]["role"] == "alfred"
    fake_bus.publish(bus.Transcript("user", "par", final=False))
    assert len(link._history) == 1
    for chunk in (b"a", b"b", b"c"):
        services.audio_out.taps[0](chunk)
    assert [voice.get_nowait(), voice.get_nowait()] == [b"b", b"c"]       # oldest dropped
    fake_bus.publish(bus.Interrupt())
    assert voice.get_nowait() == "flush"


def test_stop_revokes_everything(link, client, fake_bus, services):
    headers = pair(link, client)
    server = link._server
    link.stop()
    assert server.should_exit and link._server is None and not link._loop.live()
    assert fake_bus.last(bus.PhoneLinked) == bus.PhoneLinked(False)
    assert services.audio_out.taps == [] and not fake_bus.has_subscribers(bus.Transcript)
    assert client.get("/state", headers=headers).status_code == 401
    link.stop()                                              # twice is harmless
    link.start_pairing()                                     # and it can start again
    assert link.serve_calls == [IP, IP]


def test_idle_timer_stops_the_server(link, client, fake_bus):
    headers = pair(link, client)
    first = link._loop.live()
    assert len(first) == 1
    client.get("/state", headers=headers)                    # activity re-arms the one timer
    assert first[0].cancelled and len(link._loop.live()) == 1
    link._events.add(asyncio.Queue())                        # a connected phone keeps it alive
    link._loop.fire()
    assert link._server is not None and len(link._loop.live()) == 1
    link._events.clear()
    link._loop.fire()
    assert link._server is None and not link._loop.live()
    assert fake_bus.last(bus.PhoneLinked) == bus.PhoneLinked(False)


def test_certificate_is_private_and_outside_the_repo(tmp_paths):
    crt, key = phone._ensure_cert(IP)
    folder = paths.home_root() / "phone_cert"
    assert crt.parent == key.parent == folder and tmp_paths in folder.parents
    if sys.platform != "win32":
        assert key.stat().st_mode & 0o777 == 0o600 and folder.stat().st_mode & 0o777 == 0o700
    ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER).load_cert_chain(crt, key)    # a usable pair
    stamp = key.stat().st_mtime_ns
    assert phone._ensure_cert(IP) == (crt, key) and key.stat().st_mtime_ns == stamp   # reused
