from __future__ import annotations

import os
import sys
import threading
import types

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

import pytest  # noqa: E402
from PyQt6.QtCore import QTimer  # noqa: E402
from PyQt6.QtWidgets import QApplication, QWidget  # noqa: E402

from alfred import bus as ev  # noqa: E402
from alfred.config import Config  # noqa: E402
from alfred.ui import app as ui_app  # noqa: E402
from alfred.ui import frost, theme  # noqa: E402
from alfred.ui.orb import Orb, globe_radius  # noqa: E402
from alfred.ui.window import (CAPTION_CHARS, FOOTER_HINT, STATUS_WORDS, YOU_CHARS,  # noqa: E402
                              MainWindow, elide)

made: list[str] = []
_app = None


class _Overlay(QWidget):
    def __init__(self, bus, config, parent) -> None:
        super().__init__(parent)
        self.hide()
        self.placed = None
        self.escaped = 0
        self.opened = 0
        made.append(type(self).__name__)

    def place(self, host_rect) -> None:
        self.placed = host_rect

    def wants_escape(self) -> bool:
        return self.isVisibleTo(self.parentWidget())

    def on_escape(self) -> None:
        self.escaped += 1
        self.hide()

    def open(self) -> None:
        self.opened += 1


class _Music:
    def __init__(self, bus, config, parent=None) -> None:
        made.append("MusicPlayer")


def _module(name: str, *classes: str) -> types.ModuleType:
    mod = types.ModuleType(name)
    for cls in classes:
        setattr(mod, cls, type(cls, (_Overlay,), {}))
    return mod


@pytest.fixture
def qapp():
    global _app                 # one application for the whole module, never collected
    _app = QApplication.instance() or QApplication([])
    return _app


@pytest.fixture
def parts(monkeypatch):
    """Stand-ins for the overlay modules other packages own."""
    made.clear()
    media = _module("alfred.ui.media", "VideoView")
    media.MusicPlayer = _Music
    for mod in (_module("alfred.ui.panels", "ToastStrip", "StatusPills", "ContentPanel",
                        "ImageView", "ConfirmBanner"),
                _module("alfred.ui.settings", "SettingsSheet", "SetupPanel"), media):
        monkeypatch.setitem(sys.modules, mod.__name__, mod)


@pytest.fixture
def win(qapp, parts, fake_bus, fake_platform):
    w = MainWindow(fake_bus, Config(), ev.Meter(), fake_platform)
    yield w
    w._quitting = True
    w.close()
    w.deleteLater()
    qapp.processEvents()


def pump() -> None:
    QApplication.instance().processEvents()


def active_timers(widget) -> list[QTimer]:
    return [t for t in widget.findChildren(QTimer) if t.isActive()]


def test_palette_is_the_grayscale_table():
    assert theme.PALETTE == {
        "bg": "#0b0b0b", "panel": "#121212", "panel2": "#181818",
        "panel_bg": "rgba(18, 18, 18, 0.97)", "border": "#232323", "border_a": "#333333",
        "border_b": "#5a5a5a", "pri": "#d6d6d6", "pri_dim": "#8c8c8c", "pri_gho": "#1e1e1e",
        "text": "#e8e8e8", "text_med": "#a6a6a6", "text_dim": "#6e6e6e",
        "text_bright": "#ffffff", "white": "#f5f5f5", "dark": "#030303", "bar_bg": "#161616",
        "acc": "#ffffff", "acc2": "#b3b3b3", "green": "#e6e6e6", "green_d": "#7a7a7a",
        "red": "#bdbdbd", "muted": "#666666", "muted_c": "#bdbdbd"}
    for name in theme.PALETTE:                      # no hue anywhere
        c = theme.color(name)
        assert c.red() == c.green() == c.blue()


def test_theme_helpers(qapp):
    assert [theme.font(s).pointSizeF() for s in (8, 9.5, 11, 14)] == [8.5, 10.0, 10.0, 13.0]
    assert theme.font(10, 600).weight() == 600
    assert theme.color("bg", 0.45).alpha() == 115
    assert theme.color("panel_bg").alphaF() == pytest.approx(0.97, abs=0.01)
    assert theme.rgba("panel2", 0.55) == "rgba(24,24,24,140)"
    assert "QPushButton" in theme.stylesheet() and "QScrollBar" in theme.stylesheet()


def test_window_geometry_and_parts_in_order(win):
    assert (win.width(), win.height()) == (1120, 720)
    assert (win.minimumWidth(), win.minimumHeight()) == (920, 600)
    assert win.overlay_host() is win.centralWidget()
    assert made == ["ToastStrip", "StatusPills", "ContentPanel", "ImageView", "VideoView",
                    "ConfirmBanner", "SettingsSheet", "SetupPanel", "MusicPlayer"]
    assert isinstance(win._orb, Orb)
    assert win._field.placeholderText() == "Ask Alfred"
    assert FOOTER_HINT == "F4 mute  ·  F11 fullscreen  ·  Esc stop"
    assert all(o.placed == win.overlay_host().rect() for o in win._overlays)
    win.open_settings()
    assert win.settings_sheet.opened == 1


def test_no_timer_runs_after_construction(win):
    pump()
    assert win.status_word() == "Connecting"
    assert active_timers(win) == []
    win._bus.publish(ev.StateChanged("idle"))
    pump()
    assert active_timers(win) == []


@pytest.mark.parametrize("state,word", [
    ("offline", "Offline"), ("initialising", "Connecting"), ("idle", "Ready"),
    ("listening", "Listening"), ("thinking", "Thinking"), ("speaking", "Speaking"),
    ("sleeping", "Sleeping"), ("muted", "Muted")])
def test_state_maps_to_status_word(win, state, word):
    win._bus.publish(ev.StateChanged(state))
    pump()
    assert win._status_lbl.text() == word
    assert set(STATUS_WORDS) == set(ev.STATES)


def test_orb_timer_only_while_speaking_or_listening_and_visible(win, qapp):
    orb, bus = win._orb, win._bus
    bus.publish(ev.StateChanged("speaking"))
    pump()
    assert not orb.timer_active()                   # window still hidden
    win.show()
    pump()
    assert orb.timer_active()
    assert win._clock_timer.isActive()              # clock ticks only while visible
    for state, running in (("idle", False), ("listening", True), ("sleeping", False),
                           ("thinking", False), ("speaking", True)):
        bus.publish(ev.StateChanged(state))
        pump()
        assert orb.timer_active() is running, state
    win.hide()
    pump()
    assert active_timers(win) == []


def test_orb_follows_the_meter_and_paints(qapp, fake_bus):
    meter = ev.Meter()
    orb = Orb(fake_bus, Config(), meter)
    orb.resize(400, 300)
    levels = []
    orb.level.connect(lambda level, listening: levels.append((round(level, 2), listening)))
    fake_bus.publish(ev.StateChanged("listening"))
    pump()
    meter.mic = 1.0
    orb._tick()
    orb._tick()
    assert levels[-1][1] is True and levels[-1][0] > 0.6
    for state in ("listening", "sleeping", "muted"):
        orb.state = state
        assert not orb.grab().isNull()              # runs paintEvent without a display
    fake_bus.publish(ev.StateChanged("idle"))
    pump()
    assert levels[-1] == (0.0, False) and not orb.timer_active()
    assert [globe_radius(*s) for s in ((100, 100), (400, 300), (2000, 900))] == [40, 96, 160]
    orb.mouseDoubleClickEvent(None)
    assert isinstance(fake_bus.events[-1], ev.ToggleAwake)
    orb.deleteLater()


def test_send_and_enter_publish_user_text_and_clear(win):
    win._field.setText("  what time is it  ")
    win._send_btn.click()
    assert win._bus.last(ev.UserText) == ev.UserText("what time is it")
    assert win._field.text() == ""
    win._field.setText("second")
    win._field.returnPressed.emit()
    assert win._bus.last(ev.UserText).text == "second" and win._field.text() == ""
    win._field.setText("   ")
    win.send()
    assert len(win._bus.of(ev.UserText)) == 2       # blank input sends nothing


def test_escape_goes_to_top_overlay_else_interrupt(win):
    win.on_escape()
    assert len(win._bus.of(ev.Interrupt)) == 1
    content, confirm = win._overlays[2], win._overlays[5]
    content.show()
    confirm.show()
    win.on_escape()
    assert (confirm.escaped, content.escaped) == (1, 0)     # last created wins
    win.on_escape()
    assert content.escaped == 1
    assert len(win._bus.of(ev.Interrupt)) == 1
    win._stop_btn.click()
    assert len(win._bus.of(ev.Interrupt)) == 2


def test_f4_publishes_set_muted_and_follows_it(win):
    win.toggle_mute()
    assert win._bus.last(ev.SetMuted) == ev.SetMuted(True)
    pump()
    assert win._status_lbl.text() == "Muted" and win._mic_btn.text() == "Muted"
    win._mic_btn.click()
    assert win._bus.last(ev.SetMuted) == ev.SetMuted(False)
    pump()
    assert win._status_lbl.text() == "Connecting" and win._mic_btn.text() == "Mic on"
    win._bus.publish(ev.MicMuted(True))             # hardware mute
    pump()
    assert win._status_lbl.text() == "Muted"


def test_missing_or_broken_overlays_do_not_stop_the_window(qapp, monkeypatch, fake_bus,
                                                          fake_platform):
    monkeypatch.setitem(sys.modules, "alfred.ui.panels", None)       # import fails
    monkeypatch.setitem(sys.modules, "alfred.ui.media", None)

    class Broken(_Overlay):
        def __init__(self, bus, config, parent) -> None:
            raise RuntimeError("boom")
    settings = _module("alfred.ui.settings", "SetupPanel")
    settings.SettingsSheet = Broken
    monkeypatch.setitem(sys.modules, "alfred.ui.settings", settings)
    w = MainWindow(fake_bus, Config(), ev.Meter(), fake_platform)
    assert [type(o).__name__ for o in w._overlays] == ["SetupPanel"]
    assert w.settings_sheet is None
    w.open_settings()                               # nothing to open, no error
    w.on_escape()
    assert isinstance(fake_bus.events[-1], ev.Interrupt)
    w.deleteLater()


def test_captions_are_truncated(win):
    win._bus.publish(ev.Transcript("alfred", "word " * 100))
    win._bus.publish(ev.Transcript("user", "x" * 500, final=True))
    win._bus.publish(ev.Transcript("system", "ignored"))
    pump()
    caption = win._caption_lbl.text()
    assert len(caption) == CAPTION_CHARS == 220 and caption.endswith("…")
    assert win._you_lbl.text() == "You said: " + "x" * (YOU_CHARS - 1) + "…"
    assert elide("short  text", 140) == "short text"
    win._bus.publish(ev.ChatCleared())
    pump()
    assert win._caption_lbl.text() == "Standing by." and win._you_lbl.text() == ""


def test_link_status_and_retry(win):
    win._bus.publish(ev.LinkStatus("offline", "No internet", retry_in_s=8))
    pump()
    assert not win._retry_btn.isHidden()
    assert win._link_lbl.text() == "No internet · retry in 8 s"
    win._retry_btn.click()
    assert isinstance(win._bus.events[-1], ev.RetryRequested)
    win._bus.publish(ev.LinkStatus("online"))
    pump()
    assert win._retry_btn.isHidden() and win._link_lbl.isHidden()


def test_attach_and_config_change(win, tmp_path, monkeypatch):
    f = tmp_path / "notes.txt"
    f.write_text("hi")
    monkeypatch.setattr(win, "_pick_file", lambda: str(f))
    win._attach_btn.click()
    assert win._bus.last(ev.FileAttached).path == str(f) and win.current_file == str(f)
    monkeypatch.setattr(win, "_pick_file", lambda: "")      # dialog cancelled
    win._attach_btn.click()
    assert len(win._bus.of(ev.FileAttached)) == 1
    win._config.set("assistant_name", "Jeeves")
    win._bus.publish(ev.ConfigChanged(frozenset({"assistant_name"})))
    win._bus.publish(ev.AudioStatus("Mic", "Speakers", True))
    pump()
    assert win._field.placeholderText() == "Ask Jeeves" and win._name_lbl.text() == "Jeeves"
    assert win._audio_lbl.text() == "Audio ready"


def test_close_hides_with_a_tray_and_asks_to_quit_without(win):
    win.hide_on_close = True
    win.show()
    win.close()
    assert win.isHidden() and not win._bus.of(ev.QuitRequested)
    win.hide_on_close = False
    win.show()
    win.close()
    assert win.isHidden() and len(win._bus.of(ev.QuitRequested)) == 1
    win._bus.publish(ev.ShuttingDown())
    pump()
    assert win._quitting and win._unsubs == []


def test_qt_post_runs_on_the_main_thread(qapp):
    ran: list[int] = []
    order: list[int] = []
    worker = threading.Thread(target=lambda: ui_app.qt_post(
        lambda: ran.append(threading.get_ident())))
    worker.start()
    worker.join()
    assert ran == []                                # queued, not run on the worker
    ui_app.qt_post(lambda: 1 / 0)                   # a failing thunk does not stop the rest
    ui_app.qt_post(lambda: order.append(1))
    pump()
    assert ran == [threading.main_thread().ident] and order == [1]


def test_qt_post_before_the_application_exists(monkeypatch, qapp):
    monkeypatch.setattr(ui_app, "_poster", None)
    monkeypatch.setattr(ui_app.QApplication, "instance", staticmethod(lambda: None))
    ran: list[int] = []
    ui_app.qt_post(lambda: ran.append(1))           # no app: stays queued, no error
    qapp.processEvents()
    assert ran == [] and ui_app._poster is None
    monkeypatch.undo()
    ui_app.qt_post(lambda: ran.append(2))
    pump()
    assert ran == [1, 2]


def test_frost_tints_and_opaque_fallback(win, fake_platform, monkeypatch):
    from PyQt6.QtCore import Qt
    assert win.testAttribute(Qt.WidgetAttribute.WA_TranslucentBackground)
    assert frost.TINTS == {"alfredCentral": ("bg", 0.45), "alfredHeader": ("bg", 0.25),
                           "alfredFooter": ("bg", 0.25), "alfredPanel": ("panel", 0.40),
                           "alfredInput": ("panel2", 0.55)}
    solid = "QWidget#alfredCentral { background: #0b0b0b; }"
    assert frost.apply(win, fake_platform, True) is False       # offscreen: never goes native
    assert fake_platform.called("frost") == [] and solid in win.styleSheet()

    monkeypatch.setattr(frost, "_native_ok", lambda: True)
    fake_platform.answers["frost"] = True
    assert frost.apply(win, fake_platform, True) is True
    assert "QWidget#alfredCentral { background: rgba(11,11,11,115); }" in win.styleSheet()
    assert "rgba(24,24,24,140)" in win.styleSheet()
    assert frost.apply(win, fake_platform, False) is False      # ui_frosted off: blur removed
    assert fake_platform.called("frost")[-1][1] is False and solid in win.styleSheet()

    fake_platform.answers["frost"] = False                      # platform cannot blur
    assert frost.apply(win, fake_platform, True) is False and solid in win.styleSheet()
    fake_platform.answers["frost"] = RuntimeError("no compositor")
    assert frost.apply(win, fake_platform, True) is False and solid in win.styleSheet()


def test_show_applies_frost_from_config(win, fake_platform, monkeypatch):
    seen: list[bool] = []
    monkeypatch.setattr(frost, "apply", lambda w, p, enabled: seen.append(enabled) or False)
    win.show()
    pump()
    win._config.set("ui_frosted", False)
    win._bus.publish(ev.ConfigChanged(frozenset({"ui_frosted"})))
    pump()
    assert seen == [True, False]


def test_run_ui_survives_a_missing_tray(qapp, parts, fake_bus, fake_platform, monkeypatch,
                                        tmp_paths):
    monkeypatch.setitem(sys.modules, "alfred.ui.tray", None)
    hotkey = types.ModuleType("alfred.ui.hotkey")
    built: list[tuple] = []
    hotkey.Hotkeys = lambda *a: built.append(a)
    monkeypatch.setitem(sys.modules, "alfred.ui.hotkey", hotkey)
    shown: list[MainWindow] = []

    def fake_exec() -> int:
        shown.extend(w for w in qapp.topLevelWidgets() if isinstance(w, MainWindow)
                     and w.isVisible())
        return 3
    monkeypatch.setattr(ui_app.QApplication, "exec", staticmethod(fake_exec))
    assert ui_app.run_ui(fake_bus, Config(), ev.Meter(), fake_platform) == 3
    assert len(built) == 1 and built[0][3] is shown[-1]
    assert shown[-1].hide_on_close is False
    assert isinstance(fake_bus.events[-1], ev.QuitRequested)    # loop ended on its own
    shown[-1].hide()
    shown[-1].deleteLater()
