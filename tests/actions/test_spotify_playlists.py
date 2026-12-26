"""Own playlists are matched by name (public search cannot see private ones)."""
from unittest.mock import MagicMock

from actions.spotify_control import SpotifyClient


def test_my_playlist_matches_own_playlists_by_name():
    c = SpotifyClient.__new__(SpotifyClient)
    page = MagicMock(status_code=200)
    page.json.return_value = {"items": [None,
        {"name": "Energize", "uri": "spotify:playlist:e", "owner": {"display_name": "me"}},
        {"name": "Late Night Drive", "uri": "spotify:playlist:d", "owner": {}}], "next": None}
    c._session = MagicMock(get=MagicMock(return_value=page))
    c.has_user_authorization = lambda: True
    c.get_token = lambda: "t"
    c._auth_headers = lambda: {}
    assert c.my_playlist("my energize playlist")["uri"] == "spotify:playlist:e"
    assert c.my_playlist("late nite drive")["uri"] == "spotify:playlist:d"   # close match
    assert c.my_playlist("classical") is None                                # falls back to search


def test_only_commands_that_worked_are_quiet():
    from actions.spotify_control import is_quiet_success
    assert is_quiet_success("Playing National Treasures by Drake on Spotify, sir.")
    assert is_quiet_success("Spotify playback paused, sir.")
    assert not is_quiet_success("No Spotify result found for 'Energize'.")
    assert not is_quiet_success("No controllable Spotify Connect device is available.")
