from __future__ import annotations

import os

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

import pytest  # noqa: E402
from PyQt6.QtGui import QColor, QImage  # noqa: E402
from PyQt6.QtWidgets import QApplication, QCheckBox, QLabel, QLineEdit, QWidget  # noqa: E402

from alfred import paths  # noqa: E402
from alfred.bus import (ApiKeySaved, EnrolVoiceProgress, EnrolVoiceRequested,  # noqa: E402
                        NeedsSetup, PairPhoneRequested, PhoneLinked, PhonePairing, WakeStatus)
from alfred.config import DEFAULTS, Config  # noqa: E402
from alfred.ui import panels, settings  # noqa: E402

OLD_KEY = "AIzaOLD-stored-key-0000000000"
NEW_KEY = "AIzaNEW-typed-key-1111111111"
TOGGLES = ("thinking_enabled", "proactive_audio", "wake_word_enabled", "push_to_talk_enabled",
           "morning_brief_enabled", "proactive_checkins", "system_alerts", "wellbeing_remarks",
           "ui_frosted", "start_at_login")
TEXTS = ("assistant_name", "user_name", "global_hotkey")


@pytest.fixture
def host(monkeypatch):
    app = QApplication.instance() or QApplication([])
    monkeypatch.setattr(panels, "qt_post", lambda thunk: thunk())   # handlers run inline
    widget = QWidget()
    widget.resize(1120, 720)
    widget.show()
    yield widget
    widget.hide()
    widget.deleteLater()
    app.processEvents()


@pytest.fixture
def config(tmp_path) -> Config:
    return Config(tmp_path / "config" / "api_keys.json")


def _all_text(widget: QWidget) -> str:
    return " | ".join([w.text() for w in widget.findChildren(QLabel)]
                      + [w.text() + w.placeholderText() for w in widget.findChildren(QLineEdit)])


def _sheet(fake_bus, config, host, **kw) -> settings.SettingsSheet:
    kw.setdefault("devices", lambda kind: [f"{kind} one", f"{kind} two"])
    return settings.SettingsSheet(fake_bus, config, host, **kw)


def test_setup_panel_saves_the_key_and_never_shows_the_old_one(host, fake_bus, config, caplog):
    config.set("gemini_api_key", OLD_KEY)
    panel = settings.SetupPanel(fake_bus, config, host)
    assert panel.isHidden()
    fake_bus.publish(NeedsSetup("invalid_key"))
    assert panel.isVisible() and panel.wants_escape()
    assert panel.reason.text() == settings.REASONS["invalid_key"]
    assert panel.field.text() == "" and panel.field.echoMode() == QLineEdit.EchoMode.Password
    assert OLD_KEY not in _all_text(panel)

    panel.field.setText("short")
    panel.save.click()                     # refused: nothing saved, still open
    assert panel.isVisible() and config.get("gemini_api_key") == OLD_KEY
    assert fake_bus.of(ApiKeySaved) == []

    panel.field.setText(f"  {NEW_KEY} ")
    panel.save.click()
    assert config.get("gemini_api_key") == NEW_KEY and fake_bus.of(ApiKeySaved) == [ApiKeySaved()]
    assert panel.isHidden() and panel.field.text() == ""
    assert NEW_KEY not in _all_text(panel) and NEW_KEY not in caplog.text

    fake_bus.publish(NeedsSetup("missing_key"))
    assert panel.reason.text() == settings.REASONS["missing_key"] and panel.field.text() == ""
    panel.field.setText("half typed")
    panel.on_escape()
    assert panel.isHidden() and panel.field.text() == ""


def test_sheet_is_built_on_first_open_and_closes(host, fake_bus, config):
    sheet = _sheet(fake_bus, config, host)
    assert sheet.isHidden() and sheet.controls == {} and not sheet.findChildren(QCheckBox)
    sheet.open()
    assert sheet.isVisible() and sheet.wants_escape() and host.rect().contains(sheet.geometry())
    assert set(sheet.controls) == {*TOGGLES, *TEXTS, "voice_name", "input_device", "output_device"}
    assert sheet.data_label.text() == str(paths.data_root())
    sheet.on_escape()
    assert sheet.isHidden()
    sheet.open()                           # a second open reuses the widgets
    assert len(sheet.findChildren(QCheckBox)) == len(TOGGLES)


@pytest.mark.parametrize("key", TOGGLES)
def test_each_toggle_round_trips(host, fake_bus, config, key):
    config.set(key, not DEFAULTS[key])
    sheet = _sheet(fake_bus, config, host)
    sheet.open()
    box = sheet.controls[key]
    assert box.isChecked() is (not DEFAULTS[key])                  # loaded from the file
    box.click()
    assert config.get(key) is DEFAULTS[key]                        # written at once
    box.click()
    assert config.get(key) is (not DEFAULTS[key])


@pytest.mark.parametrize("key", TEXTS)
def test_each_text_field_round_trips(host, fake_bus, config, key):
    config.set(key, "before")
    sheet = _sheet(fake_bus, config, host)
    sheet.open()
    edit = sheet.controls[key]
    assert edit.text() == "before"
    edit.setText("  ctrl+shift+a ")
    edit.editingFinished.emit()
    assert config.get(key) == "ctrl+shift+a"


def test_an_empty_assistant_name_is_not_saved(host, fake_bus, config):
    sheet = _sheet(fake_bus, config, host)
    sheet.open()
    edit = sheet.controls["assistant_name"]
    edit.setText("   ")
    edit.editingFinished.emit()
    assert config.get("assistant_name") == "Alfred" and edit.text() == "Alfred"


def test_voice_and_device_choices_round_trip(host, fake_bus, config):
    config.update({"voice_name": "Kore", "output_device": "Old headset"})
    sheet = _sheet(fake_bus, config, host)
    sheet.open()
    voice = sheet.controls["voice_name"]
    assert [voice.itemText(i) for i in range(voice.count())] == list(settings.VOICES)
    assert voice.currentText() == "Kore"
    voice.activated.emit(voice.findData("Aoede"))
    assert config.get("voice_name") == "Aoede"

    mic, out = sheet.controls["input_device"], sheet.controls["output_device"]
    assert [mic.itemText(i) for i in range(mic.count())] == [
        "System default", "input one", "input two"]
    assert mic.currentIndex() == 0
    assert out.currentText() == "Old headset (not connected)"      # saved but unplugged
    mic.activated.emit(2)
    out.activated.emit(1)
    assert config.get("input_device") == "input two" and config.get("output_device") == "output one"
    mic.activated.emit(0)
    assert config.get("input_device") == ""
    sheet.open()                           # refilled, not duplicated
    assert mic.count() == 3 and out.count() == 3 and out.currentText() == "output one"


def test_a_failing_device_provider_leaves_the_sheet_usable(host, fake_bus, config):
    def broken(kind: str) -> list[str]:
        raise RuntimeError("PortAudio is not there")
    config.set("input_device", "USB mic")
    sheet = _sheet(fake_bus, config, host, devices=broken)
    sheet.open()
    mic = sheet.controls["input_device"]
    assert sheet.isVisible() and mic.count() == 2 and mic.currentData() == "USB mic"
    sheet.controls["system_alerts"].click()
    assert config.get("system_alerts") is True


def test_wake_status_and_voice_enrolment(host, fake_bus, config):
    sheet = _sheet(fake_bus, config, host)
    fake_bus.publish(WakeStatus("ready"))                          # before the sheet exists
    sheet.open()
    assert sheet.wake_label.text() == settings.WAKE_TEXT["ready"]
    fake_bus.publish(WakeStatus("unavailable"))
    assert sheet.wake_label.text() == settings.WAKE_TEXT["unavailable"]

    sheet.enrol_button.click()             # nobody is listening: says so, sends nothing
    assert fake_bus.of(EnrolVoiceRequested) == [] and "not available" in sheet.note.text()
    fake_bus.subscribe(EnrolVoiceRequested, lambda e: None)
    sheet.enrol_button.click()
    assert fake_bus.of(EnrolVoiceRequested) == [EnrolVoiceRequested()]
    assert not sheet.enrol_button.isEnabled()
    fake_bus.publish(EnrolVoiceProgress(1, 3, "Say the phrase."))
    assert sheet.enrol_label.text() == "Sample 1 of 3. Say the phrase."
    fake_bus.publish(EnrolVoiceProgress(3, 3, "", done=True, ok=True))
    assert sheet.enrol_label.text() == "Voice enrolled." and sheet.enrol_button.isEnabled()


def test_phone_pairing_shows_the_code_and_qr(host, fake_bus, config, tmp_path):
    qr = tmp_path / "qr.png"
    image = QImage(64, 64, QImage.Format.Format_RGB32)
    image.fill(QColor("#ffffff"))
    assert image.save(str(qr))
    sheet = _sheet(fake_bus, config, host)
    sheet.open()
    fake_bus.subscribe(PairPhoneRequested, lambda e: None)
    next(b for b in sheet.findChildren(settings.QPushButton) if b.text() == "Pair phone").click()
    assert fake_bus.of(PairPhoneRequested) == [PairPhoneRequested()]
    fake_bus.publish(PhonePairing("http://192.168.1.9:8765", "482913", str(qr)))
    assert "482913" in sheet.phone_label.text() and "192.168.1.9" in sheet.phone_label.text()
    assert not sheet.qr.isHidden() and not sheet.qr.pixmap().isNull()
    fake_bus.publish(PhoneLinked(True))
    assert sheet.phone_label.text().startswith("Phone linked.")


def test_data_folder_change_is_remembered(host, fake_bus, config, tmp_path):
    target = tmp_path / "elsewhere"
    target.mkdir()
    answers = ["", str(tmp_path / "nope"), str(target)]
    sheet = _sheet(fake_bus, config, host, choose_dir=lambda parent: answers.pop(0))
    sheet.open()
    before = paths.data_root()
    sheet._change_folder()                 # cancelled
    sheet._change_folder()                 # not a folder
    assert paths.data_root() == before and "does not exist" in sheet.note.text()
    sheet._change_folder()
    assert paths.data_root() == target and sheet.data_label.text() == str(target)
    assert (paths.home_root() / "root.json").is_file()


def test_replacing_the_key_from_the_sheet(host, fake_bus, config):
    config.set("gemini_api_key", OLD_KEY)
    sheet = _sheet(fake_bus, config, host)
    sheet.open()
    assert sheet.key_field.text() == "" and OLD_KEY not in _all_text(sheet)
    sheet.key_field.setText(NEW_KEY)
    sheet.key_field.returnPressed.emit()
    assert config.get("gemini_api_key") == NEW_KEY and fake_bus.of(ApiKeySaved) == [ApiKeySaved()]
    assert sheet.key_field.text() == "" and NEW_KEY not in _all_text(sheet)
