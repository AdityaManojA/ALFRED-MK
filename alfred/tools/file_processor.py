"""file_processor: act on a file the user dropped on the window or named."""
from __future__ import annotations

import mimetypes
import re
from pathlib import Path

from alfred import guard, proc, store
from alfred.tools import (B, I, N, S, ToolContext, ToolError, arg_bool, arg_int, arg_num,
                          arg_str, tool)

_KINDS = {
    "image": "jpg jpeg png gif webp bmp tiff",
    "video": "mp4 avi mov mkv wmv flv webm m4v 3gp",
    "audio": "mp3 wav ogg m4a aac flac wma opus",
    "pdf": "pdf", "docx": "docx", "pptx": "pptx", "excel": "xlsx",
    "text": "txt md rst log csv tsv json xml py js ts jsx tsx html css java c cpp cs go rs rb "
            "php swift kt sh bash ps1 lua r m sql yaml yml toml",
}
_PROMPTS = {
    "summarize": "Summarise this in a few clear sentences, then list the key points.",
    "describe": "Describe this image: what it shows, any text in it, and anything notable.",
    "ocr": "Read out all the text in this image exactly as written. Text only.",
    "transcribe": "Transcribe this recording word for word. Text only.",
    "analyze": "Analyse this and give the main findings.",
    "explain": "Explain what this does, in plain language.",
    "review": "Review this and list the problems, most serious first.",
    "fix": "Correct the mistakes in this and return the corrected version only.",
    "reformat": "Reformat this cleanly and return the result only.",
    "to_bullet": "Turn this into short bullet points.",
    "translate_hint": "Translate this as the instruction says and return the translation only.",
}
_DEFAULT = {"image": "describe", "audio": "transcribe", "video": "info"}
_PIL_FORMATS = {"jpg": "JPEG", "jpeg": "JPEG", "png": "PNG", "webp": "WEBP", "bmp": "BMP",
                "tiff": "TIFF"}
_MEDIA_FORMATS = ("mp3", "wav", "m4a", "flac", "ogg", "mp4", "mov", "mkv", "webm")
_TIME = re.compile(r"^\d+(\.\d+)?$|^\d{1,2}:\d{2}(:\d{2})?(\.\d+)?$")
_TEXT_CAP = 40_000
_PART_CAP = 20_000_000      # inline request limit of the model
_SAY_CAP = 500


def _kind(path: Path) -> str:
    ext = path.suffix.lower().lstrip(".")
    return next((k for k, exts in _KINDS.items() if ext in exts.split()), "")


def _out(src: Path, suffix: str, ext: str) -> Path:
    """A free '<stem>_<suffix><ext>' beside the source, checked against the path policy."""
    for n in range(1, 100):
        p = src.with_name(f"{src.stem}_{suffix}{'' if n == 1 else f'_{n}'}{ext}")
        if not p.exists():
            return guard.check_write(p)
    raise ToolError("There are too many earlier results beside that file.")


def _text(src: Path, kind: str, cap: int) -> str:
    """The readable text of a document, at most cap characters."""
    if kind == "pdf":
        try:
            import pdfplumber
            with pdfplumber.open(str(src)) as pdf:
                pages = [page.extract_text() or "" for page in pdf.pages]
        except Exception:
            from pypdf import PdfReader
            pages = [page.extract_text() or "" for page in PdfReader(str(src)).pages]
        text = "\n".join(pages)
    elif kind == "docx":
        import docx
        text = "\n".join(p.text for p in docx.Document(str(src)).paragraphs)
    elif kind == "pptx":
        from pptx import Presentation
        text = "\n".join(
            f"Slide {i}: " + " ".join(s.text_frame.text for s in slide.shapes if s.has_text_frame)
            for i, slide in enumerate(Presentation(str(src)).slides, 1))
    elif kind == "excel":
        import openpyxl
        book = openpyxl.load_workbook(str(src), read_only=True, data_only=True)
        text = "\n".join(
            f"[{sheet.title}]\n" + "\n".join(
                ", ".join("" if c is None else str(c) for c in row)
                for row in sheet.iter_rows(max_row=200, values_only=True))
            for sheet in book.worksheets)
        book.close()
    else:
        with src.open("rb") as f:
            text = f.read(cap * 4).decode("utf-8", errors="ignore")
    return text.strip()[:cap]


def _document(src: Path, kind: str, cap: int = _TEXT_CAP) -> str:
    try:
        return _text(src, kind, cap)
    except Exception as e:  # a damaged or password-protected document
        raise ToolError(f"I could not read {src.name}.") from e


def _ask(ctx: ToolContext, src: Path, kind: str, action: str, instruction: str,
         save: bool) -> str:
    """Build the prompt, call the model with the file's text or bytes, maybe save."""
    prompt = f"{_PROMPTS.get(action, '')} {instruction}".strip()
    parts: list[tuple[bytes, str]] = []
    body = "" if kind in ("image", "audio") else _document(src, kind)
    if body:
        prompt = f"{prompt}\n\nFile: {src.name}\n\n{body}"
    elif kind in ("image", "audio", "pdf"):     # a PDF without a text layer goes as pages
        if src.stat().st_size > _PART_CAP:
            raise ToolError(f"{src.name} is too large for me to read in one go.")
        mime = mimetypes.guess_type(src.name)[0] or f"{kind}/{src.suffix.lstrip('.').lower()}"
        parts = [(src.read_bytes(), mime)]
    else:
        raise ToolError(f"{src.name} has no text in it.")
    answer = ctx.services.need("llm").text(prompt, tier="smart", parts=parts, timeout_s=120.0,
                                           default="").strip()
    if not answer:
        raise ToolError(f"I could not get an answer about {src.name} just now.")
    whole = action in ("fix", "reformat", "translate_hint", "ocr", "transcribe")
    if not save or (len(answer) <= _SAY_CAP and not whole):
        return answer
    out = _out(src, action or "result", src.suffix if whole and kind == "text" else ".txt")
    store.atomic_write_text(out, answer + "\n")
    if len(answer) <= _SAY_CAP:
        return f"{answer}\nSaved as {out.name}."
    return f"{answer[:_SAY_CAP].rsplit(' ', 1)[0]} ... The full text is saved as {out.name}."


def _image(src: Path, action: str, args: dict) -> str:
    from PIL import Image
    try:
        img = Image.open(src)
        img.load()
    except Exception as e:
        raise ToolError(f"I could not open {src.name} as a picture.") from e
    if action == "info":
        return f"{src.name} is a {img.format} picture, {img.width} by {img.height} pixels."
    fmt = arg_str(args, "format").lower().lstrip(".")
    if action == "resize":
        scale, w, h = arg_num(args, "scale"), arg_int(args, "width"), arg_int(args, "height")
        if scale > 0:
            w, h = round(img.width * scale), round(img.height * scale)
        elif w > 0 or h > 0:        # one side given: keep the proportions
            w = w or round(img.width * h / img.height)
            h = h or round(img.height * w / img.width)
        if not (0 < w <= 20_000 and 0 < h <= 20_000):
            raise ToolError("What size should it be? Give a width, a height or a scale.")
        img, out = img.resize((w, h), Image.LANCZOS), _out(src, "resized", src.suffix)
    elif action == "compress":
        out, fmt = _out(src, "compressed", ".jpg"), "jpg"
    else:
        if fmt not in _PIL_FORMATS:
            raise ToolError(f"I can convert pictures to {', '.join(sorted(set(_PIL_FORMATS)))}.")
        out = _out(src, "converted", f".{fmt}")
    kind = _PIL_FORMATS.get(fmt or src.suffix.lower().lstrip("."), "PNG")
    if kind == "JPEG" and img.mode != "RGB":    # JPEG has no transparency
        img = img.convert("RGB")
    quality = max(1, min(arg_int(args, "quality", 70 if action == "compress" else 90), 100))
    img.save(out, kind, **({"quality": quality} if kind in ("JPEG", "WEBP") else {}))
    return f"Saved {out.name}, {img.width} by {img.height} pixels."


def _media(src: Path, kind: str, action: str, args: dict) -> str:
    ffmpeg = proc.which("ffmpeg")
    if not ffmpeg:
        raise ToolError("That needs ffmpeg, which is not installed on this computer.")
    if action == "trim":
        start, end = arg_str(args, "start", "0") or "0", arg_str(args, "end")
        if not _TIME.match(start) or not _TIME.match(end):
            raise ToolError("Give the start and end as seconds or as HH:MM:SS.")
        out = _out(src, "trimmed", src.suffix)
        argv = [ffmpeg, "-n", "-i", str(src), "-ss", start, "-to", end, "-c", "copy", str(out)]
    elif action == "extract_audio":
        if kind != "video":
            raise ToolError(f"{src.name} is already an audio file.")
        out = _out(src, "audio", ".mp3")
        argv = [ffmpeg, "-n", "-i", str(src), "-vn", "-q:a", "2", str(out)]
    else:
        fmt = arg_str(args, "format").lower().lstrip(".")
        if fmt not in _MEDIA_FORMATS:
            raise ToolError(f"I can convert to {', '.join(_MEDIA_FORMATS)}.")
        out = _out(src, "converted", f".{fmt}")
        argv = [ffmpeg, "-n", "-i", str(src), str(out)]
    result = proc.run(argv, timeout=600.0)
    if not result.ok or not out.exists():
        raise ToolError("ffmpeg timed out on that file." if result.code == 124 else
                        f"ffmpeg could not process {src.name}.")
    return f"Saved {out.name} beside the original."


@tool(
    name="file_processor",
    description="Acts on a file the user dropped on the window or named: summarise, explain "
                "or fix documents (PDF, Word, slides, sheets, text, code), describe or read "
                "pictures, resize, compress or convert them, transcribe audio, trim or "
                "convert audio and video. Call it whenever a file was just uploaded and the "
                "user asks something about it. It never runs code.",
    params={
        "file_path": S("Full path. Leave empty for the file just dropped on the window."),
        "action": S("image: describe | ocr | resize | compress | convert | info. document: "
                    "summarize | extract_text | word_count | analyze | explain | review | fix "
                    "| reformat | to_bullet | translate_hint | info. audio: transcribe | trim "
                    "| convert | info. video: trim | extract_audio | convert | info."),
        "instruction": S("What the user asked for, in their words."),
        "format": S("Target format for convert: mp3, png, jpg, webp, mp4."),
        "width": I("Picture width in pixels for resize."),
        "height": I("Picture height in pixels for resize."),
        "scale": N("Resize factor, e.g. 0.5."),
        "quality": I("Picture quality 1-100 for compress."),
        "start": S("Trim start: seconds or HH:MM:SS."),
        "end": S("Trim end: seconds or HH:MM:SS."),
        "timestamp": S("Unused."),
        "column": S("Unused."),
        "value": S("Unused."),
        "condition": S("Unused."),
        "ascending": B("Unused."),
        "save": B("Save a long result beside the file. Default true."),
        "destination": S("Unused."),
    },
    blocking=False,
    timeout_s=660.0,
)
def file_processor(args: dict, ctx: ToolContext) -> str:
    raw = arg_str(args, "file_path") or ctx.attached_file
    if not raw:
        raise ToolError("Which file? Drop one on the window or give me its path.")
    src = guard.check_read(raw)
    if not src.is_file():
        raise ToolError(f"I cannot find the file {src.name}.")
    kind = _kind(src)
    if not kind:
        raise ToolError(f"I cannot work with {src.suffix or 'that kind of'} files.")
    instruction = arg_str(args, "instruction")
    action = arg_str(args, "action").lower().replace(" ", "_") or (
        "" if instruction else _DEFAULT.get(kind, "summarize"))
    if action == "run":
        raise ToolError("I do not run code files. I can explain, review or fix one.")
    document = kind not in ("image", "audio", "video")
    if action == "info" and kind != "image":
        size = src.stat().st_size
        return f"{src.name} is a {kind} file of {size / 1e6:.1f} MB."
    if kind == "image" and action in ("resize", "compress", "convert", "info"):
        return _image(src, action, args)
    if kind in ("audio", "video") and action in ("trim", "extract_audio", "convert"):
        return _media(src, kind, action, args)
    if document and action in ("extract_text", "word_count"):
        text = _document(src, kind, 5_000_000)
        if action == "word_count":
            return f"{src.name} has {len(text.split())} words."
        out = _out(src, "text", ".txt")
        store.atomic_write_text(out, text + "\n")
        return f"Saved the text of {src.name} as {out.name}."
    allowed = {"image": ("describe", "ocr", "analyze"), "audio": ("transcribe",), "video": ()}
    if action in allowed.get(kind, _PROMPTS) or (not action and kind != "video"):
        return _ask(ctx, src, kind, action, instruction, arg_bool(args, "save", True))
    raise ToolError(f"I cannot do '{action or 'that'}' with a {kind} file.")
