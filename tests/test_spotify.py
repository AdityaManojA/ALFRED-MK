"""Spotify client, sign-in, and the read-only legacy secrets reader. All tokens are made up."""
from __future__ import annotations

import base64
import hashlib
import io
import json
import logging
from urllib.parse import parse_qs, urlsplit

import pytest
from conftest import FakeResponse

from alfred import AlfredError, config, log, net, paths
from alfred import secrets as vault
from alfred.services import spotify as sp_mod
from alfred.services.spotify import ERRORS, NO_DEVICE, NOT_CONNECTED, Spotify

ACCESS = "made-up-access-token-0001"
REFRESH = "made-up-refresh-token-0001"
TRACK = {"name": "Derezzed", "uri": "spotify:track:t1", "artists": [{"name": "Daft Punk"}]}


class Steps:
    """Answers scripted replies first (one use each, in order), then the plain fake."""
    def __init__(self, fake, *first: tuple[str, FakeResponse]) -> None:
        self.fake, self.first = fake, list(first)

    def request(self, method: str, url: str, **kw):
        for i, (part, reply) in enumerate(self.first):
            if part in url:
                del self.first[i]
                self.fake.calls.append((method.upper(), url, kw))
                return reply
        return self.fake.request(method, url, **kw)


def calls(fake_http, part: str, method: str = "") -> list[tuple]:
    return [c for c in fake_http.calls if part in c[1] and (not method or c[0] == method)]


@pytest.fixture
def cfg():
    c = config.get_config()
    c.update({"spotify_client_id": "made-up-client-id", "spotify_client_secret": "made-up-shh",
              "spotify_refresh_token": REFRESH})
    return c


@pytest.fixture
def client(cfg, fake_http, fake_platform, clock):
    fake_http.on("accounts.spotify.com/api/token",
                 json={"access_token": ACCESS, "expires_in": 3600})
    fake_http.on("/me/player/devices",
                 json={"devices": [{"id": "dev1", "name": "Mac", "is_active": True}]})
    fake_http.on("/me/player/play", status=204)
    return Spotify(cfg, fake_platform, clock=clock, wait=lambda s: None)


# ---- tokens -------------------------------------------------------------------
def test_not_connected_is_a_sentence_and_touches_no_network(fake_http, fake_platform):
    with pytest.raises(AlfredError, match="Connect Spotify in settings"):
        Spotify(config.get_config(), fake_platform).devices()
    assert fake_http.calls == [] and NOT_CONNECTED


def test_token_is_cached_until_it_expires(client, fake_http, clock):
    client.devices()
    client.devices()
    assert len(calls(fake_http, "api/token")) == 1
    form = calls(fake_http, "api/token")[0][2]
    assert form["data"] == {"grant_type": "refresh_token", "refresh_token": REFRESH,
                            "client_id": "made-up-client-id"}
    assert form["headers"]["Authorization"].startswith("Basic ")
    clock.advance(3600)
    client.devices()
    assert len(calls(fake_http, "api/token")) == 2


def test_401_refreshes_the_token_and_retries_once(client, fake_http):
    net.use(Steps(fake_http, ("/me/player/devices", FakeResponse(401))))
    assert client.devices()[0]["id"] == "dev1"
    assert len(calls(fake_http, "/me/player/devices")) == 2
    assert len(calls(fake_http, "api/token")) == 2


def test_persistent_401_gives_the_reconnect_sentence(client, fake_http):
    fake_http.on("/me/player/devices", status=401)
    with pytest.raises(AlfredError) as e:
        client.devices()
    assert str(e.value) == "Spotify authorization expired. Reconnect Spotify in settings."
    assert len(calls(fake_http, "/me/player/devices")) == 2      # one retry, no loop


@pytest.mark.parametrize("status, words", [(403, "Premium is required"),
                                           (404, "could not activate the selected Connect device"),
                                           (429, "rate limiting"), (500, "Spotify answered 500")])
def test_each_status_has_its_sentence(client, fake_http, status, words):
    fake_http.on("/me/player/play", status=status)
    with pytest.raises(AlfredError) as e:
        client.play(uri="spotify:track:t1")
    assert words in str(e.value)
    assert str(e.value) == ERRORS.get(status, "Spotify answered 500.")


def test_refreshed_tokens_are_saved_and_never_logged(client, cfg, fake_http, caplog):
    rotated = "made-up-refresh-token-0002"
    fake_http.on("api/token", json={"access_token": ACCESS, "expires_in": 3600,
                                    "refresh_token": rotated})
    with caplog.at_level(logging.DEBUG):
        client.devices()
    assert cfg.get("spotify_access_token") == ACCESS
    assert cfg.get("spotify_refresh_token") == rotated
    assert ACCESS not in caplog.text and rotated not in caplog.text
    assert "made-up-shh" not in caplog.text
    assert log.redact(f"Bearer {ACCESS} then {rotated}") == "Bearer *** then ***"


def test_refused_refresh_retries_without_the_secret_then_reports(client, fake_http):
    fake_http.on("api/token", status=400, json={"error": "invalid_grant"})
    with pytest.raises(AlfredError, match="authorization expired"):
        client.devices()
    first, second = calls(fake_http, "api/token")
    assert first[2]["headers"] and second[2]["headers"] is None


def test_credentials_fall_back_to_the_legacy_store(fake_http, fake_platform, monkeypatch):
    monkeypatch.setattr(vault, "read", lambda: {"spotify.client_id": "old-id",
                                                "spotify.refresh_token": "old-refresh-token"})
    fake_http.on("api/token", json={"access_token": ACCESS, "expires_in": 3600})
    fake_http.on("/me/player/devices", json={"devices": []})
    client = Spotify(config.get_config(), fake_platform)
    assert client.connected() and client.devices() == []
    form = calls(fake_http, "api/token")[0][2]["data"]
    assert (form["client_id"], form["refresh_token"]) == ("old-id", "old-refresh-token")


# ---- search -------------------------------------------------------------------
def test_search_keeps_spotify_order_and_drops_null_rows(client, fake_http):
    other = {"name": "Other", "uri": "spotify:track:t2", "artists": []}
    fake_http.on("/v1/search", json={"tracks": {"items": [TRACK, None, other]}})
    rows = client.search("  derezzed ", "track")
    assert rows == [{"name": "Derezzed", "artist": "Daft Punk", "uri": "spotify:track:t1",
                     "type": "track"},
                    {"name": "Other", "artist": "", "uri": "spotify:track:t2", "type": "track"}]
    assert calls(fake_http, "/v1/search")[0][2]["params"] == {"q": "derezzed", "type": "track",
                                                              "limit": 5}


def test_by_phrase_retries_with_the_title_alone(client, fake_http):
    class ByTitle:
        def request(self, method, url, **kw):
            if "/v1/search" in url:
                fake_http.calls.append((method, url, kw))
                hit = kw["params"]["q"] == "679"
                return FakeResponse(200, json.dumps({"tracks": {"items": [TRACK] if hit else []}}))
            return fake_http.request(method, url, **kw)
    net.use(ByTitle())
    assert client.search("679 by Sheryl Wu")[0]["uri"] == "spotify:track:t1"
    assert [c[2]["params"]["q"] for c in calls(fake_http, "/v1/search")] == [
        "679 by Sheryl Wu", "679"]


# ---- playlists ----------------------------------------------------------------
def test_own_playlist_is_used_before_public_search(client, fake_http):
    fake_http.on("/me/playlists", json={"items": [
        None, {"name": "Gym Mix", "uri": "spotify:playlist:mine", "owner": {"display_name": "Me"}},
    ], "next": None})
    row = client.play(query="play my gym mix playlist", kind="playlist")
    assert row["uri"] == "spotify:playlist:mine"
    assert not calls(fake_http, "/v1/search")
    put = calls(fake_http, "/me/player/play", "PUT")[0][2]
    assert put["json"] == {"context_uri": "spotify:playlist:mine"}
    assert put["params"] == {"device_id": "dev1"}
    client.my_playlist("gym mix")
    assert len(calls(fake_http, "/me/playlists")) == 1      # the list is cached


def test_playlist_falls_back_to_public_search(client, fake_http):
    fake_http.on("/me/playlists", json={"items": [], "next": None})
    fake_http.on("/v1/search", json={"playlists": {"items": [
        {"name": "Lo-fi Beats", "uri": "spotify:playlist:pub", "owner": {"display_name": "S"}}]}})
    assert client.play(query="lofi beats", kind="playlist")["uri"] == "spotify:playlist:pub"


def test_no_result_is_a_sentence(client, fake_http):
    fake_http.on("/v1/search", json={"tracks": {"items": []}})
    with pytest.raises(AlfredError, match="No Spotify result found for 'zzz'"):
        client.play(query="zzz")
    assert not calls(fake_http, "/me/player/play")


# ---- devices ------------------------------------------------------------------
def devices(*rows: tuple[str, bool, bool]) -> dict:
    return {"devices": [{"id": i, "name": i, "is_active": a, "is_restricted": r}
                        for i, a, r in rows]}


@pytest.mark.parametrize("rows, want", [
    ((("first", False, False), ("live", True, False)), "live"),          # active wins
    ((("locked", True, True), ("first", False, False), ("b", False, False)), "first"),
])
def test_device_choice_active_then_first_unrestricted(client, fake_http, fake_platform, rows,
                                                      want):
    fake_http.on("/me/player/devices", json=devices(*rows))
    assert client.pick_device() == want
    assert client.pick_device("given") == "given"
    assert not fake_platform.called("open_app")


def test_no_device_wakes_the_desktop_app(client, fake_http, fake_platform):
    empty = FakeResponse(200, json.dumps(devices()))
    net.use(Steps(fake_http, ("/me/player/devices", empty), ("/me/player/devices", empty)))
    client.play(uri="spotify:track:t1")
    assert fake_platform.called("open_app") == [("Spotify",)]
    put = calls(fake_http, "/me/player/play", "PUT")[0][2]
    assert put["params"] == {"device_id": "dev1"} and put["json"] == {"uris": ["spotify:track:t1"]}


def test_no_device_at_all_is_a_sentence(client, fake_http, fake_platform):
    fake_http.on("/me/player/devices", json=devices(("locked", True, True)))
    with pytest.raises(AlfredError) as e:
        client.play(uri="spotify:track:t1")
    assert str(e.value) == NO_DEVICE
    assert len(calls(fake_http, "/me/player/devices")) == 11      # one look, ten polls, then stop
    fake_platform.answers["open_app"] = AlfredError("no")
    with pytest.raises(AlfredError, match="No controllable Spotify Connect device"):
        client.pick_device()


# ---- transport ----------------------------------------------------------------
def test_transport_endpoints(client, fake_http):
    for part in ("/me/player/pause", "/me/player/next", "/me/player/previous",
                 "/me/player/queue", "/me/player/volume", "/me/player/shuffle",
                 "/me/player/repeat"):
        fake_http.on(part, status=204)
    for action in ("pause", "resume", "next", "prev"):
        client.transport(action)
    client.queue("spotify:track:t1")
    client.volume(140, "dev9")
    client.shuffle(True)
    client.repeat("track")
    got = [(m, urlsplit(u).path.removeprefix("/v1/me/player/"), kw["params"])
           for m, u, kw in fake_http.calls if "/me/player/" in u]
    assert got == [("PUT", "pause", None), ("PUT", "play", None), ("POST", "next", None),
                   ("POST", "previous", None), ("POST", "queue", {"uri": "spotify:track:t1"}),
                   ("PUT", "volume", {"volume_percent": 100, "device_id": "dev9"}),
                   ("PUT", "shuffle", {"state": "true"}), ("PUT", "repeat", {"state": "track"})]


def test_now_playing(client, fake_http):
    fake_http.on("/v1/me/player", status=204)
    assert client.now_playing() is None
    fake_http.on("/v1/me/player", json={"is_playing": True, "item": TRACK})
    assert client.now_playing() == {"name": "Derezzed", "artist": "Daft Punk",
                                    "uri": "spotify:track:t1", "type": "track", "playing": True}


# ---- sign-in ------------------------------------------------------------------
def test_pkce_challenge_is_the_s256_of_the_verifier():
    verifier, challenge = sp_mod.pkce()
    want = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).rstrip(b"=")
    assert challenge == want.decode() and 43 <= len(verifier) <= 128
    assert sp_mod.pkce()[0] != verifier


def opened(fake_platform) -> dict:
    return {k: v[0] for k, v in parse_qs(urlsplit(fake_platform.called("open_url")[-1][0]).query)
            .items()}


def test_connect_uses_pkce_and_state_and_saves_the_tokens(client, cfg, fake_http, fake_platform):
    fake_http.on("api/token", json={"access_token": "made-up-access-token-0009",
                                    "refresh_token": "made-up-refresh-token-0009",
                                    "expires_in": 3600})
    seen = {}

    def browser(redirect: str, timeout_s: float):
        seen.update(redirect=redirect, timeout=timeout_s)
        return {"code": "made-up-code", "state": opened(fake_platform)["state"]}

    assert client.connect(wait_for=browser) == "Spotify is connected."
    asked = opened(fake_platform)
    assert asked["response_type"] == "code" and asked["code_challenge_method"] == "S256"
    assert asked["redirect_uri"] == seen["redirect"] == "http://127.0.0.1:8888/callback"
    assert seen["timeout"] == 120.0 and "playlist-read-private" in asked["scope"]
    exchange = calls(fake_http, "api/token")[-1][2]
    form = exchange["data"]
    assert form["grant_type"] == "authorization_code" and form["code"] == "made-up-code"
    digest = hashlib.sha256(form["code_verifier"].encode()).digest()
    assert base64.urlsafe_b64encode(digest).rstrip(b"=").decode() == asked["code_challenge"]
    assert exchange["headers"] is None and "made-up-shh" not in str(form)
    assert cfg.get("spotify_refresh_token") == "made-up-refresh-token-0009"
    client.devices()
    assert len(calls(fake_http, "api/token")) == 1      # the new access token is already cached


@pytest.mark.parametrize("answer, words", [
    ({"code": "made-up-code", "state": "forged"}, "security check"),
    ({"code": "made-up-code"}, "security check"),
    (None, "timed out"),
])
def test_connect_rejects_a_bad_state_and_a_timeout(client, cfg, fake_http, answer, words):
    with pytest.raises(AlfredError, match=words):
        client.connect(wait_for=lambda redirect, timeout_s: answer)
    assert not calls(fake_http, "api/token") and cfg.get("spotify_refresh_token") == REFRESH


def test_connect_denied_and_refused(client, cfg, fake_http, fake_platform):
    with pytest.raises(AlfredError, match="cancelled"):
        client.connect(wait_for=lambda r, t: {"error": "access_denied",
                                              "state": opened(fake_platform)["state"]})
    fake_http.on("api/token", status=400, json={"error": "invalid_grant"})
    with pytest.raises(AlfredError, match="did not accept"):
        client.connect(wait_for=lambda r, t: {"code": "x",
                                              "state": opened(fake_platform)["state"]})
    assert cfg.get("spotify_refresh_token") == REFRESH


def test_connect_needs_a_client_id_and_a_local_redirect(cfg, fake_platform):
    cfg.set("spotify_redirect_uri", "https://example.com/callback")
    with pytest.raises(AlfredError, match="must be on this computer"):
        Spotify(cfg, fake_platform).connect(wait_for=lambda r, t: None)
    cfg.remove("spotify_client_id")
    with pytest.raises(AlfredError, match="client ID"):
        Spotify(cfg, fake_platform).connect(wait_for=lambda r, t: None)
    assert not fake_platform.called("open_url")


class _Sock:
    """Enough of a socket for BaseHTTPRequestHandler: no port is opened."""
    def __init__(self, request: bytes) -> None:
        self.rfile, self.wfile = io.BytesIO(request), io.BytesIO()

    def makefile(self, mode: str, *a, **kw):
        return self.rfile if "r" in mode else self.wfile

    def sendall(self, data: bytes) -> None:
        self.wfile.write(data)


class _Server:
    callback_path, result = "/callback", None


def test_callback_handler_takes_only_the_callback_path_and_logs_nothing(capsys):
    handler, server = sp_mod._handler(), _Server()
    stray = _Sock(b"GET /favicon.ico HTTP/1.1\r\nHost: x\r\n\r\n")
    handler(stray, ("127.0.0.1", 1), server)
    assert server.result is None and b"404" in stray.wfile.getvalue()
    hit = _Sock(b"GET /callback?code=made-up-code&state=s1 HTTP/1.1\r\nHost: x\r\n\r\n")
    handler(hit, ("127.0.0.1", 1), server)
    assert server.result == {"code": "made-up-code", "state": "s1"}
    assert b"200" in hit.wfile.getvalue()
    out = capsys.readouterr()
    assert "made-up-code" not in out.err + out.out


# ---- the legacy secrets file ---------------------------------------------------
SEED = hashlib.sha256(b"test machine").digest()


def _raw(value: str) -> str:
    mixed = bytes(b ^ SEED[i % len(SEED)] for i, b in enumerate(value.encode()))
    return "RAW:" + base64.b64encode(mixed).decode()


def test_secrets_reader_parses_the_legacy_file_and_never_writes(monkeypatch):
    from cryptography.fernet import Fernet
    monkeypatch.setattr(vault, "_fingerprint", lambda: SEED)
    monkeypatch.setattr(vault, "_keyring_key", lambda: "")
    derived = base64.urlsafe_b64encode(hashlib.pbkdf2_hmac(
        "sha256", SEED, b"ALFRED_MK_V_SECRETS_SALT_2026", 100_000, 32))
    path = paths.secrets_file()
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("\n".join([
        "# Alfred secrets", "# do not edit", "",
        "gmail.user=" + _raw("someone@example.com"),
        "spotify.client_id='" + Fernet(derived).encrypt(b"made-up-client").decode() + "'",
        "spotify.client_secret=" + Fernet(Fernet.generate_key()).encrypt(b"other key").decode(),
        "spotify.refresh_token = \"" + _raw("made-up-refresh") + "\"",
        "broken line without equals", "empty.value=",
    ]) + "\n", encoding="utf-8")
    before = (path.read_bytes(), path.stat().st_mtime_ns, sorted(path.parent.iterdir()))
    assert vault.read() == {"gmail.user": "someone@example.com",
                            "spotify.client_id": "made-up-client",
                            "spotify.refresh_token": "made-up-refresh"}
    assert vault.get("spotify.client_id") == "made-up-client" and vault.get("nope", "d") == "d"
    assert (path.read_bytes(), path.stat().st_mtime_ns, sorted(path.parent.iterdir())) == before


def test_secrets_reader_prefers_the_keyring_key_and_survives_a_missing_file(monkeypatch):
    from cryptography.fernet import Fernet
    assert vault.read() == {} and not paths.secrets_file().exists()
    key = Fernet.generate_key()
    monkeypatch.setattr(vault, "_fingerprint", lambda: SEED)
    monkeypatch.setattr(vault, "_keyring_key", lambda: key.decode())
    path = paths.secrets_file()
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("spotify.client_id=" + Fernet(key).encrypt(b"from-keyring").decode() + "\n",
                    encoding="utf-8")
    assert vault.read(path) == {"spotify.client_id": "from-keyring"}


def test_fingerprint_matches_the_legacy_formula(monkeypatch, tmp_paths):
    import platform
    import socket
    import sys
    monkeypatch.setattr(sys, "platform", "darwin")
    monkeypatch.setattr(socket, "gethostname", lambda: "host")
    monkeypatch.setattr(platform, "machine", lambda: "arm64")
    monkeypatch.setattr(platform, "node", lambda: "node")
    monkeypatch.setattr(platform, "processor", lambda: "arm")
    home = str(tmp_paths / "user")
    want = hashlib.sha256(f"host|arm64|node|arm|{home}".encode()).digest()
    assert vault._fingerprint() == want
