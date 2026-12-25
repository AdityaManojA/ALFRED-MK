"""Panels: Esc closes the top one and answers a confirmation with no; narrow windows keep the centre usable."""
import pytest
from PyQt6.QtWidgets import QApplication


@pytest.fixture(scope="module")          # AlfredUI may only be built once in a process
def win():
    app = QApplication.instance() or QApplication([])
    import ui
    a = ui.AlfredUI("assets/face.png")
    w = a._win
    w.resize(1280, 800)
    w.show()
    app.processEvents()
    yield a, w, app
    w.hide()


def test_esc_closes_a_panel_then_stops_alfred(win):
    a, w, app = win
    stopped = []
    w.on_interrupt = lambda *_: stopped.append(1)
    w._open_directives()
    app.processEvents()
    assert w._scrim.isVisible()
    w._on_escape()
    app.processEvents()
    assert not w._scrim.isVisible() and not w._capabilities_overlay.isVisible() and not stopped
    w._on_escape()
    assert stopped


def test_esc_answers_a_confirmation_with_no(win, monkeypatch):
    a, w, app = win
    answers = []
    monkeypatch.setattr("core.confirm.resolve", answers.append)
    a.show_confirm("Restart?", "Unsaved work is lost.")
    app.processEvents()
    w._on_escape()
    app.processEvents()
    assert answers == [False]


def test_narrow_window_keeps_one_side_panel(win):
    a, w, app = win
    w.resize(900, 640)
    w._left_panel.show()
    w._right_panel.show()
    w._fit_side_panels()
    app.processEvents()
    assert not (w._left_panel.isVisible() and w._right_panel.isVisible())


def test_the_grey_frosted_look_is_the_default(monkeypatch):
    import ui
    monkeypatch.setattr(ui.sys, "platform", "darwin")
    monkeypatch.setattr(ui, "_read_full_config", dict)
    assert ui.DEFAULT_UI_COLOR == "grayscale" and ui._frost_enabled()
    monkeypatch.setattr(ui, "_read_full_config", lambda: {"ui_frosted": False})
    assert not ui._frost_enabled()
