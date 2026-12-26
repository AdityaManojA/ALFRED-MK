"""Vision service, camera child and the screen_process / close_camera / screen_find tools."""
from __future__ import annotations

import io
import sys
import types

import pytest

from alfred import AlfredError
from alfred.api import Capture
from alfred.services import camera_grab
from alfred.services.vision import VisionService
from alfred.tools import vision as vtools

JPEG = b"\xff\xd8\xff\xe0fake-jpeg"
CHILD = (sys.executable, "-m", "alfred.services.camera_grab")


class FakeVision:
    def __init__(self) -> None:
        self.hits: list[tuple] = []
        self.calls: list[str] = []
        self.error: Exception | None = None

    def screen(self, monitor: int = 1) -> Capture:
        self.calls.append("screen")
        if self.error:
            raise self.error
        return Capture(JPEG, "[IMAGE SOURCE: SCREEN CAPTURE]",
                       "[WINDOW_CONTEXT] App: Finder | Title: Desktop | Monitor: 1")

    def camera(self) -> Capture:
        self.calls.append("camera")
        return Capture(JPEG, "[IMAGE SOURCE: WEBCAM]")

    def close_camera(self) -> str:
        return "The camera is off."

    def ocr(self, jpeg: bytes) -> list[tuple]:
        return self.hits


@pytest.fixture
def vision(services, clock, monkeypatch) -> FakeVision:
    services.vision = FakeVision()
    monkeypatch.setattr(vtools, "_clock", clock)
    monkeypatch.setattr(vtools, "_last_capture", [float("-inf")])
    return services.vision


@pytest.mark.parametrize("name", ["screen_process", "close_camera", "screen_find"])
def test_schema_parity(name, assert_matches_legacy):
    assert_matches_legacy(name)


# ---- camera: the child process seam -------------------------------------------
def test_camera_runs_child_and_never_imports_cv2(fake_proc, fake_platform):
    assert "cv2" not in sys.modules
    fake_proc.on(*CHILD, out=JPEG)
    config = types.SimpleNamespace(get=lambda key, default=None: 2)
    shot = VisionService(config, fake_platform).camera()
    assert shot.jpeg == JPEG and shot.note == "[IMAGE SOURCE: WEBCAM]"
    assert fake_proc.calls == [[*CHILD, "2"]]
    assert fake_proc.kw[0]["binary"] is True and fake_proc.kw[0]["timeout"] == 6
    assert "cv2" not in sys.modules


def test_camera_index_defaults_to_config(fake_proc):
    fake_proc.on(*CHILD, out=JPEG)
    VisionService().camera()
    assert fake_proc.calls[0][-1] == "0"


@pytest.mark.parametrize("code,out,err,words", [
    (2, b"", "", "could not open the camera"),
    (3, b"", "", "no picture"),
    (124, b"", "timeout", "in time"),
    (-11, b"", "Segmentation fault", "stopped working"),
    (0, b"", "", "no picture"),
    (0, b"not a jpeg", "", "no picture"),
    (2, b"", "OpenCV: not authorized to capture video", "not allowed"),
])
def test_camera_failures_become_sentences(fake_proc, code, out, err, words):
    fake_proc.on(*CHILD, out=out, err=err, code=code)
    with pytest.raises(AlfredError) as failure:
        VisionService().camera()
    assert words in str(failure.value)
    assert "cv2" not in sys.modules


def test_close_camera_is_a_sentence():
    assert VisionService().close_camera() == "The camera is off."


# ---- camera_grab: exit codes, with a stand-in cv2 ------------------------------
class _Cam:
    def __init__(self, opened: bool, frame: object) -> None:
        self.opened, self.frame, self.reads, self.released = opened, frame, 0, False

    def isOpened(self) -> bool:      # noqa: N802 (OpenCV's name)
        return self.opened

    def read(self) -> tuple[bool, object]:
        self.reads += 1
        return self.frame is not None, self.frame

    def release(self) -> None:
        self.released = True


def _fake_cv2(monkeypatch, cam: _Cam) -> list:
    opened: list = []
    frame_shape = types.SimpleNamespace(shape=(480, 640, 3))
    cam.frame = frame_shape if cam.frame else None
    fake = types.SimpleNamespace(
        CAP_AVFOUNDATION=1200, CAP_DSHOW=700, IMWRITE_JPEG_QUALITY=1,
        VideoCapture=lambda index, backend: opened.append(index) or cam,
        imencode=lambda ext, frame, params: (True, JPEG))
    monkeypatch.setitem(sys.modules, "cv2", fake)
    return opened


def test_grab_writes_one_jpeg_after_warmup(monkeypatch):
    cam = _Cam(True, True)
    opened = _fake_cv2(monkeypatch, cam)
    out = io.BytesIO()
    assert camera_grab.main(["3"], out) == 0
    assert out.getvalue() == JPEG and opened == [3]
    assert cam.reads == camera_grab.WARMUP_FRAMES + 1 and cam.released


@pytest.mark.parametrize("opened,frame,code", [(False, True, 2), (True, None, 3)])
def test_grab_exit_codes(monkeypatch, opened, frame, code):
    cam = _Cam(opened, frame)
    _fake_cv2(monkeypatch, cam)
    out = io.BytesIO()
    assert camera_grab.main(["0"], out) == code
    assert out.getvalue() == b"" and cam.released


# ---- screen capture and OCR ----------------------------------------------------
def _fake_mss(monkeypatch, width: int = 2560, height: int = 1600, fail: bool = False) -> list:
    grabbed: list = []

    class Grabber:
        monitors = [{"all": 1}, {"id": 1}, {"id": 2}]

        def __enter__(self):
            return self

        def __exit__(self, *exc) -> None:
            return None

        def grab(self, monitor):
            if fail:
                raise RuntimeError("no display")
            grabbed.append(monitor)
            return types.SimpleNamespace(size=(width, height),
                                         bgra=b"\x10\x20\x30\xff" * (width * height))

    monkeypatch.setitem(sys.modules, "mss", types.SimpleNamespace(mss=Grabber))
    return grabbed


def test_screen_is_downscaled_jpeg_with_window_context(monkeypatch, fake_platform):
    from PIL import Image
    grabbed = _fake_mss(monkeypatch)
    fake_platform.answers["frontmost"] = ("Safari", "")
    shot = VisionService(platform=fake_platform).screen(2)
    image = Image.open(io.BytesIO(shot.jpeg))
    assert image.format == "JPEG" and image.size == (1152, 720)
    assert shot.note == "[IMAGE SOURCE: SCREEN CAPTURE]"
    assert shot.context == "[WINDOW_CONTEXT] App: Safari | Title: None | Monitor: 2"
    assert grabbed == [{"id": 2}]


def test_screen_unknown_monitor_falls_back_to_the_first(monkeypatch, fake_platform):
    grabbed = _fake_mss(monkeypatch, 320, 200)
    shot = VisionService(platform=fake_platform).screen(9)
    assert grabbed == [{"id": 1}] and shot.context.endswith("Monitor: 1")


def test_screen_failure_is_a_sentence(monkeypatch, fake_platform):
    _fake_mss(monkeypatch, fail=True)
    with pytest.raises(AlfredError, match="could not capture the screen"):
        VisionService(platform=fake_platform).screen()


def _jpeg(width: int, height: int) -> bytes:
    from PIL import Image
    buf = io.BytesIO()
    Image.new("RGB", (width, height)).save(buf, format="JPEG")
    return buf.getvalue()


def test_ocr_normalises_boxes_and_caches_the_engine(monkeypatch):
    built: list = []

    class Engine:
        def __init__(self) -> None:
            built.append(self)

        def __call__(self, image):
            return [[[[20, 10], [60, 10], [60, 30], [20, 30]], "Save", 0.9]], None

    monkeypatch.setitem(sys.modules, "rapidocr_onnxruntime",
                        types.SimpleNamespace(RapidOCR=Engine))
    service = VisionService()
    assert service.ocr(_jpeg(200, 100)) == [("Save", 0.1, 0.1, 0.2, 0.2)]
    service.ocr(_jpeg(200, 100))
    assert len(built) == 1


def test_ocr_unavailable_reads_as_nothing(monkeypatch):
    monkeypatch.setitem(sys.modules, "rapidocr_onnxruntime", None)
    assert VisionService().ocr(_jpeg(20, 20)) == []
    assert VisionService().ocr(b"junk") == []


# ---- tools ----------------------------------------------------------------------
def test_screen_process_attaches_the_capture(call_tool, vision):
    text = call_tool("screen_process", text="What is this?")
    result = call_tool.result
    assert text.startswith("[VISION_ACTIVE] Screen captured")
    assert result.image == JPEG
    assert result.image_note == ("[WINDOW_CONTEXT] App: Finder | Title: Desktop | Monitor: 1"
                                 "\n\n[IMAGE SOURCE: SCREEN CAPTURE]\n\nWhat is this?")


def test_screen_process_camera_angle(call_tool, vision):
    assert call_tool("screen_process", angle="Camera", text="Who is it?").startswith(
        "[VISION_ACTIVE] Camera captured")
    assert vision.calls == ["camera"]
    assert call_tool.result.image_note == "[IMAGE SOURCE: WEBCAM]\n\nWho is it?"


def test_screen_process_duplicate_guard(call_tool, vision, clock):
    call_tool("screen_process", text="look")
    clock.advance(3.9)
    again = call_tool("screen_process", text="look")
    assert "already attached" in again and call_tool.result.image is None
    assert vision.calls == ["screen"]
    clock.advance(4.1)
    assert call_tool("screen_process", text="look").startswith("[VISION_ACTIVE]")
    assert vision.calls == ["screen", "screen"]


def test_screen_process_failure_is_spoken_and_does_not_block_a_retry(call_tool, vision):
    vision.error = AlfredError("I could not capture the screen.")
    assert call_tool("screen_process", text="look") == "I could not capture the screen."
    vision.error = None
    assert call_tool("screen_process", text="look").startswith("[VISION_ACTIVE]")


def test_vision_tools_without_the_service(call_tool):
    assert call_tool("screen_process", text="look") == "Vision is not available right now."
    assert call_tool("close_camera") == "Vision is not available right now."


def test_close_camera_tool(call_tool, vision):
    assert call_tool("close_camera") == "The camera is off."


def test_screen_find_ocr_hit_returns_the_centre(call_tool, vision, fake_llm):
    vision.hits = [("Cancel", 0.5, 0.5, 0.1, 0.1), ("Save As", 0.1, 0.2, 0.2, 0.1)]
    assert call_tool("screen_find", target="save") == "0.2000,0.2500"
    assert fake_llm.prompts == []


def test_screen_find_falls_back_to_the_model_grid(call_tool, vision, fake_llm):
    vision.hits = [("Cancel", 0.5, 0.5, 0.1, 0.1)]
    fake_llm.replies = [[250, 750]]                  # [y, x] on 0-1000
    assert call_tool("screen_find", target="gear icon") == "0.7500,0.2500"
    assert "gear icon" in fake_llm.prompts[0]


@pytest.mark.parametrize("reply", [None, "NOT_FOUND", [1], ["a", "b"]])
def test_screen_find_both_miss(call_tool, vision, fake_llm, reply):
    fake_llm.default = reply
    assert call_tool("screen_find", target="gear icon") == "NOT_FOUND"



# ---- review additions ------------------------------------------------------------
def test_camera_good_frame_survives_stderr_chatter(fake_proc):
    fake_proc.on(*CHILD, out=JPEG, err="OpenCV: not authorized yet, requesting permission")
    assert VisionService().camera().jpeg == JPEG


def test_grab_downscales_a_large_frame(monkeypatch):
    cam = _Cam(True, True)
    _fake_cv2(monkeypatch, cam)
    cam.frame = types.SimpleNamespace(shape=(2160, 3840, 3))
    sizes: list = []
    sys.modules["cv2"].resize = lambda frame, size: sizes.append(size) or frame
    assert camera_grab.main(["0"], io.BytesIO()) == 0
    assert sizes == [(1280, 720)]


def test_modules_import_nothing_heavy_at_the_top():
    import ast
    from pathlib import Path

    from alfred.services import vision as service
    from alfred.tools import images
    heavy = {"cv2", "mss", "PIL", "numpy", "rapidocr_onnxruntime", "onnxruntime", "requests",
             "subprocess"}
    for module in (service, camera_grab, vtools, images):
        tree = ast.parse(Path(module.__file__).read_text(encoding="utf-8"))
        top = {(n.module or "") if isinstance(n, ast.ImportFrom) else a.name
               for n in tree.body if isinstance(n, (ast.Import, ast.ImportFrom))
               for a in n.names}
        assert not {name.split(".")[0] for name in top} & heavy, module.__name__


def test_screen_find_blank_target_is_a_sentence(call_tool, vision, fake_llm):
    assert call_tool("screen_find", target="  ") == "Tell me what to look for on screen."
    assert vision.calls == [] and fake_llm.prompts == []


def test_screen_find_short_text_needs_a_whole_word(call_tool, vision, fake_llm):
    vision.hits = [("Bookmarks", 0.1, 0.1, 0.2, 0.1)]
    assert call_tool("screen_find", target="ok") == "NOT_FOUND"       # model asked, said null
    assert len(fake_llm.prompts) == 1
    vision.hits.append(("OK", 0.4, 0.4, 0.2, 0.2))
    assert call_tool("screen_find", target="ok") == "0.5000,0.5000"


def test_screen_process_accepts_webcam_as_the_camera(call_tool, vision):
    call_tool("screen_process", angle="webcam", text="look")
    assert vision.calls == ["camera"]
