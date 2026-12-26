"""Spotify Web API client: search, Connect playback, token refresh, sign-in."""
from __future__ import annotations

import base64
import difflib
import hashlib
import hmac
import re
import secrets
import threading
import time
from typing import Any, Callable
from urllib.parse import parse_qsl, urlencode, urlsplit

from alfred import AlfredError, cache, log, net
from alfred import secrets as vault

API = "https://api.spotify.com/v1"
AUTH_URL = "https://accounts.spotify.com/authorize"
TOKEN_URL = "https://accounts.spotify.com/api/token"
REDIRECT = "http://127.0.0.1:8888/callback"
SCOPES = ("user-modify-playback-state user-read-playback-state user-read-currently-playing "
          "streaming playlist-read-private app-remote-control")
KINDS = ("track", "album", "artist", "playlist")
ERRORS = {
    401: "Spotify authorization expired. Reconnect Spotify in settings.",
    403: "Spotify rejected playback. Premium is required and the device must allow "
         "remote control.",
    404: "Spotify could not activate the selected Connect device. Start playback on it "
         "once, then retry.",
    429: "Spotify is rate limiting playback requests. Wait briefly and retry.",
}
NOT_CONNECTED = "Connect Spotify in settings to authorize playback control."
NO_DEVICE = ("No controllable Spotify Connect device is available. Start Spotify on a phone, "
             "browser, speaker, or computer, then try again.")
_TRANSPORT = {"pause": ("PUT", "pause"), "resume": ("PUT", "play"),
              "next": ("POST", "next"), "prev": ("POST", "previous")}
_log = log.get(__name__)


def pkce() -> tuple[str, str]:
    """(verifier, S256 challenge) as RFC 7636 wants them."""
    verifier = secrets.token_urlsafe(64)
    digest = hashlib.sha256(verifier.encode("ascii")).digest()
    return verifier, base64.urlsafe_b64encode(digest).rstrip(b"=").decode("ascii")


def _local(redirect: str) -> tuple[str, int, str]:
    """(host, port, path) of a redirect URI, which must point at this machine."""
    parts = urlsplit(redirect)
    if parts.scheme != "http" or parts.hostname not in ("127.0.0.1", "localhost"):
        raise AlfredError("The Spotify redirect address must be on this computer, "
                          "for example http://127.0.0.1:8888/callback.")
    return parts.hostname, parts.port or 80, parts.path or "/"


def _handler() -> type:
    from http.server import BaseHTTPRequestHandler

    class Callback(BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            parts = urlsplit(self.path)
            hit = parts.path == self.server.callback_path
            if hit:
                self.server.result = dict(parse_qsl(parts.query))
            body = (b"<html><body>Spotify sign-in received. You can close this tab."
                    b"</body></html>") if hit else b""
            self.send_response(200 if hit else 404)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *args: Any) -> None:
            """Silent: the request line holds the authorization code."""
    return Callback


def listen(redirect: str, timeout_s: float = 120.0) -> dict[str, str] | None:
    """Serve the redirect address until the callback arrives or timeout_s passes.
    Returns the callback's query parameters, or None. The port is closed either way."""
    from http.server import HTTPServer
    host, port, path = _local(redirect)
    try:
        server = HTTPServer((host, port), _handler())
    except OSError:
        raise AlfredError(f"Port {port} is busy, so the Spotify sign-in could not start.") from None
    server.callback_path, server.result = path, None
    deadline = time.monotonic() + timeout_s
    try:
        # a browser may ask for /favicon.ico first: only the callback path ends the wait
        while server.result is None and (left := deadline - time.monotonic()) > 0:
            server.timeout = left
            server.handle_request()
    finally:
        server.server_close()
    return server.result


class Spotify:
    """One client per process. Thread-safe. Every failure is a speakable AlfredError."""

    def __init__(self, config: Any = None, platform: Any = None, *,
                 clock: Callable[[], float] = time.monotonic,
                 wait: Callable[[float], Any] | None = None) -> None:
        self._config_obj, self._platform = config, platform
        self._clock = clock
        self._wait = wait or threading.Event().wait
        self._lock = threading.RLock()
        self._access, self._expires = "", 0.0

    # ---- credentials and tokens -------------------------------------------
    @property
    def _config(self) -> Any:
        if self._config_obj is None:
            from alfred.config import get_config
            self._config_obj = get_config()
        return self._config_obj

    def _creds(self) -> tuple[str, str, str]:
        """(client id, client secret, refresh token): config first, legacy store second."""
        names = ("client_id", "client_secret", "refresh_token")
        found = [str(self._config.get(f"spotify_{n}") or "").strip() for n in names]
        if not all(found):
            old = vault.read()
            found = [v or old.get(f"spotify.{n}", "").strip() for v, n in zip(found, names)]
        return found[0], found[1], found[2]

    def connected(self) -> bool:
        client_id, _, refresh = self._creds()
        return bool(client_id and refresh)

    def _store(self, data: dict) -> str:
        """Keep a token reply: in memory, and in the config so log.redact knows it."""
        self._access = str(data.get("access_token") or "")
        self._expires = self._clock() + float(data.get("expires_in") or 3600)
        saved = {"spotify_access_token": self._access}
        if data.get("refresh_token"):      # PKCE refresh tokens rotate
            saved["spotify_refresh_token"] = str(data["refresh_token"])
        self._config.update(saved)
        return self._access

    def _grant(self, form: dict, secret: str = "") -> net.Response:
        headers = None
        if secret:
            pair = f"{form['client_id']}:{secret}".encode("utf-8")
            headers = {"Authorization": "Basic " + base64.b64encode(pair).decode("ascii")}
        return net.request("POST", TOKEN_URL, data=form, headers=headers, timeout=8)

    def _token(self, force: bool = False) -> str:
        with self._lock:
            if self._access and not force and self._clock() < self._expires - 60:
                return self._access
            client_id, secret, refresh = self._creds()
            if not client_id or not refresh:
                raise AlfredError(NOT_CONNECTED)
            form = {"grant_type": "refresh_token", "refresh_token": refresh,
                    "client_id": client_id}
            reply = self._grant(form, secret)
            if secret and reply.status in (400, 401):
                # a token issued by the PKCE sign-in is refused when the secret is sent
                reply = self._grant(form)
            if reply.status in (400, 401):
                self._access = ""
                raise AlfredError(ERRORS[401])
            if reply.status != 200:
                raise AlfredError(f"Spotify sign-in answered {reply.status}. Try again shortly.")
            log.event(_log, "spotify token refreshed")
            return self._store(reply.json())

    def _call(self, method: str, path: str, *, params: dict | None = None,
              json: Any = None) -> net.Response:
        """One API call; a 401 refreshes the token and retries once."""
        url = path if path.startswith("https://") else f"{API}/{path}"
        reply = None
        for attempt in (0, 1):
            headers = {"Authorization": f"Bearer {self._token(force=attempt == 1)}"}
            reply = net.request(method, url, params=params, json=json, headers=headers,
                                timeout=6)
            if reply.status != 401:
                break
        if reply.status >= 400:
            raise AlfredError(ERRORS.get(reply.status, f"Spotify answered {reply.status}."))
        return reply

    @staticmethod
    def _json(reply: net.Response) -> dict:
        try:
            data = reply.json() if reply.text.strip() else {}
        except ValueError:
            data = {}
        return data if isinstance(data, dict) else {}

    # ---- search -------------------------------------------------------------
    @staticmethod
    def _row(item: dict, kind: str) -> dict:
        artist = ", ".join(a.get("name", "") for a in item.get("artists") or [])
        if kind == "playlist":
            artist = (item.get("owner") or {}).get("display_name") or ""
        return {"name": item.get("name") or "", "artist": artist,
                "uri": item.get("uri") or "", "type": kind}

    def search(self, query: str, kind: str = "track", limit: int = 5) -> list[dict]:
        """Results in Spotify's own relevance order: {"name","artist","uri","type"}."""
        query = " ".join(str(query or "").split())
        kind = kind if kind in KINDS else "track"
        if not query:
            return []

        def find(q: str) -> list[dict]:
            data = self._json(self._call("GET", "search",
                                         params={"q": q, "type": kind, "limit": limit}))
            items = (data.get(f"{kind}s") or {}).get("items") or []
            return [self._row(i, kind) for i in items if i and i.get("uri")]

        rows = find(query)
        head = re.split(r"\s+by\s+", query, maxsplit=1, flags=re.IGNORECASE)[0].strip()
        if not rows and head and head != query:
            rows = find(head)      # speech-to-text hears "679 by 35" for an unknown artist
        return rows

    def my_playlist(self, query: str) -> dict | None:
        """The user's own or followed playlist that best matches, else None. Public
        search cannot see private playlists and ranks strangers' above the user's."""
        want = " ".join(re.sub(r"\b(my|playlist|the)\b", " ", str(query or "").lower()).split())
        if not want:
            return None
        key = cache.key("spotify", what="playlists")
        mine = cache.get(key)
        if mine is None:
            mine, url = [], "me/playlists?limit=50"
            while url and len(mine) < 300:      # "next" is a complete URL
                data = self._json(self._call("GET", url))
                mine += [p for p in data.get("items") or [] if p and p.get("uri")]
                url = data.get("next") or ""
            cache.put(key, mine, 600)
        names = {str(p.get("name") or "").lower().strip(): p for p in mine}
        hit = names.get(want) or next(
            (p for n, p in names.items() if n and (want in n or n in want)), None)
        if hit is None:
            close = difflib.get_close_matches(want, list(names), n=1, cutoff=0.75)
            hit = names[close[0]] if close else None
        return self._row(hit, "playlist") if hit else None

    # ---- devices ------------------------------------------------------------
    def devices(self) -> list[dict]:
        found = self._json(self._call("GET", "me/player/devices")).get("devices") or []
        return [d for d in found if isinstance(d, dict)]

    def pick_device(self, device_id: str = "") -> str:
        """The given device, else the active one, else the first that may be
        controlled, else the desktop app once it has been woken."""
        if device_id:
            return device_id

        def usable() -> str:
            free = [d for d in self.devices() if d.get("id") and not d.get("is_restricted")]
            active = [d for d in free if d.get("is_active")]
            return (active or free or [{}])[0].get("id", "")

        found = usable()
        if not found and self._platform is not None:
            try:
                self._platform.open_app("Spotify")
            except AlfredError:
                raise AlfredError(NO_DEVICE) from None
            for _ in range(10):      # the app needs a few seconds to register as a device
                self._wait(1.0)
                found = usable()
                if found:
                    break
        if not found:
            raise AlfredError(NO_DEVICE)
        return found

    # ---- playback -----------------------------------------------------------
    def play(self, query: str = "", uri: str = "", kind: str = "track",
             device_id: str = "") -> dict:
        """Start a search result or a URI; with neither, resume. Returns what started."""
        chosen = {"name": "", "artist": "", "uri": uri, "type": kind}
        if query and not uri:
            clean = re.sub(r"^(play|start|put on)\s+", "", query.strip(), flags=re.I) or query
            own = self.my_playlist(clean) if kind == "playlist" else None
            rows = [own] if own else self.search(clean, kind)
            if not rows:
                raise AlfredError(f"No Spotify result found for '{query}'.")
            chosen = rows[0]
        target = chosen["uri"]
        body = None
        if target:
            body = {"uris": [target]} if ":track:" in target else {"context_uri": target}
        self._call("PUT", "me/player/play", params={"device_id": self.pick_device(device_id)},
                   json=body)
        return chosen

    def _player(self, method: str, what: str, device_id: str = "", **params: Any) -> None:
        if device_id:
            params["device_id"] = device_id
        self._call(method, f"me/player/{what}", params=params or None)

    def transport(self, action: str, device_id: str = "") -> None:
        """pause | resume | next | prev on the active device."""
        method, what = _TRANSPORT[action]
        self._player(method, what, device_id)

    def queue(self, uri: str, device_id: str = "") -> None:
        self._player("POST", "queue", device_id, uri=uri)

    def volume(self, percent: int, device_id: str = "") -> None:
        self._player("PUT", "volume", device_id, volume_percent=max(0, min(100, int(percent))))

    def shuffle(self, on: bool, device_id: str = "") -> None:
        self._player("PUT", "shuffle", device_id, state="true" if on else "false")

    def repeat(self, mode: str, device_id: str = "") -> None:
        """track | context | off."""
        self._player("PUT", "repeat", device_id, state=mode)

    def now_playing(self) -> dict | None:
        """{"name","artist","uri","playing"}, or None when nothing is loaded."""
        data = self._json(self._call("GET", "me/player"))
        item = data.get("item") or {}
        if not item.get("name"):
            return None
        return {**self._row(item, "track"), "playing": bool(data.get("is_playing"))}

    # ---- sign-in ------------------------------------------------------------
    def connect(self, *, timeout_s: float = 120.0,
                wait_for: Callable[[str, float], dict | None] = listen) -> str:
        """Authorization-code sign-in with PKCE and state in the user's browser.
        Blocks until the browser comes back or timeout_s passes: call it off the UI
        thread. Returns a sentence; raises AlfredError with the reason on failure."""
        client_id = self._creds()[0]
        if not client_id:
            raise AlfredError("Add your Spotify client ID in settings first.")
        if self._platform is None:
            raise AlfredError("I cannot open a browser for the Spotify sign-in.")
        redirect = str(self._config.get("spotify_redirect_uri") or "").strip() or REDIRECT
        _local(redirect)
        verifier, challenge = pkce()
        state = secrets.token_urlsafe(24)
        self._platform.open_url(AUTH_URL + "?" + urlencode({
            "client_id": client_id, "response_type": "code", "redirect_uri": redirect,
            "scope": SCOPES, "state": state, "code_challenge_method": "S256",
            "code_challenge": challenge}))
        answer = wait_for(redirect, timeout_s)
        if answer is None:
            raise AlfredError("The Spotify sign-in timed out.")
        if not hmac.compare_digest(str(answer.get("state") or ""), state):
            raise AlfredError("The Spotify sign-in failed a security check. Try again.")
        if not answer.get("code"):
            raise AlfredError("The Spotify sign-in was cancelled.")
        reply = self._grant({"grant_type": "authorization_code", "code": answer["code"],
                             "redirect_uri": redirect, "client_id": client_id,
                             "code_verifier": verifier})
        data = self._json(reply) if reply.status == 200 else {}
        if not data.get("refresh_token") or not data.get("access_token"):
            raise AlfredError("Spotify did not accept the sign-in.")
        with self._lock:
            self._store(data)
        cache.invalidate("spotify")
        log.event(_log, "spotify connected")
        return "Spotify is connected."
