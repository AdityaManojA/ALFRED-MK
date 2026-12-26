"""Phone link: a small HTTPS page on the LAN, paired by a one-time code.

Nothing here is imported, bound or started until start_pairing() runs. The phone
may send text, four fixed actions, a file and microphone audio; it cannot call
tools or read the file system.
"""
from __future__ import annotations

import asyncio
import hmac
import json
import os
import re
import secrets
import threading
import time
from collections import deque
from pathlib import Path
from typing import Any, Callable
from urllib.parse import unquote

from alfred import bus as events
from alfred import log as logmod
from alfred import paths, store

log = logmod.get(__name__)

PORT = 8765                      # preferred; any free port when it is taken
CODE_TTL_S = 300.0
CODE_TRIES = 5                   # wrong guesses before the code is void
IDLE_S = 1800.0
MAX_UPLOAD = 20 * 1024 * 1024
MAX_BODY = 64 * 1024             # JSON bodies
MAX_TEXT = 4000
CERT_DAYS = 825
ALPHABET = "ABCDEFGHJKMNPQRSTUVWXYZ23456789"    # no O, I, L, 0, 1
_HEADERS = {
    "Cache-Control": "no-store", "X-Content-Type-Options": "nosniff",
    "Referrer-Policy": "no-referrer",
    "Content-Security-Policy": "default-src 'none'; style-src 'unsafe-inline'; "
                               "script-src 'unsafe-inline'; connect-src 'self' wss:",
}


def _lan_ip() -> str:
    """The address of the default route's interface, '' when there is none."""
    import socket
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
        try:
            s.connect(("192.0.2.1", 9))      # picks a route only; UDP connect sends nothing
            return s.getsockname()[0]
        except OSError:
            return ""


def _ensure_cert(ip: str) -> tuple[Path, Path]:
    """A self-signed certificate for this address under ~/.alfred/phone_cert/."""
    folder = paths.home_root() / "phone_cert"
    crt, key = folder / f"{ip}.crt", folder / f"{ip}.key"
    if crt.exists() and key.exists() and time.time() - crt.stat().st_mtime < 700 * 86400:
        return crt, key
    import datetime as dt
    import ipaddress
    from cryptography import x509
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import ec
    from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID

    folder.mkdir(parents=True, exist_ok=True)
    os.chmod(folder, 0o700)                  # closed before the key is written into it
    private = ec.generate_private_key(ec.SECP256R1())
    name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "Alfred phone link")])
    now = dt.datetime.now(dt.timezone.utc)
    cert = (x509.CertificateBuilder().subject_name(name).issuer_name(name)
            .public_key(private.public_key()).serial_number(x509.random_serial_number())
            .not_valid_before(now - dt.timedelta(days=1))
            .not_valid_after(now + dt.timedelta(days=CERT_DAYS))
            .add_extension(x509.SubjectAlternativeName(
                [x509.IPAddress(ipaddress.ip_address(ip))]), critical=False)
            .add_extension(x509.ExtendedKeyUsage([ExtendedKeyUsageOID.SERVER_AUTH]),
                           critical=False)
            .sign(private, hashes.SHA256()))
    store.atomic_write_text(key, private.private_bytes(
        serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8,
        serialization.NoEncryption()).decode("ascii"))
    os.chmod(key, 0o600)
    store.atomic_write_text(crt, cert.public_bytes(serialization.Encoding.PEM).decode("ascii"))
    return crt, key


def _qr(text: str) -> str:
    import qrcode
    out = paths.cache_dir() / "phone_qr.png"
    out.parent.mkdir(parents=True, exist_ok=True)
    qrcode.make(text).save(str(out))
    return str(out)


def _safe_name(raw: str) -> str:
    name = re.sub(r"[^\w. -]", "_", Path(unquote(raw).replace("\\", "/")).name).strip(" .")
    return name[-100:] or "upload"


async def _body(request: Any, cap: int) -> bytes | None:
    """The request body, or None when it is larger than cap."""
    data = b""
    async for chunk in request.stream():
        data += chunk
        if len(data) > cap:
            return None
    return data


class PhoneLink:
    """Implements alfred.api.Phone. Set on_mic (or services.extra['phone_mic']) to a
    callable taking 16 kHz int16 mono PCM to let the phone's microphone in."""

    def __init__(self, config: Any, bus: Any, services: Any, loop: Any) -> None:
        self._config, self._bus, self._services, self._loop = config, bus, services, loop
        self.on_mic: Callable[[bytes], None] | None = None
        self._clock: Callable[[], float] = time.monotonic
        self._lock = threading.Lock()
        self._server: Any = None
        self._task = self._idle = None
        self._code: tuple[str, float] | None = None      # (code, expires at)
        self._fails = 0
        self._tokens: set[str] = set()
        self._events: set[asyncio.Queue] = set()
        self._audio: set[asyncio.Queue] = set()
        self._history: deque[dict] = deque(maxlen=50)
        self._state, self._muted = "", False
        self._undo: list[Callable[[], None]] = []
        self.url = ""
        # The imports, the certificate and the QR are slow: keep them off the loop.
        bus.subscribe(events.PairPhoneRequested,
                      lambda _e: loop.run_in_executor(None, self.start_pairing),
                      post=loop.call_soon_threadsafe)

    # ---- Phone protocol ------------------------------------------------------
    def start_pairing(self) -> None:
        """Start the server if needed and publish a fresh code. Blocks for the first
        import; safe from any thread; never raises."""
        try:
            with self._lock:
                if self._server is None:
                    ip = _lan_ip()
                    if not ip or ip.startswith("127."):
                        self._bus.publish(events.Toast(
                            "I could not find a network address for the phone link.", "warn"))
                        return
                    self._server, port = self._serve(self._build_app(), ip)
                    self.url = f"https://{ip}:{port}/"
                    self._watch()
                    log.info("phone link on %s (allow incoming connections for Python if "
                             "the firewall asks)", self.url)
                code = "".join(secrets.choice(ALPHABET) for _ in range(6))
                self._code, self._fails = (code, self._clock() + CODE_TTL_S), 0
                # The code rides in the fragment, which browsers never send to a server.
                png = _qr(f"{self.url}#{code}")
            self._bus.publish(events.PhonePairing(self.url, code, png))
            self._loop.call_soon_threadsafe(self._touch)
        except Exception as exc:
            if logmod.strict():
                raise
            log.warning("phone link failed to start: %s", type(exc).__name__)
            self._bus.publish(events.Toast("The phone link could not start.", "error"))

    def stop(self) -> None:
        server, self._server = self._server, None
        if server is not None:
            server.should_exit = True        # uvicorn closes its sockets and clients
        self._code = None
        self._tokens.clear()
        for undo in self._undo:
            undo()
        self._undo = []
        try:
            self._loop.call_soon_threadsafe(self._touch)     # server is None: disarms
        except RuntimeError:                 # loop already closed at shutdown
            pass
        self._bus.publish(events.PhoneLinked(False))

    def is_linked(self) -> bool:
        return bool(self._events or self._audio)

    # ---- server --------------------------------------------------------------
    def _serve(self, app: Any, ip: str) -> tuple[Any, int]:
        import socket

        import uvicorn
        crt, key = _ensure_cert(ip)
        sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try:                                 # bound here: uvicorn exits the process on a bind error
            sock.bind((ip, PORT))
        except OSError:
            sock.bind((ip, 0))
        server = uvicorn.Server(uvicorn.Config(
            app, ssl_certfile=str(crt), ssl_keyfile=str(key), log_config=None, access_log=False,
            lifespan="off", ws_max_size=1 << 20, timeout_graceful_shutdown=2,
            server_header=False))

        def launch() -> None:
            self._task = self._loop.create_task(server.serve(sockets=[sock]))
            self._task.add_done_callback(lambda task: self._served(server, task))
        self._loop.call_soon_threadsafe(launch)
        return server, sock.getsockname()[1]

    def _served(self, server: Any, task: Any) -> None:
        if not task.cancelled() and task.exception() is not None:
            log.warning("phone server ended: %s", type(task.exception()).__name__)
        if self._server is server:           # it ended by itself, not through stop()
            self.stop()

    def _watch(self) -> None:
        post = self._loop.call_soon_threadsafe
        self._undo = [self._bus.subscribe(etype, self._mirror, post=post)
                      for etype in (events.Transcript, events.StateChanged, events.MicMuted)]
        self._undo.append(self._bus.subscribe(
            events.Interrupt, lambda _e: self._fan(self._audio, "flush"), post=post))
        out = getattr(self._services, "audio_out", None)
        if out is not None:
            self._undo.append(out.add_tap(self._voice))

    def _touch(self) -> None:
        """Re-arm the one idle timer (loop thread)."""
        if self._idle is not None:
            self._idle.cancel()
        self._idle = self._loop.call_later(IDLE_S, self._idle_out) if self._server else None

    def _idle_out(self) -> None:
        self._idle = None
        if self.is_linked():
            self._touch()
        else:
            self.stop()

    # ---- mirror --------------------------------------------------------------
    def _mirror(self, e: Any) -> None:
        if isinstance(e, events.Transcript):
            msg: dict = {"type": "transcript", "role": e.role, "text": e.text, "final": e.final}
            if e.final:
                self._history.append(msg)
        elif isinstance(e, events.StateChanged):
            self._state = e.state
            msg = {"type": "state", "state": e.state}
        else:
            self._muted = e.muted
            msg = {"type": "muted", "muted": e.muted}
        self._fan(self._events, json.dumps(msg))

    def _voice(self, pcm: bytes) -> None:    # speaker tap: whichever thread calls play()
        if self._audio:
            self._loop.call_soon_threadsafe(self._fan, self._audio, pcm)

    @staticmethod
    def _fan(queues: set[asyncio.Queue], item: Any) -> None:
        for q in list(queues):
            if q.full():
                q.get_nowait()               # a slow phone loses the oldest item
            q.put_nowait(item)

    def _snapshot(self) -> dict:
        session = getattr(self._services, "session", None)
        state = self._state or (session.state() if session is not None else "offline")
        return {"state": state, "muted": self._muted, "linked": self.is_linked(),
                "name": self._config.assistant_name}

    # ---- auth ----------------------------------------------------------------
    def _token_ok(self, token: str) -> bool:
        raw = token.encode("utf-8", "replace")
        return bool(raw) and any([hmac.compare_digest(raw, t.encode()) for t in self._tokens])

    def _redeem(self, code: str) -> str:
        """A new bearer token for the current code, '' for a wrong, used or expired one."""
        current = self._code
        if current is None or self._clock() > current[1]:
            self._code = None
            return ""
        if not hmac.compare_digest(code.encode("utf-8", "replace"), current[0].encode()):
            self._fails += 1
            if self._fails >= CODE_TRIES:
                self._code = None
            return ""
        self._code = None
        token = secrets.token_urlsafe(32)
        self._tokens.add(token)
        return token

    def _act(self, action: str) -> bool:
        """Publish the bus event for one of the four allowed actions; False for anything else."""
        session = getattr(self._services, "session", None)
        if action == "wake" and session is not None and session.is_awake():
            return True                      # ToggleAwake would put it to sleep
        make = {"wake": events.ToggleAwake, "interrupt": events.Interrupt,
                "mute": lambda: events.SetMuted(True),
                "unmute": lambda: events.SetMuted(False)}.get(action)
        if make is not None:
            self._bus.publish(make())
        return make is not None

    # ---- routes --------------------------------------------------------------
    def _build_app(self) -> Any:
        from importlib import resources

        from fastapi import FastAPI
        from fastapi.responses import HTMLResponse, JSONResponse
        from starlette.routing import WebSocketRoute

        page = resources.files("alfred.services").joinpath("phone.html").read_text("utf-8")
        app = FastAPI(docs_url=None, redoc_url=None, openapi_url=None)

        def fail(status: int, text: str) -> Any:
            return JSONResponse({"error": text}, status)

        def authed(fn: Callable) -> Callable:
            async def inner(request: Any) -> Any:
                scheme, _, token = request.headers.get("authorization", "").partition(" ")
                if scheme.lower() != "bearer" or not self._token_ok(token.strip()):
                    return fail(401, "Pair this phone first.")
                self._touch()
                return await fn(request)
            return inner

        async def obj(request: Any) -> dict:
            try:
                data = json.loads(await _body(request, MAX_BODY) or b"{}")
            except ValueError:
                data = None
            return data if isinstance(data, dict) else {}

        async def index(_request: Any) -> Any:
            return HTMLResponse(page, headers=_HEADERS)

        async def pair(request: Any) -> Any:
            token = self._redeem(str((await obj(request)).get("code", "")).strip().upper())
            if not token:
                return fail(403, "That code is wrong or has expired.")
            self._touch()
            return JSONResponse({"token": token})

        async def state(_request: Any) -> Any:
            return JSONResponse(self._snapshot())

        async def text(request: Any) -> Any:
            said = str((await obj(request)).get("text", "")).strip()[:MAX_TEXT]
            if not said:
                return fail(400, "No text.")
            self._bus.publish(events.UserText(said, source="phone"))
            return JSONResponse({"ok": True})

        async def action(request: Any) -> Any:
            if not self._act(str((await obj(request)).get("action", ""))):
                return fail(400, "Unknown action.")
            return JSONResponse({"ok": True})

        async def upload(request: Any) -> Any:
            if int(request.headers.get("content-length") or 0) > MAX_UPLOAD:
                return fail(413, "That file is too large.")
            folder = paths.home_root() / "uploads"
            folder.mkdir(parents=True, exist_ok=True)
            name = _safe_name(request.headers.get("x-filename", ""))
            dest, n = folder / name, 1
            while dest.exists():
                dest, n = folder / f"{Path(name).stem}-{n}{Path(name).suffix}", n + 1
            part, size = dest.with_name(dest.name + ".part"), 0
            try:
                # shortcut: writes on the loop thread, fine at 20 MB; executor if the cap grows
                with open(part, "wb") as f:
                    async for chunk in request.stream():
                        size += len(chunk)
                        if size > MAX_UPLOAD:
                            return fail(413, "That file is too large.")
                        f.write(chunk)
                if not size:
                    return fail(400, "Empty file.")
                os.replace(part, dest)
            finally:
                part.unlink(missing_ok=True)
            self._bus.publish(events.FileAttached(str(dest)))
            return JSONResponse({"ok": True, "name": dest.name})

        async def socket(ws: Any, queues: set, hello: bool) -> None:
            await ws.accept()
            try:                             # browsers cannot set headers: first frame is the token
                ok = self._token_ok(await asyncio.wait_for(ws.receive_text(), 5))
            except Exception:
                ok = False
            if not ok:
                await ws.close(4001)
                return
            q: asyncio.Queue = asyncio.Queue(maxsize=200)
            was_linked = self.is_linked()
            queues.add(q)
            self._touch()
            if not was_linked:
                self._bus.publish(events.PhoneLinked(True))

            async def pump() -> None:
                while True:
                    item = await q.get()
                    await (ws.send_bytes(item) if isinstance(item, bytes) else ws.send_text(item))
            sender = asyncio.ensure_future(pump())
            try:
                if hello:
                    await ws.send_text(json.dumps(
                        {"type": "hello", **self._snapshot(), "history": list(self._history)}))
                while True:
                    msg = await ws.receive()
                    if msg["type"] == "websocket.disconnect":
                        break
                    mic = self.on_mic or self._services.extra.get("phone_mic")
                    if not hello and mic and msg.get("bytes"):
                        mic(msg["bytes"])
            except Exception as exc:
                log.debug("phone socket closed: %s", type(exc).__name__)
            finally:
                sender.cancel()
                queues.discard(q)
                self._touch()
                if not self.is_linked():
                    self._bus.publish(events.PhoneLinked(False))

        app.add_route("/", index, methods=["GET"])
        app.add_route("/pair", pair, methods=["POST"])
        app.add_route("/state", authed(state), methods=["GET"])
        app.add_route("/text", authed(text), methods=["POST"])
        app.add_route("/action", authed(action), methods=["POST"])
        app.add_route("/upload", authed(upload), methods=["POST"])
        app.router.routes += [
            WebSocketRoute("/ws/events", lambda ws: socket(ws, self._events, True)),
            WebSocketRoute("/ws/audio", lambda ws: socket(ws, self._audio, False))]
        return app
