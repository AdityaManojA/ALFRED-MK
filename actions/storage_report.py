"""What fills the disk: free space, the biggest files and exact duplicates in a folder. Only looks, deletes nothing."""
from __future__ import annotations

import hashlib
import os
import shutil
import time
from collections import defaultdict
from pathlib import Path

from actions.file_controller import _resolve_path
from core.path_guard import is_safe_path

_SKIP = {"node_modules", "Library", "site-packages", "AppData"}
_MIN_DUPLICATE = 1_000_000


def _size(n: float) -> str:
    for unit in ("bytes", "KB", "MB", "GB"):
        if n < 1000:
            return f"{n:.0f} {unit}" if unit in ("bytes", "KB") else f"{n:.1f} {unit}"
        n /= 1000
    return f"{n:.1f} TB"


def _digest(path: Path, stop: float) -> str | None:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        while chunk := f.read(1 << 20):
            if time.monotonic() > stop:
                return None
            h.update(chunk)
    return h.hexdigest()


def _look(folder: Path, seconds: float) -> tuple[list, list, int, bool]:
    """([(size, path)] biggest first, [[same files]], total bytes, finished in time)."""
    stop, files, done = time.monotonic() + seconds, [], True
    for root, dirs, names in os.walk(folder):
        dirs[:] = [d for d in dirs if not d.startswith(".") and d not in _SKIP]
        for name in names:
            path = Path(root, name)
            try:
                st = path.lstat()
            except OSError:
                continue
            # A cloud file that is not on this disk takes no space, and reading it would download it.
            if path.is_symlink() or (st.st_size and getattr(st, "st_blocks", 1) == 0):
                continue
            files.append((st.st_size, path))
        if time.monotonic() > stop:
            done = False
            break
    by_size = defaultdict(list)
    for size, path in files:
        if size >= _MIN_DUPLICATE:
            by_size[size].append(path)
    same = defaultdict(list)
    for size in sorted((s for s, ps in by_size.items() if len(ps) > 1), reverse=True):
        for path in by_size[size]:
            try:
                digest = _digest(path, stop)
            except OSError:
                continue
            if digest is None:
                done = False
                break
            same[size, digest].append(path)
        if not done:
            break
    files.sort(key=lambda f: -f[0])
    return files, [(size, ps) for (size, _), ps in same.items() if len(ps) > 1], sum(s for s, _ in files), done


def storage_report(parameters: dict, player=None) -> str:
    folder = _resolve_path(str((parameters or {}).get("folder") or "downloads"))
    if not is_safe_path(folder):
        return f"I am not allowed to look in {folder}."
    if not folder.is_dir():
        return f"There is no folder {folder}."
    disk = shutil.disk_usage(folder)
    files, same, total, done = _look(folder, 25)
    lines = [f"Disk: {_size(disk.free)} free of {_size(disk.total)}.",
             f"{folder.name}: {_size(total)} in {len(files)} files." + ("" if done else " It is large, so I only got through part of it.")]
    if files:
        lines += ["", "Biggest:"] + [f"{_size(s)}  {p.relative_to(folder)}" for s, p in files[:8]]
    if same:
        spare = sum(s * (len(ps) - 1) for s, ps in same)
        lines += ["", f"Exact copies ({_size(spare)} could be freed):"]
        lines += [f"{_size(s)}  " + " = ".join(str(p.relative_to(folder)) for p in ps) for s, ps in same[:8]]
    text = "\n".join(lines)
    if player:
        player.show_content("Storage", text)
    return text


TOOL = {
    "name": "storage_report",
    "description": (
        "Shows free disk space, the biggest files and exact duplicate files in a folder: 'what is filling my disk', "
        "'find duplicates in Downloads'. Deletes nothing; never delete from its list without the user naming the files."
    ),
    "parameters": {"type": "OBJECT", "properties": {
        "folder": {"type": "STRING", "description": "downloads (default), desktop, documents, pictures, videos, home or a path."},
    }},
    "handler": storage_report,
}
