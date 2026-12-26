"""MediaDucker against the fake platform: saved state, idempotence, stale file."""
from __future__ import annotations

import json
from typing import Any

from alfred import paths
from alfred.audio.duck import MediaDucker


def state() -> Any:
    path = paths.data_file("duck_state.json")
    return json.loads(path.read_text()) if path.exists() else None


def test_nothing_called_when_no_player_is_running(fake_platform: Any) -> None:
    ducker = MediaDucker(fake_platform)
    ducker.duck()
    ducker.restore()
    assert fake_platform.called("set_media_volume") == [] and state() is None
    assert len(fake_platform.called("media_volumes")) == 1      # restore did not even ask


def test_duck_saves_state_before_lowering(fake_platform: Any) -> None:
    fake_platform.answers["media_volumes"] = {"Spotify": 80, "Music": 0}
    seen: list[Any] = []

    class Spy:                                                  # FakePlatform cannot be patched
        media_volumes = staticmethod(fake_platform.media_volumes)

        def set_media_volume(self, app: str, percent: int) -> None:
            seen.append(state())
            fake_platform.set_media_volume(app, percent)

    ducker = MediaDucker(Spy())
    ducker.duck()
    ducker.duck()                                               # idempotent
    assert seen == [{"Spotify": 80, "Music": 0}]                # on disk before the one call
    assert fake_platform.called("set_media_volume") == [("Spotify", 24)]


def test_restore_is_idempotent(fake_platform: Any) -> None:
    fake_platform.answers["media_volumes"] = {"Spotify": 80}
    ducker = MediaDucker(fake_platform)
    ducker.duck()
    ducker.restore()
    ducker.restore()
    assert fake_platform.called("set_media_volume") == [("Spotify", 24), ("Spotify", 80)]
    assert state() is None
    ducker.duck()                                               # and it can duck again
    assert state() == {"Spotify": 80}


def test_stale_state_file_is_restored_at_boot(fake_platform: Any) -> None:
    path = paths.data_file("duck_state.json")
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps({"Spotify": 70, "Music": 55, "junk": "x"}))
    fake_platform.answers["media_volumes"] = {"Spotify": 21}    # Music has been quit
    MediaDucker(fake_platform).restore()
    assert fake_platform.called("set_media_volume") == [("Spotify", 70)]
    assert state() is None


def test_duck_over_a_stale_file_keeps_the_true_original(fake_platform: Any) -> None:
    path = paths.data_file("duck_state.json")
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps({"Spotify": 70}))
    fake_platform.answers["media_volumes"] = {"Spotify": 21}    # still ducked from the crash
    ducker = MediaDucker(fake_platform)
    ducker.duck()
    assert state() == {"Spotify": 70} and fake_platform.called("set_media_volume") == []
    ducker.restore()
    assert fake_platform.called("set_media_volume") == [("Spotify", 70)]


def test_platform_failure_is_swallowed(fake_platform: Any) -> None:
    from alfred.platform import PlatformError
    fake_platform.answers["media_volumes"] = {"Spotify": 80}
    fake_platform.answers["set_media_volume"] = PlatformError()
    ducker = MediaDucker(fake_platform)
    ducker.duck()
    ducker.restore()
    assert state() is None


def test_damaged_state_file_does_not_block_ducking(fake_platform: Any) -> None:
    path = paths.data_file("duck_state.json")
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text('{"Spotify": NaN, "Music": 1e999, "VLC": 40}')
    fake_platform.answers["media_volumes"] = {"Spotify": 80, "VLC": 12}
    ducker = MediaDucker(fake_platform)
    ducker.restore()
    assert fake_platform.called("set_media_volume") == [("VLC", 40)] and state() is None
    ducker.duck()
    assert state() == {"Spotify": 80, "VLC": 12}
