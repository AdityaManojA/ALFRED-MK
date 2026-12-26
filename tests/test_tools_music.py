"""spotify_control, audio_core and the MusicBridge behind audio_core."""
from __future__ import annotations

import threading

import pytest

import alfred.tools.music  # noqa: F401  (registers the tools)
from alfred import AlfredError, config
from alfred.bus import MusicCommand, MusicState
from alfred.services.music import MusicBridge
from alfred.services.spotify import Spotify
from alfred.tools import registry

ROW = {"name": "Derezzed", "artist": "Daft Punk", "uri": "spotify:track:t1", "type": "track"}


class FakeSpotify:
    def __init__(self) -> None:
        self.calls: list[tuple] = []
        self.fail: AlfredError | None = None
        self.rows = [ROW]
        self.now: dict | None = {**ROW, "playing": True}

    def _did(self, *call) -> None:
        self.calls.append(call)
        if self.fail:
            raise self.fail

    def play(self, query="", uri="", kind="track", device_id=""):
        self._did("play", query, uri, kind, device_id)
        return ROW if query else {"name": "", "artist": "", "uri": uri}

    def transport(self, action, device_id=""):
        self._did(action, device_id)

    def queue(self, uri, device_id=""):
        self._did("queue", uri)

    def volume(self, percent, device_id=""):
        self._did("volume", percent)

    def shuffle(self, on, device_id=""):
        self._did("shuffle", on)

    def repeat(self, mode, device_id=""):
        self._did("repeat", mode)

    def search(self, query, kind="track", limit=5):
        self._did("search", query, kind, limit)
        return self.rows

    def devices(self):
        return [{"name": "Mac", "type": "Computer", "is_active": True},
                {"name": "Phone", "type": "Smartphone"}]

    def now_playing(self):
        return self.now

    def connect(self):
        self._did("connect")
        return "Spotify is connected."


@pytest.fixture
def sp(services) -> FakeSpotify:
    services.extra["spotify"] = FakeSpotify()
    return services.extra["spotify"]


@pytest.fixture
def player(fake_bus, services):
    """A bridge with a stand-in for the UI player on the other end of the bus."""
    services.music = MusicBridge(fake_bus)
    state = {"playing": True, "volume": 30}

    def react(cmd: MusicCommand) -> None:
        if cmd.action in ("play", "pause", "stop"):
            state["playing"] = cmd.action == "play"
        elif cmd.action == "toggle":
            state["playing"] = not state["playing"]
        elif cmd.action == "volume":
            state["volume"] = int(cmd.value)
        fake_bus.publish(MusicState(state["playing"], "Score.mp3", state["volume"]))
    fake_bus.subscribe(MusicCommand, react)
    fake_bus.publish(MusicState(True, "Score.mp3", 30))
    return state


# ---- declarations -------------------------------------------------------------
@pytest.mark.parametrize("name", ["spotify_control", "audio_core"])
def test_schema_matches_legacy(assert_matches_legacy, name):
    assert_matches_legacy(name)
    spec = registry.get(name)
    assert spec.scheduling == "WHEN_IDLE" and spec.repeat == 5
    assert len(spec.description) <= 400 and "never opens" not in spec.description


def test_spotify_description_admits_it_may_open_the_app():
    assert "may open the Spotify app" in registry.get("spotify_control").description


# ---- spotify_control ----------------------------------------------------------
@pytest.mark.parametrize("args, call, text", [
    ({"query": "derezzed"}, ("play", "derezzed", "", "track", ""),
     "Playing Derezzed by Daft Punk on Spotify."),
    ({"action": "Play", "uri": "spotify:album:a1", "search_type": "album", "device_id": "d"},
     ("play", "", "spotify:album:a1", "album", "d"), "Playing on Spotify."),
    ({"action": "pause"}, ("pause", ""), "Spotify playback paused."),
    ({"action": "stop"}, ("pause", ""), "Spotify playback paused."),
    ({"action": "unpause"}, ("resume", ""), "Resuming Spotify playback."),
    ({"action": "skip next"}, ("next", ""), "Skipped to the next track."),
    ({"action": "previous"}, ("prev", ""), "Back to the previous track."),
    ({"action": "add_to_queue", "uri": "spotify:track:t9"}, ("queue", "spotify:track:t9"),
     "Added the track to the Spotify queue."),
    ({"action": "set_volume", "volume_percent": 250}, ("volume", 100),
     "Spotify volume set to 100 percent."),
    ({"action": "shuffle", "state": "false"}, ("shuffle", False), "Spotify shuffle off."),
    ({"action": "set_shuffle"}, ("shuffle", True), "Spotify shuffle on."),
    ({"action": "repeat", "state": "Track"}, ("repeat", "track"), "Spotify repeat set to track."),
])
def test_playback_actions_succeed_silently(call_tool, sp, args, call, text):
    assert call_tool("spotify_control", **args) == text
    assert sp.calls[-1] == call
    assert call_tool.result.silent is True and call_tool.result.quiet_s == 15


def test_queue_by_name_searches_first(call_tool, sp):
    assert call_tool("spotify_control", action="queue", query="derezzed") == (
        "Added Derezzed by Daft Punk to the Spotify queue.")
    assert sp.calls == [("search", "derezzed", "track", 1), ("queue", "spotify:track:t1")]
    assert call_tool("spotify_control", action="queue") == "Say which song to add to the queue."


def test_answers_that_must_be_spoken_are_not_silent(call_tool, sp):
    assert call_tool("spotify_control", action="search", query="daft") == (
        "Spotify results for 'daft': 1. Derezzed by Daft Punk.")
    assert not call_tool.result.silent and call_tool.result.quiet_s == 0
    assert call_tool("spotify_control", action="get_devices") == (
        "Spotify devices: Mac (computer, active), Phone (smartphone).")
    assert call_tool("spotify_control", action="now_playing") == (
        "Playing now: Derezzed by Daft Punk.")
    sp.now, sp.rows = None, []
    assert call_tool("spotify_control", action="current_track") == "Nothing is playing on Spotify."
    assert call_tool("spotify_control", action="find", query="zz") == (
        "No Spotify results found for 'zz'.")


def test_a_failure_is_spoken_not_silent(call_tool, sp):
    sp.fail = AlfredError("Spotify rejected playback. Premium is required and the device "
                          "must allow remote control.")
    assert "Premium is required" in call_tool("spotify_control", query="x")
    assert not call_tool.result.silent and call_tool.result.quiet_s == 0


def test_unknown_action_and_missing_service(call_tool, services):
    assert call_tool("spotify_control", action="dance").startswith(
        "Unknown Spotify action 'dance'.")
    assert call_tool("spotify_control", query="x") == "Spotify is not available right now."


def test_close_quits_the_app(call_tool, fake_platform):
    assert call_tool("spotify_control", action="quit") == "Spotify closed."
    assert fake_platform.called("quit_app") == [("Spotify",)]


def test_background_music_requests_are_passed_on(call_tool, sp, player, fake_bus):
    assert call_tool("spotify_control", action="pause", query="the audio core") == (
        "Background music paused.")
    assert call_tool("spotify_control", action="restore_tron") == "Background music resumed."
    assert [c.action for c in fake_bus.of(MusicCommand)] == ["pause", "play"]
    call_tool("spotify_control", action="pause", query="electronic")     # not a "tron" request
    assert sp.calls == [("pause", "")]


def test_connect_runs_off_the_tool_thread_and_reports_later(call_tool, sp, fake_session):
    assert "sign-in page is opening" in call_tool("spotify_control", action="connect")
    for t in threading.enumerate():
        if t.name == "spotify-connect":
            t.join(2)
    assert fake_session.said == [("Spotify is connected.", {"key": "spotify_connect"})]
    sp.fail = AlfredError("The Spotify sign-in timed out.")
    call_tool("spotify_control", action="login")
    for t in threading.enumerate():
        if t.name == "spotify-connect":
            t.join(2)
    assert fake_session.said[-1][0] == "The Spotify sign-in timed out."


def test_play_through_the_real_client_is_silent(call_tool, services, fake_http, fake_platform):
    cfg = config.get_config()
    cfg.update({"spotify_client_id": "made-up-client-id",
                "spotify_refresh_token": "made-up-refresh-token"})
    services.extra["spotify"] = Spotify(cfg, fake_platform)
    fake_http.on("api/token", json={"access_token": "made-up-access-token", "expires_in": 3600})
    fake_http.on("/v1/search", json={"tracks": {"items": [
        {"name": "Derezzed", "uri": "spotify:track:t1", "artists": [{"name": "Daft Punk"}]}]}})
    fake_http.on("/me/player/devices", json={"devices": [{"id": "d1", "is_active": True}]})
    fake_http.on("/me/player/play", status=204)
    assert call_tool("spotify_control", query="derezzed") == (
        "Playing Derezzed by Daft Punk on Spotify.")
    assert call_tool.result.silent and call_tool.result.quiet_s == 15
    fake_http.on("/me/player/play", status=403)
    assert "Premium is required" in call_tool("spotify_control", query="derezzed")
    assert not call_tool.result.silent


# ---- audio_core ---------------------------------------------------------------
@pytest.mark.parametrize("said, sent", [
    ("pause", "pause"), ("stop", "pause"), ("halt", "pause"), ("mute", "pause"),
    ("turn off", "pause"), ("off", "pause"), ("disable", "pause"),
    ("resume", "play"), ("play", "play"), ("start", "play"), ("unpause", "play"),
    ("turn_on", "play"), ("on", "play"), ("enable", "play"),
    ("toggle", "toggle"), ("toggle_play", "toggle"),
    ("next", "next"), ("skip_next", "next"), ("skip", "next"),
    ("prev", "prev"), ("previous", "prev"), ("skip-prev", "prev"),
    ("restore_tron", "play"), ("tron_music", "play"), ("default_score", "play"),
])
def test_audio_core_synonyms_become_music_commands(call_tool, player, fake_bus, said, sent):
    text = call_tool("audio_core", action=said)
    assert fake_bus.of(MusicCommand) == [MusicCommand(sent, 0.0)]
    assert text.startswith(("Background music", "Next", "Previous")) and "sir" not in text.lower()


def test_audio_core_defaults_to_pause_and_sets_volume(call_tool, player, fake_bus):
    assert call_tool("audio_core") == "Background music paused."
    assert call_tool("audio_core", action="set_volume", volume_percent=20) == (
        "Background music volume set to 20 percent.")
    assert call_tool("audio_core", action="volume", volume_percent=900) == (
        "Background music volume set to 100 percent.")
    call_tool("audio_core", action="volume")
    assert fake_bus.of(MusicCommand) == [MusicCommand("pause"), MusicCommand("volume", 20.0),
                                         MusicCommand("volume", 100.0),
                                         MusicCommand("volume", 10.0)]


def test_toggle_really_toggles(call_tool, player):
    assert call_tool("audio_core", action="toggle") == "Background music paused."
    assert player["playing"] is False
    assert call_tool("audio_core", action="toggle") == "Background music resumed."
    assert player["playing"] is True


def test_audio_core_status_and_errors(call_tool, player, services):
    assert call_tool("audio_core", action="what is playing") == (
        "Background music is playing: Score.mp3, at 30 percent volume.")
    assert call_tool("audio_core", action="explode").startswith(
        "Unknown background music action 'explode'.")
    services.music = None
    assert call_tool("audio_core", action="pause") == "Music is not available right now."


# ---- MusicBridge --------------------------------------------------------------
def test_bridge_caches_state_and_carries_the_spotify_client(fake_bus, services):
    bridge = MusicBridge(fake_bus, services=services)
    assert bridge.status() == {"playing": False, "track": "", "volume": 0}
    fake_bus.publish(MusicState(True, "A.mp3", 40))
    assert bridge.status() == {"playing": True, "track": "A.mp3", "volume": 40}
    assert isinstance(bridge.spotify, Spotify) and services.extra["spotify"] is bridge.spotify


def test_bridge_without_a_player_says_so(fake_bus):
    bridge = MusicBridge(fake_bus)
    with pytest.raises(AlfredError, match="not available"):
        bridge.command("pause")
    with pytest.raises(AlfredError, match="Unknown music action"):
        bridge.command("explode")
    assert fake_bus.of(MusicCommand) == []
