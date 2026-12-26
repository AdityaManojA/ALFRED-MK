"""Child process: one camera frame as a JPEG on stdout.

Run as `python -m alfred.services.camera_grab <index>`. Exit 0 with the JPEG,
2 when the device cannot be opened, 3 when it gives no frame. OpenCV lives only
here, so a crash or a hang in the camera stack cannot take the app down.
"""
from __future__ import annotations

import sys
from typing import BinaryIO, Sequence

WARMUP_FRAMES = 5      # the first frames of a webcam are dark while exposure settles
MAX_W, MAX_H, JPEG_Q = 1280, 720, 82


def main(argv: Sequence[str] | None = None, out: BinaryIO | None = None) -> int:
    args = sys.argv[1:] if argv is None else list(argv)
    try:
        index = int(args[0]) if args else 0
    except ValueError:
        index = 0
    import cv2
    backend = {"darwin": getattr(cv2, "CAP_AVFOUNDATION", 0),
               "win32": getattr(cv2, "CAP_DSHOW", 0)}.get(sys.platform, 0)
    cam = cv2.VideoCapture(index, backend)
    try:
        if not cam.isOpened():
            return 2
        ok, frame = False, None
        for _ in range(WARMUP_FRAMES + 1):
            ok, frame = cam.read()
        if not ok or frame is None:
            return 3
        h, w = frame.shape[:2]
        scale = min(MAX_W / w, MAX_H / h, 1.0)
        if scale < 1.0:
            frame = cv2.resize(frame, (int(w * scale), int(h * scale)))
        ok, jpeg = cv2.imencode(".jpg", frame, [cv2.IMWRITE_JPEG_QUALITY, JPEG_Q])
        if not ok:
            return 3
    finally:
        cam.release()
    (out or sys.stdout.buffer).write(bytes(jpeg))
    return 0


if __name__ == "__main__":
    sys.exit(main())
