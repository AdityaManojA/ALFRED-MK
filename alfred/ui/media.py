"""Video overlay and music player. Qt main thread only; QtMultimedia loads on first use."""
from __future__ import annotations

from pathlib import Path
from typing import Any, Callable

from PyQt6.QtCore import QObject, QRect, Qt, QUrl
from PyQt6.QtWidgets import QHBoxLayout, QLabel, QPushButton, QSlider, QVBoxLayout

from alfred import AlfredError, log, paths, store
from alfred.bus import MusicCommand, MusicState, Toast, VideoCommand, VideoRequested, VideoState
from alfred.services.video import clock_text as _clock  # a pure function, no backend
from alfred.ui.app import qt_post
from alfred.ui.panels import Overlay

_log = log.get("ui.media")
_QSS = ("VideoView { background: #101010; border: 1px solid #2c2c2c; border-radius: 8px; }"
        "QPushButton { background: #2a2a2a; color: #d8d8d8; border: none; border-radius: 4px;"
        " padding: 4px 10px; } QPushButton:hover { background: #3a3a3a; }"
        "QLabel { color: #a8a8a8; }")


class _QtPlayer:
    """QMediaPlayer + QAudioOutput (+ QVideoWidget as .surface) behind a few plain calls.
    on_state gets 'loading' | 'playing' | 'paused' | 'ended' | 'error'. Tests pass a stub."""

    def __init__(self, parent: QObject, on_state: Callable[[str], None],
                 on_position: Callable[[float], None] | None = None, video: bool = False) -> None:
        from PyQt6.QtMultimedia import QAudioOutput, QMediaPlayer
        self.surface: Any = None
        self._p = QMediaPlayer(parent)
        self._out = QAudioOutput(parent)
        self._p.setAudioOutput(self._out)
        if video:
            from PyQt6.QtMultimediaWidgets import QVideoWidget
            self.surface = QVideoWidget(parent)
            self._p.setVideoOutput(self.surface)
        play, status = QMediaPlayer.PlaybackState, QMediaPlayer.MediaStatus
        states = {play.PlayingState: "playing", play.PausedState: "paused"}
        statuses = {status.LoadingMedia: "loading", status.EndOfMedia: "ended",
                    status.InvalidMedia: "error"}
        self._p.playbackStateChanged.connect(lambda s: s in states and on_state(states[s]))
        self._p.mediaStatusChanged.connect(lambda s: s in statuses and on_state(statuses[s]))
        self._p.errorOccurred.connect(lambda *_: on_state("error"))
        if on_position is not None:
            self._p.positionChanged.connect(lambda ms: on_position(ms / 1000.0))
        self.play, self.pause = self._p.play, self._p.pause
        self.seek = lambda seconds: self._p.setPosition(int(seconds * 1000))
        self.position = lambda: self._p.position() / 1000.0
        self.duration = lambda: max(0, self._p.duration()) / 1000.0
        self.set_volume = lambda percent: self._out.setVolume(percent / 100.0)

    def load(self, url: str) -> None:
        self._p.setSource(QUrl(url) if "://" in url else QUrl.fromLocalFile(url))

    def release(self) -> None:
        self._p.blockSignals(True)  # the stop below is ours, not a state to report
        self._p.stop()
        self._p.setSource(QUrl())
        for obj in (self.surface, self._p, self._out):
            if obj is not None:
                obj.deleteLater()


class VideoView(Overlay):
    """VideoRequested / VideoCommand -> a player with a grey transport bar -> VideoState."""

    def __init__(self, bus: Any, config: Any, parent: Any, *,
                 player_factory: Callable[..., Any] | None = None, platform: Any = None) -> None:
        super().__init__(bus, config, parent)
        self._bus, self._factory, self._platform = bus, player_factory or _QtPlayer, platform
        self._player: Any = None
        self._box: QVBoxLayout | None = None
        self._title, self._state, self._start_s, self._volume = "", "stopped", 0.0, 75
        self.hide()
        unsubs = [bus.subscribe(VideoRequested, self._on_request, post=qt_post),
                  bus.subscribe(VideoCommand, self._on_command, post=qt_post)]
        self.destroyed.connect(lambda *_: [u() for u in unsubs])

    # ---- Overlay ----
    def place(self, host_rect: QRect) -> None:
        w = max(320, min(host_rect.width() - 80, 960))
        h = max(220, min(host_rect.height() - 80, w * 9 // 16 + 44))
        c = host_rect.center()
        self.setGeometry(c.x() - w // 2, c.y() - h // 2, w, h)

    def wants_escape(self) -> bool:
        return self._player is not None and not self.isHidden()

    def on_escape(self) -> None:
        self._on_command(VideoCommand("stop"))

    # ---- building, on first use only ----
    def _build_bar(self) -> None:
        self.setAttribute(Qt.WidgetAttribute.WA_StyledBackground, True)
        self.setStyleSheet(_QSS)
        self._box = QVBoxLayout(self)
        bar = QHBoxLayout()
        self._toggle = QPushButton("Pause", self)
        self._toggle.clicked.connect(lambda: self._on_command(
            VideoCommand("pause" if self._state == "playing" else "resume")))
        self._slider = QSlider(Qt.Orientation.Horizontal, self)
        self._slider.sliderReleased.connect(
            lambda: self._on_command(VideoCommand("seek", float(self._slider.value()))))
        self._time = QLabel("0:00 / 0:00", self)
        full = QPushButton("Full screen", self)
        full.clicked.connect(lambda: self._on_command(VideoCommand("fullscreen")))
        close = QPushButton("Close", self)
        close.clicked.connect(self.on_escape)
        for w in (self._toggle, self._slider, self._time, full, close):
            bar.addWidget(w, 1 if w is self._slider else 0)
        self._box.addLayout(bar)

    def _ensure_player(self) -> bool:
        if self._player is None:
            try:
                self._player = self._factory(self, self._on_player_state, self._on_position, True)
            except Exception as e:  # QtMultimedia or its backend is missing
                _log.warning("video player unavailable: %s", e)
                return False
            if self._box is None:
                self._build_bar()
            surface = getattr(self._player, "surface", None)
            if surface is not None:
                self._box.insertWidget(0, surface, 1)
                surface.show()
        return True

    # ---- bus ----
    def _on_request(self, e: VideoRequested) -> None:
        if not self._ensure_player():
            self._open_outside(e.url)
            return
        self._title, self._start_s = e.title, e.start_s
        # shortcut: e.headers are not sent; QMediaPlayer takes a bare URL. Sites that need
        # them fail with 'error' and the toast below.
        self._player.load(e.url)
        self._player.set_volume(self._volume)
        self._player.play()
        self.show()
        self.raise_()
        self._set_state("loading")

    def _open_outside(self, url: str) -> None:
        from alfred.platform import get_platform
        text, level = "The in-app player is not available, so I opened it in the browser.", "warn"
        try:
            (self._platform or get_platform()).open_url(url)
        except AlfredError:
            text, level = "The in-app player is not available and no browser opened.", "error"
        self._bus.publish(Toast(text, level))
        self._bus.publish(VideoState("stopped"))

    def _on_command(self, e: VideoCommand) -> None:
        p = self._player
        if p is None:
            return
        if e.action == "pause":
            p.pause()
        elif e.action == "resume":
            p.play()
        elif e.action == "stop":
            self._close("stopped")
        elif e.action in ("seek", "seek_rel"):
            target = e.value + (p.position() if e.action == "seek_rel" else 0.0)
            end = p.duration() - 0.5  # never seek onto the very end: the player would stop
            p.seek(max(0.0, min(target, end) if end > 0 else target))
            self._set_state(self._state, force=True)  # the position moved: tell the service
        elif e.action == "volume":
            self._volume = int(max(0, min(100, e.value)))
            p.set_volume(self._volume)
        elif e.action == "fullscreen":
            surface = getattr(p, "surface", None)
            if surface is not None:
                surface.setFullScreen(not surface.isFullScreen())

    # ---- player callbacks ----
    def _on_player_state(self, state: str) -> None:
        if self._player is None:
            return
        if state == "error":
            self._bus.publish(Toast("That video could not be played.", "error"))
            self._close("error")
            return
        if state == "playing" and self._start_s > 0:
            start, self._start_s = self._start_s, 0.0
            self._player.seek(start)
        self._set_state("stopped" if state == "ended" else state)

    def _on_position(self, seconds: float) -> None:
        if self._player is None:
            return
        total = self._player.duration()
        self._time.setText(f"{_clock(seconds)} / {_clock(total)}")
        if not self._slider.isSliderDown():
            self._slider.setMaximum(int(total))
            self._slider.setValue(int(seconds))

    def _set_state(self, state: str, *, force: bool = False) -> None:
        if state == self._state and not force:
            return
        self._state = state
        self._toggle.setText("Pause" if state in ("playing", "loading") else "Play")
        self._bus.publish(VideoState(state, self._title, self._player.position(),
                                     self._player.duration()))

    def _close(self, state: str) -> None:
        player, self._player = self._player, None
        player.release()
        self.hide()
        self._title, self._state, self._start_s = "", state, 0.0
        self._bus.publish(VideoState(state))


class MusicPlayer(QObject):
    """MusicCommand -> the user's playlist file, looping -> MusicState."""

    def __init__(self, bus: Any, config: Any, parent: QObject | None = None, *,
                 player_factory: Callable[..., Any] | None = None) -> None:
        super().__init__(parent)
        self._bus, self._factory = bus, player_factory or _QtPlayer
        self._player: Any = None
        self._data: dict | None = None  # the playlist file as read; None until first use
        self._tracks: list[str] = []
        self._index, self._volume, self._playing = 0, 10, False
        self._sent: MusicState | None = None
        unsub = bus.subscribe(MusicCommand, self._on_command, post=qt_post)
        self.destroyed.connect(lambda *_: unsub())

    def _load(self) -> None:
        try:
            self._data = store.read_json(paths.playlist_file(), {}, encoding="utf-8-sig")
            self._volume = int(round(max(0.0, min(1.0, float(self._data["base_volume"]))) * 100))
        except (OSError, KeyError, TypeError, ValueError):
            self._data = self._data or {}
        self._tracks = [t for t in self._data.get("tracks") or []
                        if isinstance(t, str) and Path(t).is_file()]
        current = self._data.get("current_track")
        self._index = self._tracks.index(current) if current in self._tracks else 0

    def _save(self) -> None:
        """Only current_track and base_volume change: tracks that are missing today stay."""
        data = dict(self._data or {})
        data.setdefault("tracks", [])
        if self._tracks and self._player is not None:
            data["current_track"] = self._tracks[self._index]
        data.setdefault("current_track", "")
        data["base_volume"] = self._volume / 100.0
        if data != self._data:
            self._data = data
            try:
                store.atomic_write_json(paths.playlist_file(), data)
            except OSError as e:
                _log.warning("playlist not saved: %s", e)

    def _publish(self) -> None:
        track = Path(self._tracks[self._index]).stem if self._tracks and self._player else ""
        state = MusicState(self._playing, track, self._volume)
        if state != self._sent:
            self._sent = state
            self._bus.publish(state)

    def _start(self, step: int = 0) -> None:
        if not self._tracks:
            self._bus.publish(Toast("The playlist has no music files I can find.", "warn"))
            return
        if self._player is None:
            try:
                self._player = self._factory(self, self._on_player_state)
            except Exception as e:  # QtMultimedia or its backend is missing
                _log.warning("music player unavailable: %s", e)
                self._bus.publish(Toast("Music playback is not available here.", "warn"))
                return
        self._index = (self._index + step) % len(self._tracks)
        self._player.load(self._tracks[self._index])
        self._player.set_volume(self._volume)
        self._player.play()
        self._save()

    def _stop(self) -> None:
        player, self._player, self._playing = self._player, None, False
        if player is not None:
            player.release()

    def _on_command(self, e: MusicCommand) -> None:
        if self._data is None:
            self._load()
        a = e.action
        if a == "volume":
            self._volume = int(max(0, min(100, round(e.value))))
            if self._player is not None:
                self._player.set_volume(self._volume)
            self._save()
        elif a == "stop":
            self._stop()
        elif a == "pause" or (a == "toggle" and self._playing):
            if self._player is not None:
                self._player.pause()
        elif a in ("play", "toggle") and self._player is not None:
            self._player.play()
        elif a in ("play", "toggle", "next", "prev"):
            self._start({"next": 1, "prev": -1}.get(a, 0))
        self._publish()

    def _on_player_state(self, state: str) -> None:
        if self._player is None:
            return
        if state == "ended":
            self._start(1)  # one track loops, several rotate
            return
        if state == "error":
            self._bus.publish(Toast("That music file could not be played.", "error"))
            self._stop()
        elif state in ("playing", "paused"):
            self._playing = state == "playing"
        self._publish()
