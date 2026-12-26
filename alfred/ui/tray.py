"""The tray icon: show or hide the window, mute, sleep or wake, settings, quit."""
from __future__ import annotations

import sys
from typing import Any

from PyQt6.QtCore import QObject
from PyQt6.QtGui import QAction, QIcon
from PyQt6.QtWidgets import QMenu, QSystemTrayIcon

from alfred import log, paths
from alfred.bus import (MicMuted, QuitRequested, SetMuted, ShuttingDown, StateChanged,
                        ToggleAwake)
from alfred.ui.app import qt_post

_log = log.get("ui.tray")


def app_icon(config: Any) -> QIcon:
    """The icon the user picked (config app_icon, a file in Icons/), else the default."""
    for path in (paths.icon(str(config.get("app_icon", "") or "-")),
                 paths.icon("baticon_Default.png"), paths.emblem_file()):
        if path.is_file():
            return QIcon(str(path))
    return QIcon()


class Tray(QObject):
    """Publishes SetMuted, ToggleAwake and QuitRequested; mirrors MicMuted and StateChanged
    in the menu text. No timers: the menu is brought up to date when it opens."""

    def __init__(self, bus: Any, config: Any, window: Any, settings_sheet: Any) -> None:
        super().__init__(window)
        self._bus, self._window, self._sheet = bus, window, settings_sheet
        self._muted = self._asleep = False
        self.menu = QMenu()
        self.actions: dict[str, QAction] = {}
        for key, slot in (("window", self.toggle_window), ("mute", self._mute),
                          ("awake", lambda: bus.publish(ToggleAwake())),
                          ("settings", self.open_settings),
                          ("quit", lambda: bus.publish(QuitRequested()))):
            if key in ("settings", "quit"):
                self.menu.addSeparator()
            action = self.actions[key] = self.menu.addAction("")
            action.triggered.connect(lambda _checked=False, fn=slot: fn())
        self.actions["settings"].setText("Settings")
        self.actions["quit"].setText("Quit")
        self.actions["settings"].setEnabled(settings_sheet is not None)
        self.menu.aboutToShow.connect(self._retitle)
        self.icon = QSystemTrayIcon(app_icon(config), self)
        self.icon.setToolTip(str(config.assistant_name or "Alfred"))
        self.icon.setContextMenu(self.menu)
        self.icon.activated.connect(self._activated)
        self._unsubs = [bus.subscribe(MicMuted, self._on_muted, post=qt_post),
                        bus.subscribe(StateChanged, self._on_state, post=qt_post),
                        bus.subscribe(ShuttingDown, self._on_down, post=qt_post)]
        self._retitle()
        if QSystemTrayIcon.isSystemTrayAvailable():
            self.icon.show()

    def _retitle(self) -> None:
        self.actions["window"].setText("Hide window" if self._window.isVisible()
                                       else "Show window")
        self.actions["mute"].setText("Unmute microphone" if self._muted else "Mute microphone")
        self.actions["awake"].setText("Wake" if self._asleep else "Sleep")

    def toggle_window(self) -> None:
        if self._window.isVisible():
            self._window.hide()
        else:
            self._show_window()
        self._retitle()

    def _show_window(self) -> None:
        self._window.showNormal()
        self._window.raise_()
        self._window.activateWindow()

    def open_settings(self) -> None:
        self._show_window()
        if self._sheet is not None:
            self._sheet.open()

    def _mute(self) -> None:
        self._bus.publish(SetMuted(not self._muted))

    def _activated(self, reason: QSystemTrayIcon.ActivationReason) -> None:
        # On macOS a click already opens the menu; elsewhere it toggles the window.
        if reason == QSystemTrayIcon.ActivationReason.Trigger and sys.platform != "darwin":
            self.toggle_window()

    def _on_muted(self, e: MicMuted) -> None:
        self._muted = e.muted
        self._retitle()

    def _on_state(self, e: StateChanged) -> None:
        self._asleep = e.state == "sleeping"
        self._retitle()

    def _on_down(self, _e: ShuttingDown) -> None:
        for unsubscribe in self._unsubs:
            unsubscribe()
        self._unsubs = []
        self.icon.hide()        # a tray icon left behind outlives the process on Windows
