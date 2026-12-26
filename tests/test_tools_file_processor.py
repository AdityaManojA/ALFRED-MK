from __future__ import annotations

import os
from pathlib import Path

import pytest

import alfred.tools.file_processor  # noqa: F401  (registers the tool)
from alfred import paths


@pytest.fixture
def desk() -> Path:
    d = Path(os.path.realpath(Path.home())) / "Desktop"
    d.mkdir()
    return d


@pytest.fixture
def parts(fake_llm, monkeypatch) -> list:
    """Keyword arguments of every llm.text call."""
    seen: list = []
    real = fake_llm.text
    monkeypatch.setattr(fake_llm, "text", lambda prompt, **kw: seen.append(kw) or real(prompt))
    return seen


def _png(path: Path, size=(40, 20), mode="RGBA") -> Path:
    from PIL import Image
    Image.new(mode, size, "red").save(path)
    return path


def test_schema_matches_legacy(assert_matches_legacy):
    assert_matches_legacy("file_processor")


def test_uses_the_attached_file_and_answers_short(call_tool, ctx, desk, fake_llm, parts):
    src = desk / "notes.txt"
    src.write_text("Buy milk. Call the bank.")
    ctx.attached_file = str(src)
    fake_llm.default = "Two errands: milk and the bank."
    assert call_tool("file_processor") == "Two errands: milk and the bank."
    assert fake_llm.prompts[0].startswith("Summarise") and "Buy milk." in fake_llm.prompts[0]
    assert parts[0]["parts"] == [] and sorted(p.name for p in desk.iterdir()) == ["notes.txt"]
    assert call_tool("file_processor", instruction="Who do I call?")
    assert fake_llm.prompts[1].startswith("Who do I call?")


def test_no_file_and_missing_file(call_tool, desk):
    assert call_tool("file_processor", action="summarize").startswith("Which file?")
    assert call_tool("file_processor", file_path="desktop/gone.txt") == \
        "I cannot find the file gone.txt."


def test_long_result_is_written_beside_the_source(call_tool, desk, fake_llm):
    src = desk / "report.md"
    src.write_text("content")
    fake_llm.default = "word " * 300
    out = call_tool("file_processor", file_path=str(src), action="summarize")
    assert out.endswith("The full text is saved as report_summarize.txt.") and len(out) < 600
    assert (desk / "report_summarize.txt").read_text().startswith("word word")
    call_tool("file_processor", file_path=str(src), action="summarize")
    assert (desk / "report_summarize_2.txt").exists()      # never overwrites an earlier result
    assert len(call_tool("file_processor", file_path=str(src), action="summarize",
                         save=False)) == 1499
    fake_llm.default = "fixed"
    assert call_tool("file_processor", file_path=str(src), action="fix") == \
        "fixed\nSaved as report_fix.md."


def test_llm_outage_and_unwritable_folder_are_sentences(call_tool, desk, fake_llm, tmp_paths):
    src = desk / "a.txt"
    src.write_text("content")
    assert call_tool("file_processor", file_path=str(src)) == \
        "I could not get an answer about a.txt just now."
    outside = tmp_paths / "data" / "b.txt"
    outside.write_text("content")
    fake_llm.default = "word " * 300
    assert call_tool("file_processor", file_path=str(outside)) == \
        "I am not allowed to write there."
    assert [p.name for p in outside.parent.iterdir()] == ["b.txt"]


def test_secrets_are_not_read(call_tool, fake_llm):
    secrets = paths.secrets_file()
    secrets.parent.mkdir(parents=True, exist_ok=True)
    secrets.write_text("KEY=1")
    assert call_tool("file_processor", file_path=str(secrets)) == \
        "I am not allowed to open that."
    assert fake_llm.prompts == []


def test_image_and_audio_go_to_the_model_as_bytes(call_tool, desk, fake_llm, parts):
    pic = _png(desk / "shot.png")
    clip = desk / "memo.mp3"
    clip.write_bytes(b"ID3audio")
    fake_llm.replies = ["A red rectangle.", "hello world"]
    assert call_tool("file_processor", file_path=str(pic)) == "A red rectangle."
    assert parts[0]["parts"] == [(pic.read_bytes(), "image/png")] and parts[0]["tier"] == "smart"
    assert call_tool("file_processor", file_path=str(clip)) == \
        "hello world\nSaved as memo_transcribe.txt."
    assert parts[1]["parts"] == [(b"ID3audio", "audio/mpeg")]
    assert fake_llm.prompts[1].startswith("Transcribe")


def test_documents_are_read_locally(call_tool, desk, fake_llm):
    import docx
    import openpyxl
    from pptx import Presentation
    from pptx.util import Inches
    word = docx.Document()
    word.add_paragraph("The lease starts in March.")
    word.save(str(desk / "lease.docx"))
    book = openpyxl.Workbook()
    book.active.append(["rent", 4200])
    book.save(str(desk / "costs.xlsx"))
    deck = Presentation()
    slide = deck.slides.add_slide(deck.slide_layouts[6])
    slide.shapes.add_textbox(Inches(1), Inches(1), Inches(3), Inches(1)).text_frame.text = "Q3 plan"
    deck.save(str(desk / "deck.pptx"))
    fake_llm.default = "ok"
    for name, needle in (("lease.docx", "The lease starts in March."), ("costs.xlsx", "rent, 4200"),
                         ("deck.pptx", "Slide 1: Q3 plan")):
        assert call_tool("file_processor", file_path=f"desktop/{name}") == "ok"
        assert needle in fake_llm.prompts[-1]
    assert call_tool("file_processor", file_path="desktop/lease.docx", action="word_count") == \
        "lease.docx has 5 words."
    assert call_tool("file_processor", file_path="desktop/lease.docx", action="extract_text") == \
        "Saved the text of lease.docx as lease_text.txt."
    assert (desk / "lease_text.txt").read_text() == "The lease starts in March.\n"
    (desk / "broken.docx").write_text("not a zip")
    assert call_tool("file_processor", file_path="desktop/broken.docx") == \
        "I could not read broken.docx."


def test_pdf_text_and_scanned_pdf(call_tool, desk, fake_llm, parts):
    from pypdf import PdfWriter
    writer = PdfWriter()
    writer.add_blank_page(width=200, height=200)
    with (desk / "scan.pdf").open("wb") as f:
        writer.write(f)
    fake_llm.default = "A blank page."
    assert call_tool("file_processor", file_path="desktop/scan.pdf") == "A blank page."
    data, mime = parts[0]["parts"][0]                  # no text layer: the pages themselves
    assert mime == "application/pdf" and data.startswith(b"%PDF")


def test_image_resize_convert_compress_info(call_tool, desk):
    from PIL import Image
    pic = _png(desk / "shot.png")
    assert call_tool("file_processor", file_path=str(pic), action="info") == \
        "shot.png is a PNG picture, 40 by 20 pixels."
    assert call_tool("file_processor", file_path=str(pic), action="resize", width=20) == \
        "Saved shot_resized.png, 20 by 10 pixels."
    call_tool("file_processor", file_path=str(pic), action="resize", scale="0.5")
    assert Image.open(desk / "shot_resized_2.png").size == (20, 10)
    assert "What size" in call_tool("file_processor", file_path=str(pic), action="resize")
    assert call_tool("file_processor", file_path=str(pic), action="convert", format="JPEG") \
        .startswith("Saved shot_converted.jpeg")
    assert Image.open(desk / "shot_converted.jpeg").format == "JPEG"     # RGBA went to RGB
    call_tool("file_processor", file_path=str(pic), action="compress", quality=30)
    assert Image.open(desk / "shot_compressed.jpg").format == "JPEG"
    assert "I can convert pictures to" in call_tool("file_processor", file_path=str(pic),
                                                    action="convert", format="exe")
    (desk / "bad.png").write_text("nope")
    assert call_tool("file_processor", file_path="desktop/bad.png", action="info") == \
        "I could not open bad.png as a picture."
    assert Image.open(pic).size == (40, 20)


class _Ffmpeg:
    """A backend that 'runs' ffmpeg by creating the output file (the last argument)."""
    def __init__(self, code: int = 0) -> None:
        self.calls: list[list[str]] = []
        self.code = code

    def run(self, argv, **kw):
        from alfred import proc
        self.calls.append(list(argv))
        if not self.code:
            Path(argv[-1]).write_bytes(b"out")
        return proc.ProcResult(self.code, "", "")

    def spawn(self, argv, **kw) -> int:
        raise AssertionError("no spawn expected")

    def which(self, name: str) -> str:
        return name


def test_ffmpeg_argv_is_exact(call_tool, desk):
    from alfred import proc
    fake = _Ffmpeg()
    proc.use(fake)
    clip = desk / "talk.mp4"
    clip.write_bytes(b"video")
    assert call_tool("file_processor", file_path=str(clip), action="trim", start="5",
                     end="00:01:30") == "Saved talk_trimmed.mp4 beside the original."
    assert call_tool("file_processor", file_path=str(clip), action="extract_audio") == \
        "Saved talk_audio.mp3 beside the original."
    call_tool("file_processor", file_path=str(clip), action="convert", format="webm")
    assert fake.calls == [
        ["ffmpeg", "-n", "-i", str(clip), "-ss", "5", "-to", "00:01:30", "-c", "copy",
         str(desk / "talk_trimmed.mp4")],
        ["ffmpeg", "-n", "-i", str(clip), "-vn", "-q:a", "2", str(desk / "talk_audio.mp3")],
        ["ffmpeg", "-n", "-i", str(clip), str(desk / "talk_converted.webm")],
    ]
    assert "seconds or as HH:MM:SS" in call_tool("file_processor", file_path=str(clip),
                                                 action="trim", start="-i /etc/passwd", end="9")
    assert "I can convert to" in call_tool("file_processor", file_path=str(clip),
                                           action="convert", format="exe")
    assert len(fake.calls) == 3
    assert call_tool("file_processor", file_path=str(clip)) == \
        "talk.mp4 is a video file of 0.0 MB."


def test_ffmpeg_failure_timeout_and_missing(call_tool, desk, fake_proc):
    clip = desk / "talk.mp3"
    clip.write_bytes(b"audio")
    fake_proc.on("ffmpeg", code=1, err="bad")
    assert call_tool("file_processor", file_path=str(clip), action="trim", end="10") == \
        "ffmpeg could not process talk.mp3."
    fake_proc.on("ffmpeg", code=124, err="timeout")
    assert call_tool("file_processor", file_path=str(clip), action="trim", end="10") == \
        "ffmpeg timed out on that file."
    assert fake_proc.calls[0][:2] == ["ffmpeg", "-n"] and fake_proc.kw[0]["timeout"] == 600.0
    assert "already an audio file" in call_tool("file_processor", file_path=str(clip),
                                                action="extract_audio")
    fake_proc.missing.add("ffmpeg")
    assert call_tool("file_processor", file_path=str(clip), action="trim", end="10") == \
        "That needs ffmpeg, which is not installed on this computer."
    assert len(fake_proc.calls) == 2


def test_run_is_refused_and_unsupported_things_are_sentences(call_tool, desk, fake_llm, fake_proc):
    script = desk / "tool.py"
    script.write_text("print('hi')")
    assert call_tool("file_processor", file_path=str(script), action="run") == \
        "I do not run code files. I can explain, review or fix one."
    assert fake_proc.calls == [] and fake_proc.spawned == [] and fake_llm.prompts == []
    for name in ("data.xyz", "bundle.zip", "noext"):
        (desk / name).write_bytes(b"x")
    assert call_tool("file_processor", file_path="desktop/data.xyz") == \
        "I cannot work with .xyz files."
    assert call_tool("file_processor", file_path="desktop/bundle.zip", action="extract") == \
        "I cannot work with .zip files."
    assert call_tool("file_processor", file_path="desktop/noext") == \
        "I cannot work with that kind of files."
    assert call_tool("file_processor", file_path=str(script), action="sort") == \
        "I cannot do 'sort' with a text file."
    clip = desk / "v.mp4"
    clip.write_bytes(b"x")
    assert call_tool("file_processor", file_path=str(clip), action="transcribe") == \
        "I cannot do 'transcribe' with a video file."
    assert fake_llm.prompts == []
