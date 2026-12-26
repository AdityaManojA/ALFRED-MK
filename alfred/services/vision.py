"""Screen capture, one-shot camera capture and OCR."""
from __future__ import annotations

import io
import sys
import threading
from typing import Any

from alfred import AlfredError, log, paths, proc
from alfred.api import Capture

MAX_SIZE = (1280, 720)
JPEG_Q = 82
CAMERA_TIMEOUT_S = 6
SCREEN_NOTE = "[IMAGE SOURCE: SCREEN CAPTURE]"
CAMERA_NOTE = "[IMAGE SOURCE: WEBCAM]"
_log = log.get(__name__)


class VisionService:
    """Implements alfred.api.Vision. Safe to call from any tool thread."""

    def __init__(self, config: Any = None, platform: Any = None) -> None:
        self._config = config
        self._platform = platform
        self._ocr: Any = None
        self._ocr_lock = threading.Lock()

    def screen(self, monitor: int = 1) -> Capture:
        try:
            import mss
            from PIL import Image
            with mss.mss() as grabber:
                monitors = grabber.monitors      # [0] is all screens joined
                if not 1 <= monitor < len(monitors):
                    monitor = 1
                shot = grabber.grab(monitors[monitor])
                image = Image.frombytes("RGB", shot.size, shot.bgra, "raw", "BGRX")
        except Exception as exc:
            _log.warning("screen capture failed: %s", exc)
            raise AlfredError("I could not capture the screen. Check that screen recording "
                              "is allowed for me.") from None
        image.thumbnail(MAX_SIZE)
        buf = io.BytesIO()
        image.save(buf, format="JPEG", quality=JPEG_Q)
        return Capture(buf.getvalue(), SCREEN_NOTE, self._context(monitor))

    def _context(self, monitor: int) -> str:
        app, title = "", ""
        try:
            platform = self._platform
            if platform is None:
                from alfred.platform import get_platform
                platform = get_platform()
            app, title = platform.frontmost()
        except Exception as exc:      # the picture is still worth sending without it
            _log.debug("frontmost failed: %s", exc)
        return (f"[WINDOW_CONTEXT] App: {app or 'Unknown'} | Title: {title or 'None'} "
                f"| Monitor: {monitor}")

    def camera(self) -> Capture:
        config = self._config
        if config is None:
            from alfred.config import get_config
            config = get_config()
        try:
            index = int(config.get("camera_index", 0) or 0)
        except (TypeError, ValueError):
            index = 0
        # cv2 never loads in this process (ARCHITECTURE 8.4): the child takes the risk.
        done = proc.run([sys.executable, "-m", "alfred.services.camera_grab", str(index)],
                        binary=True, timeout=CAMERA_TIMEOUT_S, cwd=str(paths.code_root()))
        err = done.err.decode("utf-8", "replace") if isinstance(done.err, bytes) else done.err
        jpeg = done.out if isinstance(done.out, bytes) else b""
        if done.code == 0 and jpeg.startswith(b"\xff\xd8"):
            return Capture(jpeg, CAMERA_NOTE)      # stderr chatter does not spoil a good frame
        low = (err or "").lower()
        if any(word in low for word in ("not authorized", "permission", "denied")):
            raise AlfredError("I am not allowed to use the camera. Allow camera access for me "
                              "in the system privacy settings.")
        if done.code == 124:
            raise AlfredError("The camera did not answer in time.")
        if done.code == 2:
            raise AlfredError("I could not open the camera. It may be in use or not connected.")
        if done.code != 0:
            if done.code != 3:
                _log.warning("camera child exit %s: %s", done.code, (err or "")[-200:])
            raise AlfredError("The camera gave no picture." if done.code == 3
                              else "The camera stopped working before it gave a picture.")
        raise AlfredError("The camera gave no picture.")

    def close_camera(self) -> str:
        return "The camera is off."      # each capture is one short-lived child

    def ocr(self, jpeg: bytes) -> list[tuple[str, float, float, float, float]]:
        """(text, x, y, w, h) per line, x and y the top-left corner, all 0..1. [] when
        OCR is unavailable or the image cannot be read."""
        try:
            import numpy as np
            from PIL import Image
            with self._ocr_lock:
                if self._ocr is None:
                    from rapidocr_onnxruntime import RapidOCR
                    self._ocr = RapidOCR()
                image = Image.open(io.BytesIO(jpeg)).convert("RGB")
                found, _ = self._ocr(np.asarray(image))
        except Exception as exc:
            _log.warning("ocr failed: %s", exc)
            return []
        width, height = image.size
        lines = []
        for box, text, _score in found or []:
            xs, ys = [p[0] for p in box], [p[1] for p in box]
            lines.append((str(text), min(xs) / width, min(ys) / height,
                          (max(xs) - min(xs)) / width, (max(ys) - min(ys)) / height))
        return lines
