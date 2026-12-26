"""First-run setup (the Gemini key) and the one settings sheet. Every control writes
through config.set at once; nothing here calls the backend."""
from __future__ import annotations

from pathlib import Path
from typing import Any, Callable

from PyQt6.QtCore import QRect, Qt
from PyQt6.QtGui import QPixmap
from PyQt6.QtWidgets import (QCheckBox, QComboBox, QFileDialog, QHBoxLayout, QLabel, QLineEdit,
                             QPushButton, QScrollArea, QVBoxLayout, QWidget)

from alfred import log, paths
from alfred.bus import (ApiKeySaved, EnrolVoiceProgress, EnrolVoiceRequested, NeedsSetup,
                        PairPhoneRequested, PhoneLinked, PhonePairing, WakeStatus)
from alfred.config import VOICES
from alfred.ui.panels import Overlay, apply_style, centre, short
from alfred.ui.theme import font

_log = log.get("ui.settings")
REASONS = {"missing_key": "Paste your Gemini API key to get started.",
           "invalid_key": "Gemini did not accept the saved key. Paste a new one."}
WAKE_TEXT = {"ready": "Listening for the wake word.", "loading": "Loading the wake word model.",
             "off": "Off.", "unavailable": "Not available on this computer."}
_SECTION_QSS = "QScrollArea, QWidget#sheetBody { background: transparent; border: none; }"


def _key_field(parent: QWidget) -> QLineEdit:
    """Always starts empty: a stored key is never put on screen."""
    field = QLineEdit(parent)
    field.setEchoMode(QLineEdit.EchoMode.Password)
    field.setPlaceholderText("Gemini API key")
    return field


def store_key(config: Any, bus: Any, field: QLineEdit, note: QLabel) -> bool:
    """Save the typed key, wipe the field, tell the backend. The key is never logged."""
    key = field.text().strip()
    if len(key) < 10 or any(c.isspace() for c in key):
        note.setText("That does not look like an API key.")
        return False
    try:
        config.set("gemini_api_key", key)
    except OSError:
        note.setText("I could not save the key. Check that the config folder can be written.")
        return False
    field.clear()
    note.setText("Key saved.")
    bus.publish(ApiKeySaved())
    return True


class _Combo(QComboBox):
    def wheelEvent(self, event: Any) -> None:
        event.ignore()                     # scrolling the sheet must not change a setting


class SetupPanel(Overlay):
    """NeedsSetup -> one password field -> config.set('gemini_api_key') -> ApiKeySaved."""

    def __init__(self, bus: Any, config: Any, parent: Any) -> None:
        super().__init__(bus, config, parent)
        apply_style(self)
        title = QLabel("Connect to Gemini", self)
        title.setFont(font(13, 600))
        self.reason = QLabel(self)
        self.reason.setWordWrap(True)
        self.field = _key_field(self)
        self.note = QLabel(self)
        self.note.setProperty("dim", True)
        self.save = QPushButton("Save", self)
        self.save.setObjectName("primary")
        self.save.clicked.connect(self._save)
        self.field.returnPressed.connect(self._save)
        row = QHBoxLayout()
        row.addWidget(self.note, 1)
        row.addWidget(self.save)
        box = QVBoxLayout(self)
        box.setContentsMargins(20, 16, 20, 16)
        box.setSpacing(10)
        for item in (title, self.reason, self.field):
            box.addWidget(item)
        box.addLayout(row)
        self.subscribe(NeedsSetup, self._on_needed)

    def _on_needed(self, event: NeedsSetup) -> None:
        self.reason.setText(REASONS.get(event.reason, REASONS["missing_key"]))
        self.field.clear()
        self.note.setText("")
        self.reveal()
        self.field.setFocus()

    def _save(self) -> None:
        if store_key(self.config, self.bus, self.field, self.note):
            self.hide()

    def on_escape(self) -> None:
        self.field.clear()
        self.hide()

    def place(self, host_rect: QRect) -> None:
        w = min(460, host_rect.width() - 40)
        centre(self, host_rect, w, max(self.heightForWidth(w), self.sizeHint().height()))


class SettingsSheet(Overlay):
    """The single settings surface. Built on first open(); reloaded from Config on each."""

    def __init__(self, bus: Any, config: Any, parent: Any, *,
                 devices: Callable[[str], list[str]] | None = None,
                 choose_dir: Callable[[QWidget], str] | None = None) -> None:
        super().__init__(bus, config, parent)
        self._devices, self._choose_dir = devices, choose_dir
        self.controls: dict[str, Any] = {}
        self._loaders: list[Callable[[], None]] = []
        self._form: QVBoxLayout | None = None
        self._wake, self._enrol, self._enrolling = "", "", False
        self._pairing: PhonePairing | None = None
        self._linked = False
        self.subscribe(WakeStatus, lambda e: self._status(_wake=e.status))
        self.subscribe(EnrolVoiceProgress, self._on_enrol)
        self.subscribe(PhonePairing, lambda e: self._status(_pairing=e))
        self.subscribe(PhoneLinked, lambda e: self._status(_linked=e.linked))

    def open(self) -> None:
        if self._form is None:
            self._build()
        for load in self._loaders:
            load()
        self._fill_devices()
        self.note.setText("")
        self._status(_enrolling=False)     # a run still going disables it again on its next step
        self.reveal()

    def place(self, host_rect: QRect) -> None:
        centre(self, host_rect, min(560, host_rect.width() - 40), min(680, host_rect.height() - 40))

    # ---- rows ----
    def _section(self, title: str) -> None:
        label = QLabel(title.upper(), self)
        label.setFont(font(8.5, 600))
        label.setProperty("dim", True)
        self._form.addSpacing(10)
        self._form.addWidget(label)

    def _row(self, label: str, control: QWidget, key: str = "") -> QWidget:
        row = QHBoxLayout()
        row.addWidget(QLabel(label, self), 1)
        row.addWidget(control, 1)
        self._form.addLayout(row)
        if key:
            self.controls[key] = control
        return control

    def _save(self, key: str, value: Any) -> None:
        try:
            self.config.set(key, value)
            self.note.setText("")
        except OSError:
            self.note.setText("I could not save that setting.")

    def _text(self, label: str, key: str, hint: str = "", required: bool = False) -> None:
        edit = self._row(label, QLineEdit(self), key)
        edit.setPlaceholderText(hint)

        def load() -> None:
            edit.setText(str(self.config.get(key) or ""))

        def save() -> None:
            value = edit.text().strip()
            load() if required and not value else self._save(key, value)
        edit.editingFinished.connect(save)
        self._loaders.append(load)

    def _toggle(self, label: str, key: str) -> None:
        box = self._row(label, QCheckBox(self), key)
        box.clicked.connect(lambda on: self._save(key, bool(on)))
        self._loaders.append(lambda: box.setChecked(bool(self.config.get(key))))

    def _choice(self, label: str, key: str, options: tuple[str, ...] = ()) -> None:
        combo = self._row(label, _Combo(self), key)
        combo.setFocusPolicy(Qt.FocusPolicy.StrongFocus)
        for option in options:
            combo.addItem(option, option)
        combo.activated.connect(lambda i: self._save(key, combo.itemData(i)))
        self._loaders.append(
            lambda: combo.setCurrentIndex(max(0, combo.findData(self.config.get(key)))))

    def _button(self, label: str, text: str, action: Callable[[], None]) -> QPushButton:
        button = QPushButton(text, self)
        button.clicked.connect(lambda: action())
        return self._row(label, button)

    def _info(self) -> QLabel:
        label = QLabel(self)
        label.setWordWrap(True)
        label.setProperty("dim", True)
        self._form.addWidget(label)
        return label

    # ---- the sheet ----
    def _build(self) -> None:
        apply_style(self, _SECTION_QSS)
        outer = QVBoxLayout(self)
        outer.setContentsMargins(20, 14, 12, 14)
        head = QHBoxLayout()
        title = QLabel("Settings", self)
        title.setFont(font(13, 600))
        self.note = QLabel(self)
        self.note.setProperty("dim", True)
        close = QPushButton("Close", self)
        close.clicked.connect(self.on_escape)
        for widget, stretch in ((title, 0), (self.note, 1), (close, 0)):
            head.addWidget(widget, stretch)
        outer.addLayout(head)
        body = QWidget(self)
        body.setObjectName("sheetBody")
        self._form = QVBoxLayout(body)
        self._form.setContentsMargins(0, 0, 10, 0)
        self._form.setSpacing(8)
        scroll = QScrollArea(self)
        scroll.setWidgetResizable(True)
        scroll.setHorizontalScrollBarPolicy(Qt.ScrollBarPolicy.ScrollBarAlwaysOff)
        scroll.setWidget(body)
        outer.addWidget(scroll, 1)

        self._section("Identity")
        self._text("Assistant name", "assistant_name", required=True)
        self._text("Your name", "user_name", "How to address you")
        self._section("Voice")
        self._choice("Voice", "voice_name", VOICES)
        self._toggle("Think before answering", "thinking_enabled")
        self._toggle("Ignore talk not meant for the assistant", "proactive_audio")
        self._section("Audio")
        self._choice("Microphone", "input_device")
        self._choice("Speaker", "output_device")
        self._section("Wake word")
        self._toggle("Wake word", "wake_word_enabled")
        self.wake_label = self._info()
        self.enrol_button = self._button("Voice profile", "Enrol voice", self._enrol_voice)
        self.enrol_label = self._info()
        self._section("Keys")
        self._toggle("Push to talk", "push_to_talk_enabled")
        self._text("Global hotkey", "global_hotkey", "for example ctrl+shift+space")
        self._section("Proactive")
        self._toggle("Morning brief", "morning_brief_enabled")
        self._toggle("Check-ins", "proactive_checkins")
        self._toggle("System alerts", "system_alerts")
        self._toggle("Wellbeing remarks", "wellbeing_remarks")
        self._section("Window")
        self._toggle("Frosted background", "ui_frosted")
        self._toggle("Start at login", "start_at_login")
        self._section("Data")
        self.data_label = self._info()
        self._loaders.append(lambda: self.data_label.setText(str(paths.data_root())))
        self._button("Data folder", "Change folder", self._change_folder)
        self._section("Phone")
        self._button("Phone remote", "Pair phone", self._pair_phone)
        self.phone_label = self._info()
        self.qr = QLabel(self)
        self.qr.hide()
        self._form.addWidget(self.qr, 0, Qt.AlignmentFlag.AlignHCenter)
        self._section("API key")
        self.key_field = _key_field(self)
        self._form.addWidget(self.key_field)
        self._button("Replace the Gemini key", "Save key", self._replace_key)
        self.key_field.returnPressed.connect(self._replace_key)
        self._form.addStretch(1)

    def _fill_devices(self) -> None:
        """Asked for on open only; a broken audio stack leaves 'System default' usable."""
        for key, kind in (("input_device", "input"), ("output_device", "output")):
            try:
                provider = self._devices
                if provider is None:
                    from alfred.audio.devices import list_devices as provider
                names = [str(n) for n in provider(kind)]
            except Exception as exc:
                _log.warning("Could not list %s devices: %s", kind, exc)
                names = []
            combo, saved = self.controls[key], str(self.config.get(key) or "")
            combo.clear()
            combo.addItem("System default", "")
            for name in names:
                combo.addItem(name, name)
            if saved and saved not in names:
                combo.addItem(f"{saved} (not connected)", saved)
            combo.setCurrentIndex(max(0, combo.findData(saved)))

    # ---- live status from the bus ----
    def _status(self, **changes: Any) -> None:
        vars(self).update(changes)
        if self._form is None:
            return
        self.wake_label.setText(WAKE_TEXT.get(self._wake, ""))
        self.enrol_label.setText(self._enrol)
        self.enrol_button.setEnabled(not self._enrolling)
        pairing, lines = self._pairing, ["Phone linked."] if self._linked else []
        if pairing is not None:
            lines += [short(pairing.url, 80), f"Code: {short(pairing.code, 40)}"]
            pixmap = QPixmap(pairing.qr_png)
            if not pixmap.isNull():
                self.qr.setPixmap(pixmap.scaled(180, 180, Qt.AspectRatioMode.KeepAspectRatio))
            self.qr.setVisible(not pixmap.isNull())
        self.phone_label.setText("\n".join(lines))

    def _on_enrol(self, event: EnrolVoiceProgress) -> None:
        text = short(event.message, 120)
        if not event.done:
            text = f"Sample {event.step} of {event.total}. {text}".strip()
        self._status(_enrol=text or ("Voice enrolled." if event.ok else "Enrolment failed."),
                     _enrolling=not event.done)

    def _ask(self, request: Any, waiting: str, missing: str) -> bool:
        ready = self.bus.has_subscribers(type(request))
        self.note.setText(waiting if ready else missing)
        if ready:
            self.bus.publish(request)
        return ready

    def _enrol_voice(self) -> None:
        if self._ask(EnrolVoiceRequested(), "", "Voice enrolment is not available right now."):
            self._status(_enrol=self._enrol or "Starting.", _enrolling=True)

    def _pair_phone(self) -> None:
        self._ask(PairPhoneRequested(), "Preparing a pairing code.",
                  "The phone remote is not available right now.")

    def _replace_key(self) -> None:
        store_key(self.config, self.bus, self.key_field, self.note)

    def _change_folder(self) -> None:
        chosen = (self._choose_dir or (lambda parent: QFileDialog.getExistingDirectory(
            parent, "Choose the data folder", str(paths.data_root()))))(self)
        if not chosen:
            return
        if not Path(chosen).is_dir():
            return self.note.setText("That folder does not exist.")
        try:
            paths.remember_data_root(Path(chosen))
        except OSError:
            return self.note.setText("I could not remember that folder.")
        self.data_label.setText(str(paths.data_root()))
        self.note.setText("Restart to use the new data folder.")

    def on_escape(self) -> None:
        if self._form is not None:
            self.key_field.clear()
        self.hide()
