"""QR codes for a link, a text or a Wi-Fi network, made on this computer."""
from __future__ import annotations

import re

import qrcode

from actions.file_controller import _get_documents

FOLDER = _get_documents() / "Alfred QR codes"


def _wifi(ssid: str, password: str) -> str:
    def esc(s: str) -> str:
        return re.sub(r'([\\;,:"])', r"\\\1", s)

    return f"WIFI:T:{'WPA' if password else 'nopass'};S:{esc(ssid)};" + (f"P:{esc(password)};" if password else "") + ";"


def qr_code(parameters: dict, player=None) -> str:
    p = parameters or {}
    ssid = str(p.get("wifi_name") or "").strip()
    content = _wifi(ssid, str(p.get("wifi_password") or "")) if ssid else str(p.get("text") or "").strip()
    if not content:
        return "What should the code contain?"
    label = f"Wi-Fi {ssid}" if ssid else str(p.get("label") or content)
    slug = re.sub(r"\W+", "-", re.sub(r"^https?://", "", label)).strip("-")[:40] or "code"
    try:
        FOLDER.mkdir(parents=True, exist_ok=True)
        path = FOLDER / f"{slug}.png"
        qrcode.make(content).save(path)
    except (qrcode.exceptions.DataOverflowError, ValueError):
        return "That is too long for a QR code."
    except OSError as e:
        return f"I could not save the code: {e}"
    if player:
        player.show_image_deck(str(path), label)
    return f"The code for {label} is on screen and saved as {path.name} in Documents, Alfred QR codes."


TOOL = {
    "name": "qr_code",
    "description": "Makes a QR code for a link, a text or a Wi-Fi network guests can join, shows it and saves the picture.",
    "parameters": {"type": "OBJECT", "properties": {
        "text": {"type": "STRING", "description": "The link or text."},
        "label": {"type": "STRING", "description": "Short name for the picture."},
        "wifi_name": {"type": "STRING", "description": "For Wi-Fi: the network's name, exactly."},
        "wifi_password": {"type": "STRING", "description": "For Wi-Fi: its password, exactly. Leave out for an open network."},
    }},
    "handler": qr_code,
}
