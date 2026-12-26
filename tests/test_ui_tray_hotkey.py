from __future__ import annotations

import os

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

import pytest  # noqa: E402
from PyQt6.QtWidgets import QApplication, QWidget  # noqa: E402

from alfred import config as config_mod  # noqa: E402
from alfred.bus import (ConfigChanged, MicMuted, PttHeld, QuitRequested, SetMuted,  # noqa: E402
                        ShuttingDown, StateChanged, Toast, ToggleAwake)
from alfred.platform import PlatformError  # noqa: E402
from alfred.ui import hotkey, tray  # noqa: E402


class Sheet:
    opened = 0

    def open(self) -> None:
        self.opened += 1


@pytest.fixture
def window(monkeypatch):
    app = QApplication.instance() or QApplication([])
    for module in (tray, hotkey):
        monkeypatch.setattr(module, "qt_post", lambda thunk: thunk())   # handlers run inline
    widget = QWidget()
    yield widget
    widget.deleteLater()
    app.processEvents()


@pytest.fixture
def cfg():
    return config_mod.get_config()


def _texts(t: tray.Tray) -> list[str]:
    return [a.text() for a in t.menu.actions() if not a.isSeparator()]


def test_tray_actions_publish_the_right_events(window, fake_bus, cfg):
    sheet = Sheet()
    t = tray.Tray(fake_bus, cfg, window, sheet)
    assert _texts(t) == ["Show window", "Mute microphone", "Sleep", "Settings", "Quit"]
    t.actions["mute"].trigger()
    assert fake_bus.last(SetMuted) == SetMuted(True)
    fake_bus.publish(MicMuted(True))
    assert t.actions["mute"].text() == "Unmute microphone"
    t.actions["mute"].trigger()
    assert fake_bus.last(SetMuted) == SetMuted(False)
    t.actions["awake"].trigger()
    assert fake_bus.of(ToggleAwake) == [ToggleAwake()]
    fake_bus.publish(StateChanged("sleeping"))
    assert t.actions["awake"].text() == "Wake"
    fake_bus.publish(StateChanged("idle"))
    assert t.actions["awake"].text() == "Sleep"
    t.actions["quit"].trigger()
    assert fake_bus.of(QuitRequested) == [QuitRequested()]


def test_tray_shows_hides_the_window_and_opens_settings(window, fake_bus, cfg):
    sheet = Sheet()
    t = tray.Tray(fake_bus, cfg, window, sheet)
    t.actions["window"].trigger()
    assert window.isVisible() and t.actions["window"].text() == "Hide window"
    t.actions["window"].trigger()
    assert not window.isVisible() and t.actions["window"].text() == "Show window"
    t.actions["settings"].trigger()
    assert sheet.opened == 1 and window.isVisible()     # the sheet lives in the window
    window.hide()
    t.menu.aboutToShow.emit()                           # hidden by the close button meanwhile
    assert t.actions["window"].text() == "Show window"


def test_tray_without_a_settings_sheet_and_after_shutdown(window, fake_bus, cfg):
    t = tray.Tray(fake_bus, cfg, window, None)
    assert not t.actions["settings"].isEnabled()
    t.open_settings()                                   # must not raise
    fake_bus.publish(ShuttingDown())
    assert not t.icon.isVisible()
    fake_bus.publish(MicMuted(True))                    # unsubscribed: text stays
    assert t.actions["mute"].text() == "Mute microphone"


def test_tray_icon_falls_back_to_the_default(window, cfg, tmp_paths):
    assert tray.app_icon(cfg).isNull()                  # nothing shipped in the temp code root
    icons = tmp_paths / "code" / "Icons"
    icons.mkdir()
    (icons / "baticon_Default.png").write_bytes(b"x")
    assert not tray.app_icon(cfg).isNull()


def test_global_hotkey_toggles_awake_on_press_only(window, fake_bus, fake_platform, cfg):
    cfg.set("global_hotkey", "ctrl+alt+a")
    hotkey.Hotkeys(fake_bus, cfg, fake_platform, window)
    combo, fn = fake_platform.called("register_hotkey")[0]
    assert combo == "ctrl+alt+a"
    fn(True)
    fn(False)
    assert fake_bus.of(ToggleAwake) == [ToggleAwake()] and fake_bus.of(PttHeld) == []


def test_global_hotkey_is_push_to_talk_when_enabled(window, fake_bus, fake_platform, cfg):
    cfg.update({"global_hotkey": "f9", "push_to_talk_enabled": True})
    hotkey.Hotkeys(fake_bus, cfg, fake_platform, window)
    fn = fake_platform.called("register_hotkey")[0][1]
    fn(True)
    fn(False)
    assert fake_bus.of(PttHeld) == [PttHeld(True), PttHeld(False)]
    assert fake_bus.of(ToggleAwake) == []


def test_hotkey_reregisters_on_config_change_and_unregisters_on_shutdown(
        window, fake_bus, fake_platform, cfg):
    gone: list[str] = []
    fake_platform.answers["register_hotkey"] = lambda: gone.append("x")
    cfg.set("global_hotkey", "f9")
    hk = hotkey.Hotkeys(fake_bus, cfg, fake_platform, window)
    fake_bus.publish(ConfigChanged(frozenset({"voice_name"})))
    assert len(fake_platform.called("register_hotkey")) == 1 and gone == []
    cfg.update({"global_hotkey": "f10", "push_to_talk_enabled": True})
    fake_platform.called("register_hotkey")[0][1](True)             # held while it changes
    fake_bus.publish(ConfigChanged(frozenset({"global_hotkey", "push_to_talk_enabled"})))
    assert gone == ["x"]
    assert [c[0] for c in fake_platform.called("register_hotkey")] == ["f9", "f10"]
    assert fake_bus.of(PttHeld) == [] and hk._chord.isEnabled()     # was toggle mode when pressed
    fake_platform.called("register_hotkey")[1][1](True)
    fake_bus.publish(ShuttingDown())
    assert gone == ["x", "x"]
    assert fake_bus.of(PttHeld) == [PttHeld(True), PttHeld(False)]  # released, not left open
    fake_bus.publish(ConfigChanged(frozenset({"global_hotkey"})))
    assert len(fake_platform.called("register_hotkey")) == 2        # unsubscribed


def test_unsupported_global_hotkey_is_a_toast_not_a_crash(window, fake_bus, fake_platform, cfg):
    fake_platform.answers["register_hotkey"] = PlatformError("no hotkeys here")
    cfg.set("global_hotkey", "f9")
    hotkey.Hotkeys(fake_bus, cfg, fake_platform, window)
    assert "f9" in fake_bus.last(Toast).text and fake_bus.last(Toast).level == "warn"


def test_window_chord_latches_for_420_ms(window, fake_bus, fake_platform, cfg, clock):
    cfg.set("push_to_talk_enabled", True)
    hk = hotkey.Hotkeys(fake_bus, cfg, fake_platform, window, clock=clock)
    assert hk._chord.isEnabled() and hotkey.LATCH_S == 0.42
    hk.chord_pressed()
    assert fake_bus.of(PttHeld) == [PttHeld(True)] and hk._timer.isActive()
    clock.advance(0.3)
    hk.chord_pressed()                                  # auto-repeat: no second event
    clock.advance(0.3)
    hk.check_latch()                                    # 0.6 s after the first press, still held
    assert fake_bus.of(PttHeld) == [PttHeld(True)] and hk._timer.isActive()
    clock.advance(0.13)
    hk.check_latch()                                    # 0.43 s after the last repeat
    assert fake_bus.of(PttHeld) == [PttHeld(True), PttHeld(False)]
    hk.check_latch()                                    # a stray timer shot does nothing
    hk.chord_pressed()
    assert fake_bus.of(PttHeld)[-1] == PttHeld(True)
    hk.close()
    assert fake_bus.of(PttHeld)[-1] == PttHeld(False) and not hk._timer.isActive()


def test_window_chord_is_off_without_push_to_talk(window, fake_bus, fake_platform, cfg):
    hk = hotkey.Hotkeys(fake_bus, cfg, fake_platform, window)
    assert not hk._chord.isEnabled()
    hk.chord_pressed()
    assert fake_bus.of(PttHeld) == []
    assert fake_platform.called("register_hotkey") == [("", hk._on_global)]   # "" is a no-op
