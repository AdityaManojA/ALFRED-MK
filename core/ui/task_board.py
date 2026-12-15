"""Thread-safe-friendly visual control surface for the local task scheduler."""

from __future__ import annotations

from datetime import datetime

from PyQt6.QtCore import QTimer, Qt
from PyQt6.QtWidgets import QFrame, QHBoxLayout, QLabel, QPushButton, QScrollArea, QVBoxLayout, QWidget

from core.ui.themes import ThemeChrome


class TaskBoard(QFrame):
    """Compact HUD board for pending work, reminder acknowledgement, and macro abort."""

    def __init__(self, scheduler, parent: QWidget) -> None:
        """Build the frameless task board with pause and close buttons, a notice label and a scrollable task list.
        Starts a one-second timer that refreshes the board.
        """
        super().__init__(parent)
        self.scheduler = scheduler
        self.setWindowFlags(Qt.WindowType.FramelessWindowHint)
        self.setFixedWidth(500)
        pal = ThemeChrome.get_active().palette
        self.setStyleSheet(
            f"QFrame {{ background:{pal.panel}; border:1px solid {pal.border_b}; }} "
            f"QLabel {{ color:{pal.text}; border:none; }} "
            f"QPushButton {{ color:{pal.pri}; background:{pal.panel2}; border:1px solid {pal.border_a}; padding:4px 7px; }} "
            f"QPushButton:hover {{ background:{pal.pri_gho}; }}"
        )
        root = QVBoxLayout(self); root.setContentsMargins(10, 9, 10, 9); root.setSpacing(6)
        top = QHBoxLayout()
        title = QLabel("TASK BOARD // LOCAL SCHEDULE")
        title.setStyleSheet(f"font-weight:bold; color:{pal.pri};")
        top.addWidget(title); top.addStretch()
        self._pause = QPushButton("PAUSE")
        self._pause.clicked.connect(self._toggle_pause)
        close = QPushButton("×"); close.clicked.connect(self.hide)
        top.addWidget(self._pause); top.addWidget(close); root.addLayout(top)
        self._notice = QLabel("")
        self._notice.setWordWrap(True); self._notice.hide(); root.addWidget(self._notice)
        self._scroll = QScrollArea(); self._scroll.setWidgetResizable(True); self._scroll.setFrameShape(QFrame.Shape.NoFrame)
        self._body = QWidget(); self._rows = QVBoxLayout(self._body); self._rows.setContentsMargins(0, 0, 0, 0); self._rows.setSpacing(5)
        self._scroll.setWidget(self._body); root.addWidget(self._scroll)
        self._timer = QTimer(self); self._timer.timeout.connect(self.refresh); self._timer.start(1000)
        self.refresh()

    def present_event(self, task: dict) -> None:
        """Show an armed-macro or delivered-reminder notice for `task`, then refresh the rows."""
        if task.get("action_type") == "macro" and task.get("warned") and task.get("status") == "pending":
            self._notice.setText("AUTOMATION ARMED: executing in 10 seconds. Use ABORT to cancel.")
            pal = ThemeChrome.get_active().palette
            self._notice.setStyleSheet(f"color:{pal.acc2}; border:1px solid {pal.acc2}; padding:5px;")
            self._notice.show(); self.show(); self.raise_()
        elif task.get("action_type") in {"reminder", "speak"} and task.get("status") == "done":
            self._notice.setText("REMINDER DELIVERED: acknowledge it on the task board.")
            pal = ThemeChrome.get_active().palette
            self._notice.setStyleSheet(f"color:{pal.green}; border:1px solid {pal.green_d}; padding:5px;")
            self._notice.show(); self.show(); self.raise_()
        self.refresh()

    def _toggle_pause(self) -> None:
        """Toggle the scheduler's paused state and refresh the board."""
        self.scheduler.set_paused(not self.scheduler.paused)
        self.refresh()

    def _clear_rows(self) -> None:
        """Remove all task rows from the list, deleting their widgets."""
        while self._rows.count():
            item = self._rows.takeAt(0)
            if item.widget():
                item.widget().deleteLater()

    def refresh(self) -> None:
        """Rebuild the task rows (sorted by trigger time) and the pause button label from the scheduler."""
        self._pause.setText("RESUME" if self.scheduler.paused else "PAUSE")
        self._clear_rows()
        tasks = self.scheduler.list_tasks()
        pal = ThemeChrome.get_active().palette
        if not tasks:
            self._rows.addWidget(QLabel("No scheduled local tasks.")); self._rows.addStretch(); return
        for task in sorted(tasks, key=lambda item: item.get("trigger_time", "")):
            row = QFrame(); row.setStyleSheet(f"QFrame {{ border:1px solid {pal.border_a}; background:{pal.panel2}; }}")
            layout = QHBoxLayout(row); layout.setContentsMargins(7, 5, 7, 5); layout.setSpacing(5)
            try:
                when = datetime.fromisoformat(task.get("trigger_time", "")).strftime("%H:%M")
            except (TypeError, ValueError):
                when = "--:--"
            text = task.get("payload", {}).get("message") or task.get("name", "Task")
            layout.addWidget(QLabel(f"{when}  {str(text)[:42]}  [{task.get('status', 'pending').upper()}]"), 1)
            task_id = task.get("id", "")
            if task.get("action_type") == "macro" and task.get("status") == "pending" and task.get("warned"):
                abort = QPushButton("ABORT"); abort.clicked.connect(lambda _, ident=task_id: self._abort(ident)); layout.addWidget(abort)
            if task.get("status") == "done" and not task.get("acknowledged"):
                ack = QPushButton("ACK"); ack.clicked.connect(lambda _, ident=task_id: self._ack(ident)); layout.addWidget(ack)
            if task.get("status") == "pending":
                now = QPushButton("NOW"); now.clicked.connect(lambda _, ident=task_id: self._now(ident)); layout.addWidget(now)
            delete = QPushButton("DEL"); delete.clicked.connect(lambda _, ident=task_id: self._delete(ident)); layout.addWidget(delete)
            self._rows.addWidget(row)
        self._rows.addStretch()

    def _abort(self, task_id: str) -> None:
        """Cancel the given task and refresh the board."""
        self.scheduler.cancel(task_id); self.refresh()

    def _ack(self, task_id: str) -> None:
        """Acknowledge the given task and refresh the board."""
        self.scheduler.acknowledge(task_id); self.refresh()

    def _now(self, task_id: str) -> None:
        """Trigger the given task immediately and refresh the board."""
        self.scheduler.trigger_now(task_id); self.refresh()

    def _delete(self, task_id: str) -> None:
        """Delete the given task and refresh the board."""
        self.scheduler.delete(task_id); self.refresh()
