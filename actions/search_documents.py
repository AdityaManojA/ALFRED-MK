"""Find files by the words inside them. file_controller finds them by name."""
from __future__ import annotations

import os
import platform
import subprocess
import time
from pathlib import Path

from actions.file_controller import _resolve_path
from core.path_guard import is_safe_path

_DOCS = {".pdf", ".doc", ".docx", ".pages", ".odt", ".rtf", ".txt", ".md", ".xls", ".xlsx", ".numbers", ".csv",
         ".ppt", ".pptx", ".key", ".eml", ".epub", ".html"}
_TEXT = {".txt", ".md", ".csv", ".json", ".html", ".py", ".js", ".ts", ".log", ".rtf", ".tex", ".yaml", ".yml"}
_SKIP = {"node_modules", "__pycache__", "venv", "site-packages", "Library"}
_LIMIT = 10


def _spotlight(words: str, folder: Path) -> list[Path]:
    clean = " ".join(words.replace('"', " ").replace("\\", " ").replace("*", " ").split())
    query = " && ".join(f'kMDItemTextContent == "{w}*"cd' for w in clean.split())
    out = subprocess.run(["mdfind", "-onlyin", str(folder), query], capture_output=True, text=True, timeout=20)
    return [Path(line) for line in out.stdout.splitlines() if line]


def _scan(words: str, folder: Path, seconds: float = 15) -> list[Path]:
    """Plain read of text files. shortcut: no PDFs or Word files off macOS; add file_processor's readers if asked."""
    wanted, hits, stop = words.lower().split(), [], time.monotonic() + seconds
    for root, dirs, files in os.walk(folder):
        dirs[:] = [d for d in dirs if d not in _SKIP and not d.startswith(".")]
        for f in files:
            if time.monotonic() > stop:
                return hits
            path = Path(root, f)
            try:
                if path.suffix.lower() in _TEXT and path.stat().st_size < 2_000_000:
                    text = path.read_text(encoding="utf-8", errors="ignore").lower()
                    if all(w in text for w in wanted):
                        hits.append(path)
            except OSError:
                pass
    return hits


def _in_code_project(path: Path, seen: dict[Path, bool]) -> bool:
    for folder in path.parents:
        if folder not in seen:
            seen[folder] = (folder / ".git").exists()
        if seen[folder]:
            return True
    return False


def search_documents(parameters: dict, player=None) -> str:
    p = parameters or {}
    words = str(p.get("words") or "").strip()
    if not any(c.isalnum() for c in words):
        return "Which words should I look for?"
    folders = [str(p["folder"])] if p.get("folder") else ["documents", "desktop", "downloads"]
    found: list[Path] = []
    for raw in folders:
        folder = _resolve_path(raw)
        if not is_safe_path(folder):
            if not p.get("folder"):      # on Windows, Downloads is out of bounds
                continue
            return f"I am not allowed to look in {folder}."
        if not folder.is_dir():
            if p.get("folder"):
                return f"There is no folder {folder}."
            continue
        found += _spotlight(words, folder) if platform.system() == "Darwin" else _scan(words, folder)

    def changed(path: Path) -> float:
        try:
            return path.stat().st_mtime
        except OSError:
            return 0

    # A folder the user named is searched whole; otherwise source code would bury the documents.
    seen: dict[Path, bool] = {}
    keep = [f for f in dict.fromkeys(found)
            if (p.get("folder") or (f.suffix.lower() in _DOCS and not _in_code_project(f, seen)))
            and is_safe_path(f) and f.is_file() and not _SKIP.intersection(f.parts[len(Path.home().parts):])]
    keep.sort(key=changed, reverse=True)
    if not keep:
        return f"No document contains '{words}'."
    text = "\n".join(str(f) for f in keep[:_LIMIT])
    if player:
        player.show_content(f"Files containing {words}", text)
    more = f" (newest {_LIMIT} of {len(keep)})" if len(keep) > _LIMIT else ""
    return f"Files containing '{words}'{more}:\n{text}"


TOOL = {
    "name": "search_documents",
    "description": (
        "Finds the user's files by the words written INSIDE them ('which document mentions the deposit'). "
        "To find a file by name use file_controller; to open a result, pass its path there."
    ),
    "parameters": {"type": "OBJECT", "properties": {
        "words": {"type": "STRING", "description": "Words the file must contain, all of them."},
        "folder": {"type": "STRING", "description": "Optional folder. Default: Documents, Desktop and Downloads, leaving out code projects."},
    }, "required": ["words"]},
    "handler": search_documents,
}
