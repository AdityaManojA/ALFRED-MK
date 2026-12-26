from __future__ import annotations

import importlib
import json
import os
import sys
import types

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

import pytest  # noqa: E402
from PyQt6.QtCore import QRect  # noqa: E402
from PyQt6.QtWidgets import QApplication, QWidget  # noqa: E402

from alfred import paths  # noqa: E402
from alfred.bus import (MusicCommand, MusicState, Toast, VideoCommand,  # noqa: E402
                        VideoRequested, VideoState)
from alfred.platform import PlatformError  # noqa: E402

_stubbed: list[str] = []


def _need(name: str, **attrs) -> None:
    """Other packages own alfred.ui.app and alfred.ui.panels; stand in while they are absent."""
    try:
        importlib.import_module(name)
    except Exception:
        mod = types.ModuleType(name)
        vars(mod).update(attrs)
        sys.modules[name] = mod
        _stubbed.append(name)


class _Overlay(QWidget):
    def __init__(self, bus, config, parent) -> None:
        super().__init__(parent)

    def place(self, host_rect) -> None: ...

    def wants_escape(self) -> bool:
        return self.isVisible()

    def on_escape(self) -> None:
        self.hide()


_need("alfred.ui.app", qt_post=lambda thunk: thunk())
_need("alfred.ui.panels", Overlay=_Overlay)
from alfred.ui import media  # noqa: E402

for _name in _stubbed:          # leave no stand-in behind for the owners' own tests
    sys.modules.pop(_name, None)


class StubPlayer:
    made: list["StubPlayer"] = []

    def __init__(self, parent, on_state, on_position=None, video=False) -> None:
        self.on_state, self.on_position, self.video = on_state, on_position, video
        self.calls: list[tuple] = []
        self.surface = None
        self.pos, self.dur = 0.0, 100.0
        StubPlayer.made.append(self)

    def __getattr__(self, name):
        def record(*args):
            self.calls.append((name, *args))
            if name == "seek":
                self.pos = args[0]
        return record

    def position(self) -> float:
        return self.pos

    def duration(self) -> float:
        return self.dur


def _no_multimedia(*args, **kw):
    raise ImportError("No module named 'PyQt6.QtMultimedia'")


@pytest.fixture
def host(monkeypatch):
    app = QApplication.instance() or QApplication([])
    monkeypatch.setattr(media, "qt_post", lambda thunk: thunk())   # handlers run inline
    StubPlayer.made = []
    widget = QWidget()
    widget.resize(1120, 720)
    yield widget
    widget.deleteLater()
    app.processEvents()


def test_video_view_plays_reports_and_releases(host, fake_bus):
    view = media.VideoView(fake_bus, None, host, player_factory=StubPlayer)
    assert StubPlayer.made == [] and view.isHidden() and not view.wants_escape()
    fake_bus.publish(VideoCommand("pause"))                        # nothing loaded: ignored
    assert StubPlayer.made == []

    fake_bus.publish(VideoRequested("https://cdn.example/k.mp4", "Keynote", 30.0))
    player = StubPlayer.made[0]
    assert player.video and player.calls == [
        ("load", "https://cdn.example/k.mp4"), ("set_volume", 75), ("play",)]
    assert not view.isHidden() and view.wants_escape()
    assert fake_bus.last(VideoState) == VideoState("loading", "Keynote", 0.0, 100.0)

    player.on_state("playing")                                     # start_s applied once
    assert ("seek", 30.0) in player.calls
    assert fake_bus.last(VideoState) == VideoState("playing", "Keynote", 30.0, 100.0)
    count = len(fake_bus.of(VideoState))
    player.on_state("playing")
    player.on_position(31.0)                                       # ticks publish nothing
    assert len(fake_bus.of(VideoState)) == count
    assert view._time.text() == "0:31 / 1:40" and view._slider.value() == 31

    fake_bus.publish(VideoCommand("pause"))
    player.on_state("paused")
    assert fake_bus.last(VideoState).state == "paused" and view._toggle.text() == "Play"
    fake_bus.publish(VideoCommand("seek", 500.0))                  # clamped before the end
    assert player.calls[-1] == ("seek", 99.5)
    assert fake_bus.last(VideoState).position_s == 99.5
    fake_bus.publish(VideoCommand("seek_rel", -9.5))
    assert player.calls[-1] == ("seek", 90.0)
    fake_bus.publish(VideoCommand("volume", 140.0))
    assert player.calls[-1] == ("set_volume", 100)
    fake_bus.publish(VideoCommand("resume"))
    assert player.calls[-1] == ("play",)
    player.on_state("ended")
    assert fake_bus.last(VideoState) == VideoState("stopped", "Keynote", 90.0, 100.0)

    view.on_escape()
    assert player.calls[-1] == ("release",) and view.isHidden()
    assert fake_bus.last(VideoState) == VideoState("stopped")
    player.on_state("playing")                                     # a late signal is ignored
    assert fake_bus.last(VideoState) == VideoState("stopped")

    fake_bus.publish(VideoRequested("https://cdn.example/2.mp4", "Second"))
    assert len(StubPlayer.made) == 2                               # a fresh player per session
    StubPlayer.made[1].on_state("error")
    assert fake_bus.last(Toast).level == "error" and view.isHidden()
    assert fake_bus.last(VideoState) == VideoState("error")


def test_video_view_place_stays_inside_the_host(host, fake_bus):
    view = media.VideoView(fake_bus, None, host, player_factory=StubPlayer)
    view.place(QRect(0, 0, 1120, 720))
    assert QRect(0, 0, 1120, 720).contains(view.geometry())
    off = view.geometry().center() - QRect(0, 0, 1120, 720).center()
    assert off.manhattanLength() <= 2


def test_video_view_without_multimedia_opens_the_browser(host, fake_bus, fake_platform):
    view = media.VideoView(fake_bus, None, host, player_factory=_no_multimedia,
                           platform=fake_platform)
    fake_bus.publish(VideoRequested("https://cdn.example/k.mp4", "Keynote"))
    assert fake_platform.called("open_url") == [("https://cdn.example/k.mp4",)]
    assert "opened it in the browser" in fake_bus.last(Toast).text
    assert view.isHidden() and fake_bus.last(VideoState) == VideoState("stopped")
    fake_platform.answers["open_url"] = PlatformError()
    fake_bus.publish(VideoRequested("https://cdn.example/k.mp4", "Keynote"))
    assert fake_bus.last(Toast).level == "error"


def _playlist(tmp_paths, **extra) -> tuple[str, str]:
    a, b = tmp_paths / "user" / "One.mp3", tmp_paths / "user" / "Two.mp3"
    a.write_bytes(b"x")
    b.write_bytes(b"x")
    data = {"current_track": str(b), "tracks": [str(a), "E:\\gone\\Lost.mp3", str(b)],
            "base_volume": 0.4, **extra}
    paths.playlist_file().parent.mkdir(parents=True, exist_ok=True)
    paths.playlist_file().write_text(json.dumps(data), encoding="utf-8-sig")   # with a BOM
    return str(a), str(b)


def test_music_player_follows_commands_and_round_trips_the_playlist(host, fake_bus, tmp_paths):
    a, b = _playlist(tmp_paths, note="keep me")
    before = paths.playlist_file().read_bytes()
    music = media.MusicPlayer(fake_bus, None, host, player_factory=StubPlayer)
    assert StubPlayer.made == [] and music._data is None           # nothing read or created
    fake_bus.publish(MusicCommand("pause"))                        # nothing playing
    assert StubPlayer.made == [] and paths.playlist_file().read_bytes() == before
    assert fake_bus.last(MusicState) == MusicState(False, "", 40)

    fake_bus.publish(MusicCommand("play"))
    player = StubPlayer.made[0]
    assert not player.video
    assert player.calls == [("load", b), ("set_volume", 40), ("play",)]   # the saved track
    player.on_state("playing")
    assert fake_bus.last(MusicState) == MusicState(True, "Two", 40)
    fake_bus.publish(MusicCommand("toggle"))
    assert player.calls[-1] == ("pause",)
    player.on_state("paused")
    assert fake_bus.last(MusicState) == MusicState(False, "Two", 40)
    fake_bus.publish(MusicCommand("toggle"))
    assert player.calls[-1] == ("play",)
    player.on_state("playing")

    fake_bus.publish(MusicCommand("next"))                         # wraps past the missing file
    assert ("load", a) in player.calls
    assert fake_bus.last(MusicState) == MusicState(True, "One", 40)
    fake_bus.publish(MusicCommand("prev"))
    assert player.calls[-3] == ("load", b)
    player.on_state("ended")                                       # end of track: the next one
    assert player.calls[-3] == ("load", a)
    fake_bus.publish(MusicCommand("volume", 25.0))
    assert player.calls[-1] == ("set_volume", 25)

    saved = json.loads(paths.playlist_file().read_text(encoding="utf-8-sig"))
    assert saved == {"current_track": a, "tracks": [a, "E:\\gone\\Lost.mp3", b],
                     "base_volume": 0.25, "note": "keep me"}
    assert not list(paths.playlist_file().parent.glob("*.tmp*"))

    fake_bus.publish(MusicCommand("stop"))
    assert player.calls[-1] == ("release",)
    assert fake_bus.last(MusicState) == MusicState(False, "", 25)
    fake_bus.publish(MusicCommand("play"))
    assert len(StubPlayer.made) == 2


def test_music_player_with_nothing_to_play(host, fake_bus, fake_platform):
    music = media.MusicPlayer(fake_bus, None, host, player_factory=StubPlayer)
    fake_bus.publish(MusicCommand("play"))                         # no playlist file at all
    assert StubPlayer.made == [] and "no music files" in fake_bus.last(Toast).text
    assert fake_bus.last(MusicState) == MusicState(False, "", 10)
    assert not paths.playlist_file().exists()
    assert music._player is None


def test_music_player_without_multimedia(host, fake_bus, tmp_paths):
    _playlist(tmp_paths)
    media.MusicPlayer(fake_bus, None, host, player_factory=_no_multimedia)
    fake_bus.publish(MusicCommand("play"))
    assert "not available" in fake_bus.last(Toast).text
    assert fake_bus.last(MusicState) == MusicState(False, "", 40)


def test_module_does_not_load_multimedia():
    assert "PyQt6.QtMultimedia" not in sys.modules
