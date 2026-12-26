from __future__ import annotations

import os
import time

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

import pytest  # noqa: E402
from PyQt6.QtCore import QRect  # noqa: E402
from PyQt6.QtGui import QColor, QImage  # noqa: E402
from PyQt6.QtTest import QTest  # noqa: E402
from PyQt6.QtWidgets import QApplication, QWidget  # noqa: E402

from alfred.bus import (CloseImage, ConfirmAnswered, ConfirmClosed, ConfirmRequested,  # noqa: E402
                        CrashReported, FocusChanged, MusicState, PhoneLinked,
                        RemindersChanged, ShowContent, ShowImage, Toast, WatchChanged)
from alfred.ui import panels  # noqa: E402


@pytest.fixture
def host(monkeypatch):
    """A shown (offscreen) parent, so show and hide events really arrive."""
    app = QApplication.instance() or QApplication([])
    monkeypatch.setattr(panels, "qt_post", lambda thunk: thunk())   # handlers run inline
    widget = QWidget()
    widget.resize(1120, 720)
    widget.show()
    yield widget
    widget.hide()
    widget.deleteLater()
    app.processEvents()


def test_overlay_base_subscribes_on_qt_and_unsubscribes(host, fake_bus, monkeypatch):
    posted, seen = [], []
    monkeypatch.setattr(panels, "qt_post", lambda thunk: (posted.append(1), thunk()))
    base = panels.Overlay(fake_bus, None, host)
    assert base.isHidden() and not base.wants_escape()
    base.subscribe(Toast, seen.append)
    fake_bus.publish(Toast("hello"))
    assert posted == [1] and seen == [Toast("hello")]
    base.show()
    assert base.wants_escape()
    base.on_escape()
    assert base.isHidden()
    for unsub in base._unsubs:             # what the destroyed signal runs
        unsub()
    assert not fake_bus.has_subscribers(Toast)


def test_content_panel_shows_text_and_closes(host, fake_bus):
    panel = panels.ContentPanel(fake_bus, None, host)
    assert panel.isHidden()
    fake_bus.publish(ShowContent("Recipe", "line one\nline two"))
    assert panel.isVisible() and panel.wants_escape()
    assert panel.title.text() == "Recipe" and panel.body.toPlainText() == "line one\nline two"
    assert panel.body.isReadOnly() and host.rect().contains(panel.geometry())
    panel.on_escape()
    assert panel.isHidden() and not panel.wants_escape()
    fake_bus.publish(ShowContent("Again", "x"))
    panel.close_button.click()
    assert panel.isHidden()


@pytest.mark.parametrize("how, accepted", [("yes", True), ("no", False), ("esc", False)])
def test_confirm_banner_answers_with_the_key(host, fake_bus, how, accepted):
    banner = panels.ConfirmBanner(fake_bus, None, host)
    assert banner.isHidden() and not banner.timer.isActive()
    fake_bus.publish(ConfirmRequested("k7", "Shut down the computer", "It all closes.", 90.0))
    assert banner.isVisible() and banner.wants_escape() and banner.timer.isActive()
    assert banner.timer.interval() == 1000
    assert banner.title.text() == "Shut down the computer"
    assert banner.countdown.text() == "Expires in 90 s"
    {"yes": banner.yes.click, "no": banner.no.click, "esc": banner.on_escape}[how]()
    assert fake_bus.of(ConfirmAnswered) == [ConfirmAnswered("k7", accepted)]
    assert banner.isHidden() and not banner.timer.isActive()
    banner.on_escape()                     # nothing pending: no second answer
    assert len(fake_bus.of(ConfirmAnswered)) == 1


def test_confirm_banner_hides_on_expiry_and_ignores_stale_keys(host, fake_bus):
    banner = panels.ConfirmBanner(fake_bus, None, host)
    fake_bus.publish(ConfirmRequested("a", "Delete the notes", "", 2.0))
    fake_bus.publish(ConfirmClosed("other", "no"))
    assert banner.isVisible()
    banner._deadline = time.monotonic() - 1
    banner._tick()                         # reached zero: the timer stops by itself
    assert not banner.timer.isActive() and banner.countdown.text() == "Expiring"
    fake_bus.publish(ConfirmClosed("a", "expired"))
    assert banner.isHidden() and not banner.timer.isActive()
    assert fake_bus.of(ConfirmAnswered) == []


def test_confirm_banner_timer_stops_while_the_window_is_hidden(host, fake_bus):
    banner = panels.ConfirmBanner(fake_bus, None, host)
    fake_bus.publish(ConfirmRequested("a", "Restart", "", 90.0))
    host.hide()
    assert not banner.timer.isActive()
    host.show()
    assert banner.timer.isActive()


def test_toasts_stack_cap_and_dismiss(host, fake_bus, monkeypatch):
    strip = panels.ToastStrip(fake_bus, None, host)
    assert strip.isHidden() and not strip.wants_escape()
    for n in range(4):
        fake_bus.publish(Toast(f"note {n}"))
    fake_bus.publish(Toast("   "))
    assert [i.text() for i in strip.items] == ["note 1", "note 2", "note 3"]
    assert strip.isVisible() and strip.height() > 0
    assert all(i.timer.isSingleShot() and i.timer.isActive() for i in strip.items)
    fake_bus.publish(CrashReported("The camera stopped."))
    assert strip.items[-1].text() == "The camera stopped." and len(strip.items) == 3
    assert strip.items[-1].timer.interval() == panels.TOAST_MS["error"]
    for item in list(strip.items):
        strip.dismiss(item)
    assert strip.items == [] and strip.isHidden()

    monkeypatch.setitem(panels.TOAST_MS, "info", 1)
    fake_bus.publish(Toast("brief"))
    assert strip.isVisible()
    QTest.qWait(30)                        # the single-shot timer removes it
    assert strip.items == [] and strip.isHidden()


def test_fit_size():
    assert panels.fit_size(4000, 2000, 1000, 1000) == (1000, 500)
    assert panels.fit_size(200, 800, 1000, 400) == (100, 400)
    assert panels.fit_size(100, 50, 1000, 1000) == (100, 50)       # never enlarged
    assert panels.fit_size(0, 0, 10, 10) == (0, 0)
    assert panels.short("a  b\nc", 10) == "a b c" and len(panels.short("x" * 50, 10)) == 10


def test_image_view_scales_captions_and_closes(host, fake_bus, tmp_path):
    picture = tmp_path / "wide.png"
    image = QImage(3000, 1500, QImage.Format.Format_RGB32)
    image.fill(QColor("#808080"))
    assert image.save(str(picture))
    view = panels.ImageView(fake_bus, None, host)
    assert view.isHidden()
    fake_bus.publish(ShowImage(str(picture), "A grey field", 1, 3))
    assert view.isVisible() and view.wants_escape()
    assert view.caption.text() == "2 of 3: A grey field"
    shown = view.image.pixmap()
    assert shown.width() == 1120 - 104 and shown.height() == shown.width() // 2
    assert view.pixmap.width() <= 1920 and host.rect().contains(view.geometry())
    view.place(QRect(0, 0, 600, 400))      # the window got smaller
    assert view.image.pixmap().width() == 460
    fake_bus.publish(CloseImage())
    assert view.isHidden() and view.pixmap.isNull()

    fake_bus.publish(ShowImage(str(tmp_path / "missing.png"), "Gone"))
    assert view.isVisible() and view.caption.text() == "I could not open that image."
    view.on_escape()
    assert view.isHidden()


def test_status_pills_hidden_until_something_is_active(host, fake_bus):
    pills = panels.StatusPills(fake_bus, None, host)
    assert pills.isHidden() and not pills.timer.isActive() and not pills.wants_escape()
    for quiet in (RemindersChanged(0), WatchChanged(0), MusicState(False), PhoneLinked(False),
                  FocusChanged(False)):
        fake_bus.publish(quiet)
    assert pills.isHidden() and not pills.timer.isActive()

    fake_bus.publish(RemindersChanged(2, "Call the bank at 5"))
    assert pills.isVisible()
    assert pills.pills["reminders"].text() == "2 reminders: Call the bank at 5"
    fake_bus.publish(WatchChanged(1, "build log"))
    fake_bus.publish(MusicState(True, "Blue in Green", 40))
    fake_bus.publish(PhoneLinked(True))
    assert pills.pills["watch"].text() == "Watching 1: build log"
    assert pills.pills["music"].text() == "Playing: Blue in Green"
    assert pills.pills["phone"].text() == "Phone linked"
    assert not pills.timer.isActive() and pills.width() > 0
    for quiet in (RemindersChanged(0), WatchChanged(0), MusicState(False), PhoneLinked(False)):
        fake_bus.publish(quiet)
    assert pills.isHidden()


def test_focus_pill_counts_minutes_with_a_single_shot_timer(host, fake_bus):
    pills = panels.StatusPills(fake_bus, None, host)
    fake_bus.publish(FocusChanged(True, "Write report", time.time() + 24 * 60 + 30))
    assert pills.isVisible() and pills.pills["focus"].text() == "Write report: 25 min"
    assert pills.timer.isActive() and pills.timer.isSingleShot()
    assert 29_000 < pills.timer.interval() <= 31_000               # to the next minute boundary
    fake_bus.publish(FocusChanged(True, "Write report", time.time() + 600, paused=True))
    assert pills.pills["focus"].text() == "Write report: paused" and not pills.timer.isActive()
    fake_bus.publish(FocusChanged(True, "Write report", time.time() - 5))
    assert pills.pills["focus"].text() == "Write report" and not pills.timer.isActive()
    fake_bus.publish(FocusChanged(False))
    assert pills.isHidden() and not pills.timer.isActive()
