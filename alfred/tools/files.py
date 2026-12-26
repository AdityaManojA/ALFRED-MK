"""File tools: file_controller, search_documents, storage_report, desktop_control."""
from __future__ import annotations

import datetime as dt
import hashlib
import heapq
import os
import shutil
import time
from pathlib import Path
from typing import Iterator

from alfred import guard, net, paths, store
from alfred.tools import I, S, ToolContext, ToolError, arg_bool, arg_int, arg_str, choice, tool

_SKIP = {"node_modules", "__pycache__", "venv", "site-packages", "Library", "AppData"}
_TYPES = {
    "Images": {".jpg", ".jpeg", ".png", ".gif", ".webp", ".bmp", ".tiff", ".svg", ".heic"},
    "Documents": {".pdf", ".doc", ".docx", ".txt", ".md", ".rtf", ".xls", ".xlsx", ".csv",
                  ".ppt", ".pptx", ".pages", ".numbers", ".key"},
    "Videos": {".mp4", ".mov", ".mkv", ".avi", ".webm", ".m4v"},
    "Music": {".mp3", ".wav", ".flac", ".m4a", ".aac", ".ogg"},
    "Archives": {".zip", ".rar", ".tar", ".gz", ".7z", ".bz2", ".xz", ".dmg"},
    "Code": {".py", ".js", ".ts", ".html", ".css", ".json", ".sh", ".java", ".c", ".cpp",
             ".go", ".rs", ".swift", ".yaml", ".yml", ".toml", ".sql"},
}
_LINKS = {".lnk", ".url", ".webloc", ".desktop"}
_TEXT = {".txt", ".md", ".rst", ".log", ".csv", ".tsv", ".json", ".xml", ".html", ".htm",
         ".rtf", ".tex", ".yaml", ".yml", ".ini", ".toml"}
_MAGIC = {b"\xff\xd8": ".jpg", b"\x89PNG": ".png", b"BM": ".bmp", b"RIFF": ".webp"}
_READ_CAP = 3900     # the registry cuts a reply at 4,000; leave room for the note
_TEXT_MAX = 2_000_000
_ACTIONS = ("open", "explore", "list", "create_file", "create_folder", "delete", "move", "copy",
            "rename", "read", "write", "find", "largest", "disk_usage", "organize_desktop",
            "info")


def _size(n: float) -> str:
    if n < 1000:
        return f"{n:.0f} bytes"
    for unit in ("KB", "MB"):
        n /= 1000
        if n < 1000:
            return f"{n:.1f} {unit}"
    return f"{n / 1000:.1f} GB"


def _walk(root: Path, state: dict, budget_s: float = 10.0,
          max_files: int = 50_000) -> Iterator[os.DirEntry]:
    """Files under root. Skips hidden and dependency folders and symlinks. Sets
    state['cut'] when the time or file budget ends the walk early."""
    deadline, seen, todo = time.monotonic() + budget_s, 0, [str(root)]
    while todo:
        try:
            entries = sorted(os.scandir(todo.pop()), key=lambda e: e.name)
        except OSError:
            continue
        for e in entries:
            if e.name.startswith(".") or e.is_symlink():
                continue
            if e.is_dir():
                if e.name not in _SKIP:
                    todo.append(e.path)
                continue
            seen += 1
            if seen > max_files or time.monotonic() > deadline:
                state["cut"] = True
                return
            yield e


def _existing(p: Path) -> Path:
    if not p.exists():
        raise ToolError(f"I cannot find {p.name}.")
    return p


def _mutable(p: Path) -> Path:
    """A path that may be moved, renamed or sent to the Trash."""
    p = _existing(guard.check_write(p))
    if guard.is_protected_root(p):
        raise ToolError(f"{p.name} is a protected folder. I will not move or delete it.")
    return p


def _free(p: Path) -> Path:
    if p.exists():
        raise ToolError(f"{p.name} already exists there.")
    return p


def _move_all(pairs: list[tuple[Path, Path]], label: str) -> int:
    """Move every (source, target) whose target is free; ONE undo entry for the batch."""
    done: list[tuple[Path, Path]] = []
    made: list[Path] = []
    for src, dst in pairs:
        if dst.exists():
            continue
        if not dst.parent.exists():
            dst.parent.mkdir(parents=True)
            made.append(dst.parent)
        shutil.move(str(src), str(dst))
        done.append((src, dst))

    def undo() -> str:
        back = 0
        for src, dst in reversed(done):
            if dst.exists() and not src.exists():
                shutil.move(str(dst), str(src))
                back += 1
        for folder in made:
            if not any(folder.iterdir()):
                folder.rmdir()
        return f"Moved {back} item{'' if back == 1 else 's'} back."
    if done:
        store.push_undo(label, undo)
    return len(done)


def _trash_undo(ctx: ToolContext, p: Path, label: str) -> None:
    """Undo for something this tool made: it goes to the Trash, never a hard delete."""
    def undo() -> str:
        if p.exists():
            ctx.platform.trash(str(p))
        return f"Moved {p.name} to the Trash."
    store.push_undo(label, undo)


def _write(ctx: ToolContext, p: Path, content: str, append: bool) -> str:
    if p.is_dir():
        raise ToolError("What should the file be called?")
    if not p.exists():
        store.atomic_write_text(p, content)
        _trash_undo(ctx, p, f"create {p.name}")
        return f"Created {p.name} in {p.parent.name}."
    if append:
        try:
            content = p.read_text(encoding="utf-8") + content
        except UnicodeDecodeError:
            raise ToolError(f"{p.name} is not a text file.") from None
    backup = paths.cache_dir() / "undo" / f"{time.time_ns()}-{p.name}"
    backup.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(p, backup)
    store.atomic_write_text(p, content)

    def undo() -> str:
        shutil.move(str(backup), str(p))
        return f"Restored the previous {p.name}."
    store.push_undo(f"write {p.name}", undo)
    return f"{'Added to' if append else 'Replaced'} {p.name}. The old version can be undone."


def _loose(desk: Path) -> list[Path]:
    if not desk.is_dir():
        return []
    return [p for p in sorted(desk.iterdir()) if p.is_file() and not p.name.startswith(".")
            and p.suffix.lower() not in _LINKS]


def _kind(p: Path) -> str:
    return next((n for n, exts in _TYPES.items() if p.suffix.lower() in exts), "Others")


def _organize(mode: str) -> str:
    desk = guard.check_write("desktop")
    archive = f"Desktop Archive {dt.date.today().isoformat()}"
    pairs = []
    for p in _loose(desk):
        folder = (archive if mode == "clean" else _kind(p) if mode == "by_type" else
                  dt.date.fromtimestamp(p.stat().st_mtime).strftime("%Y-%m"))
        pairs.append((p, desk / folder / p.name))
    n = _move_all(pairs, "clean the Desktop" if mode == "clean" else "organize the Desktop")
    if not n:
        return "There are no loose files on the Desktop to move."
    where = f"into {archive}" if mode == "clean" else "into folders"
    return f"Moved {n} file{'' if n == 1 else 's'} on the Desktop {where}. It can be undone."


def _listing(ctx: ToolContext, p: Path) -> str:
    if not p.is_dir():
        raise ToolError(f"{p.name} is not a folder.")
    items = sorted((e for e in p.iterdir() if not e.name.startswith(".")),
                   key=lambda e: (e.is_file(), e.name.lower()))
    if not items:
        return f"{p.name} is empty."
    lines = [f"{e.name}/" if e.is_dir() else f"{e.name} ({_size(e.stat().st_size)})"
             for e in items[:50]]
    more = f"\nand {len(items) - 50} more" if len(items) > 50 else ""
    text = f"{p.name} has {len(items)} items:\n" + "\n".join(lines) + more
    ctx.show(p.name, text)
    return text


def _search(ctx: ToolContext, root: Path, action: str, name: str, ext: str, count: int) -> str:
    if not root.is_dir():
        raise ToolError(f"{root.name} is not a folder.")
    state: dict = {}
    files = _walk(root, state)

    def cut() -> str:       # read after the walk has run
        return " I stopped early; the folder is very large." if state.get("cut") else ""
    if action == "largest":
        top = heapq.nlargest(max(1, min(count or 10, 50)),
                             ((e.stat(follow_symlinks=False).st_size, e.path) for e in files))
        if not top:
            return f"There are no files in {root.name}."
        text = f"Largest files in {root.name}:\n" + "\n".join(
            f"{Path(path).name} ({_size(size)}) in {Path(path).parent.name}"
            for size, path in top) + cut()
        ctx.show("Largest files", text)
        return text
    ext = ext.lower() and "." + ext.lower().lstrip(".")
    if not name and not ext:
        raise ToolError("What file should I look for?")
    limit, found = max(1, min(count or 20, 50)), []
    for e in files:
        if name.lower() in e.name.lower() and (not ext or e.name.lower().endswith(ext)):
            found.append(e.path)
            if len(found) >= limit:
                break
    if not found:
        return f"I found no matching file in {root.name}.{cut()}"
    text = f"Found {len(found)} in {root.name}:\n" + "\n".join(found) + cut()
    ctx.show("Files found", text)
    return text


def _disk(p: Path) -> str:
    usage = shutil.disk_usage(p if p.exists() else Path.home())
    return (f"{_size(usage.free)} free of {_size(usage.total)}, "
            f"{usage.used / usage.total:.0%} used.")


@tool(
    name="file_controller",
    description="Works with the user's files and folders by name: open, show in the file "
                "manager, list, create, move, copy, rename, read or write text, find by "
                "name, largest files, free space. Delete moves to the Trash. To search "
                "inside documents use search_documents.",
    params={
        "action": S("open | explore | list | create_file | create_folder | delete | move | "
                    "copy | rename | read | write | find | largest | disk_usage | "
                    "organize_desktop | info"),
        "path": S("File or folder path, or a shortcut: desktop, downloads, documents, "
                  "pictures, music, videos, home, also 'documents/sub/file.txt'. "
                  "Default desktop."),
        "destination": S("Target folder or path for move and copy."),
        "new_name": S("New name for rename."),
        "content": S("Text for create_file and write."),
        "name": S("File name inside path; for find, the part of the name to look for."),
        "extension": S("For find, e.g. .pdf"),
        "count": I("How many results for find and largest."),
    },
    required=["action"],
)
def file_controller(args: dict, ctx: ToolContext) -> str:
    action = choice(args, "action", _ACTIONS)
    name = arg_str(args, "name")
    base = guard.resolve(arg_str(args, "path") or "desktop")
    if action == "organize_desktop":
        return _organize("by_type")
    if action == "disk_usage":
        return _disk(base)
    if action in ("find", "largest"):
        return _search(ctx, guard.check_read(base), action, name, arg_str(args, "extension"),
                       arg_int(args, "count"))
    p = base / name if name else base
    if action in ("open", "explore", "list", "read", "info"):
        p = guard.check_read(p)
        if action == "open" and name and not p.exists():  # a bare name: the usual places
            p = guard.check_read(next(
                (c for c in (guard.resolve(f"{d}/{name}")
                             for d in ("downloads", "desktop", "documents")) if c.exists()), p))
        _existing(p)
        if action == "open":
            ctx.platform.open_path(str(p))
            return f"Opened {p.name}."
        if action == "explore":
            ctx.platform.reveal(str(p))
            return f"Showing {p.name} in the file manager."
        if action == "list":
            return _listing(ctx, p)
        st = p.stat()
        if action == "info":
            when = dt.datetime.fromtimestamp(st.st_mtime).strftime("%d %B %Y, %H:%M")
            what = "a folder" if p.is_dir() else f"a {p.suffix or 'plain'} file, " \
                                                 f"{_size(st.st_size)}"
            return f"{p.name} is {what}, in {p.parent}, last changed {when}."
        if p.is_dir():
            raise ToolError(f"{p.name} is a folder. I can list it instead.")
        with p.open("rb") as f:
            raw = f.read(_READ_CAP * 4)
        if b"\0" in raw:
            raise ToolError(f"{p.name} is not a text file.")
        text = raw.decode("utf-8", errors="ignore")
        cut = st.st_size > len(raw) or len(text) > _READ_CAP
        return text[:_READ_CAP] + ("\n(The file continues.)" if cut else "") or \
            f"{p.name} is empty."
    if action in ("create_file", "write"):
        return _write(ctx, guard.check_write(p), str(args.get("content") or ""),
                      action == "write" and arg_bool(args, "append"))
    if action == "create_folder":
        p = guard.check_write(p)
        if p.exists():
            return f"{p.name} already exists."
        top = next(d for d in (p, *p.parents) if d.parent.exists())
        p.mkdir(parents=True)

        def undo() -> str:
            if any(p.iterdir()):
                return f"{p.name} is no longer empty, so I left it."
            for d in (p, *p.parents):
                d.rmdir()
                if d == top:
                    break
            return f"Removed the folder {p.name}."
        store.push_undo(f"create folder {p.name}", undo)
        return f"Created the folder {p.name}."
    if action == "delete":
        p = _mutable(p)
        ctx.platform.trash(str(p))
        # shortcut: no OS-neutral "put back"; restoring from the Trash stays manual.
        store.push_undo(f"delete {p.name}",
                        lambda: f"{p.name} is in the Trash. Put it back from there.")
        return f"Moved {p.name} to the Trash."
    if action == "rename":
        new = arg_str(args, "new_name")
        if not new or "/" in new or "\\" in new:
            raise ToolError("What should the new name be?")
        p = _mutable(p)
        _move_all([(p, _free(guard.check_write(p.with_name(new))))], f"rename {p.name}")
        return f"Renamed {p.name} to {new}."
    if not arg_str(args, "destination"):
        raise ToolError("Where should it go?")
    dst = guard.check_write(arg_str(args, "destination"))
    dst = _free(dst / p.name if dst.is_dir() else dst)
    if action == "move":
        p = _mutable(p)
        _move_all([(p, dst)], f"move {p.name}")
        return f"Moved {p.name} to {dst.parent.name}."
    p = _existing(guard.check_read(p))
    dst.parent.mkdir(parents=True, exist_ok=True)
    if p.is_dir():
        shutil.copytree(p, dst)
    else:
        shutil.copy2(p, dst)
    _trash_undo(ctx, dst, f"copy {p.name}")
    return f"Copied {p.name} to {dst.parent.name}."


@tool(
    name="search_documents",
    description="Finds the user's files by the words written INSIDE them ('which document "
                "mentions the deposit'). To find a file by name use file_controller; to "
                "open a result, pass its path there.",
    params={
        "words": S("Words the file must contain, all of them."),
        "folder": S("Optional folder. Default: Documents, Desktop and Downloads."),
    },
    required=["words"],
)
def search_documents(args: dict, ctx: ToolContext) -> str:
    words = arg_str(args, "words").lower().split()
    folder = arg_str(args, "folder")
    roots = [guard.check_read(folder)] if folder else [
        guard.resolve(d) for d in ("documents", "desktop", "downloads")]
    state: dict = {}
    hits: list[tuple[float, str]] = []
    # shortcut: plain-text formats only, not PDF or Word; add extraction if users miss it.
    for root in roots:
        for e in _walk(root, state, budget_s=15.0 / len(roots), max_files=20_000):
            try:
                st = e.stat()
                if Path(e.name).suffix.lower() not in _TEXT or st.st_size > _TEXT_MAX:
                    continue
                text = guard.check_read(e.path).read_text(encoding="utf-8",
                                                          errors="ignore").lower()
            except (OSError, ToolError):
                continue
            if all(w in text for w in words):
                hits.append((st.st_mtime, e.path))
    cut = " I ran out of time before reading everything." if state.get("cut") else ""
    said = " ".join(words)
    if not hits:
        return f"No text file mentions {said}.{cut}"
    newest = [path for _, path in sorted(hits, reverse=True)[:10]]
    text = (f"{len(hits)} file{'' if len(hits) == 1 else 's'} mention {said}. "
            f"Newest first:\n" + "\n".join(newest) + cut)
    ctx.show(f"Files containing {said}", text)
    return text


@tool(
    name="storage_report",
    description="Shows free disk space and the biggest folders and files in a folder: "
                "'what is filling my disk', 'what is big in Downloads'. Deletes nothing; "
                "never delete from its list without the user naming the files.",
    params={"folder": S("downloads (default), desktop, documents, pictures, videos, home "
                        "or a path.")},
    once_per_request=True,
)
def storage_report(args: dict, ctx: ToolContext) -> str:
    root = _existing(guard.check_read(arg_str(args, "folder") or "downloads"))
    if not root.is_dir():
        raise ToolError(f"{root.name} is not a folder.")
    state: dict = {}
    total = count = 0
    folders: dict[str, int] = {}
    files: list[tuple[int, str]] = []
    for e in _walk(root, state, budget_s=20.0, max_files=200_000):
        try:
            size = e.stat(follow_symlinks=False).st_size
        except OSError:
            continue
        total, count = total + size, count + 1
        rel = Path(e.path).relative_to(root)
        if len(rel.parts) > 1:
            folders[rel.parts[0]] = folders.get(rel.parts[0], 0) + size
        files.append((size, str(rel)))
    lines = [f"Disk: {_disk(root)}",
             f"{root.name} holds {_size(total)} in {count} file{'' if count == 1 else 's'}."]
    big = heapq.nlargest(5, folders.items(), key=lambda kv: kv[1])
    if big:
        lines.append("Biggest folders: " + ", ".join(f"{n} ({_size(s)})" for n, s in big) + ".")
    if files:
        lines.append("Biggest files: " + ", ".join(
            f"{n} ({_size(s)})" for s, n in heapq.nlargest(5, files)) + ".")
    if state.get("cut"):
        lines.append("I stopped early, so the real totals are higher.")
    text = "\n".join(lines)
    ctx.show("Storage", text)
    return text


def _wallpaper_from_url(url: str) -> Path:
    if not url.lower().startswith(("http://", "https://")):
        raise ToolError("That is not a web address.")
    data = net.get_bytes(url)
    ext = next((e for magic, e in _MAGIC.items() if data.startswith(magic)), "")
    if not ext:
        raise ToolError("That link is not a picture I can use.")
    # kept for good: the OS points at this file for as long as it is the wallpaper
    target = paths.home_root() / "wallpapers" / (hashlib.sha1(url.encode()).hexdigest()[:12] + ext)
    target.parent.mkdir(parents=True, exist_ok=True)
    tmp = target.with_name(f"{target.name}.tmp-{os.getpid()}")
    tmp.write_bytes(data)
    os.replace(tmp, target)
    return target


@tool(
    name="desktop_control",
    description="The Desktop itself: set the wallpaper from a picture file or a link, list "
                "what is on the Desktop, sort loose files into folders, or sweep them into "
                "one dated archive folder. Sorting and sweeping can be undone.",
    params={
        "action": S("wallpaper | wallpaper_url | organize | clean | list | stats"),
        "path": S("Picture file for wallpaper."),
        "url": S("Picture link for wallpaper_url."),
        "mode": S("by_type or by_date for organize."),
        "task": S("Unused."),
    },
    required=["action"],
)
def desktop_control(args: dict, ctx: ToolContext) -> str:
    action = arg_str(args, "action").lower().replace(" ", "_")
    if action in ("wallpaper", "wallpaper_url"):
        url = arg_str(args, "url")
        if url:
            picture = _wallpaper_from_url(url)
        else:
            if not arg_str(args, "path"):
                raise ToolError("Which picture should I use?")
            picture = _existing(guard.check_read(arg_str(args, "path")))
            if picture.suffix.lower() not in set(_MAGIC.values()) | {".jpeg"}:
                raise ToolError("The wallpaper has to be a JPEG, PNG, BMP or WebP picture.")
        ctx.platform.set_wallpaper(str(picture))
        return "The wallpaper is set."
    if action == "organize":
        return _organize(choice(args, "mode", ("by_type", "by_date"), "by_type"))
    if action == "clean":
        return _organize("clean")
    desk = guard.resolve("desktop")
    if action == "list":
        return _listing(ctx, desk)
    if action == "stats":
        loose = _loose(desk)
        kinds: dict[str, int] = {}
        for p in loose:
            kinds[_kind(p)] = kinds.get(_kind(p), 0) + 1
        folders = sum(1 for p in desk.iterdir() if p.is_dir()) if desk.is_dir() else 0
        detail = ", ".join(f"{n} {k.lower()}" for k, n in sorted(kinds.items()))
        return (f"The Desktop has {len(loose)} loose files and {folders} folders"
                + (f": {detail}." if detail else "."))
    return (f"I cannot do '{action}' on the Desktop. I can set the wallpaper, list it, "
            "organize it or clean it.")
