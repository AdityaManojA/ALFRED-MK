"""Image tools: show a reference picture from the web or a local file."""
from __future__ import annotations

import hashlib
import os
import re
import threading
import time
from pathlib import Path
from urllib.parse import urlparse

from alfred import guard, net, paths
from alfred.bus import CloseImage, ShowImage
from alfred.tools import S, ToolContext, ToolError, ToolResult, arg_str, tool

SEARCH_URL = "https://api.openverse.org/v1/images"
SEARCH_LIMIT = 8
SEARCH_TIMEOUT_S = 6.0
FETCH_TIMEOUT_S = 8.0
FETCH_MAX_BYTES = 15 * 1024 * 1024
CACHE_FILES = 60
LOAD_BUDGET_S = 20.0     # all candidates together: stays under the 30 s tool timeout
_clock = time.monotonic
_EXTS = (".png", ".jpg", ".jpeg", ".webp", ".bmp", ".gif")
_lock = threading.Lock()
_deck: list[dict] = []        # candidates of the last search: {"url", "caption"}
_at = [0]


def _kind(data: bytes) -> str:
    """File extension for image bytes, '' when they are not an image we show."""
    if data.startswith(b"\xff\xd8\xff"):
        return ".jpg"
    if data.startswith(b"\x89PNG\r\n\x1a\n"):
        return ".png"
    if data[:6] in (b"GIF87a", b"GIF89a"):
        return ".gif"
    if data.startswith(b"BM"):
        return ".bmp"
    if data[:4] == b"RIFF" and data[8:12] == b"WEBP":
        return ".webp"
    return ""


def _fetch(url: str) -> Path | None:
    """The cached file for an image URL; None when it cannot be had or is not an image."""
    folder = paths.cache_dir() / "images"
    stem = hashlib.sha256(url.encode()).hexdigest()[:16]
    for old in folder.glob(stem + ".*"):
        return old
    if urlparse(url).scheme not in ("http", "https"):
        return None
    try:
        data = net.get_bytes(url, timeout=FETCH_TIMEOUT_S, max_bytes=FETCH_MAX_BYTES)
    except net.NetError:
        return None
    ext = _kind(data)
    if not ext:
        return None
    try:
        folder.mkdir(parents=True, exist_ok=True)
        kept = sorted(folder.iterdir(), key=lambda p: p.stat().st_mtime)
        for stale in kept[:max(0, len(kept) - CACHE_FILES + 1)]:
            stale.unlink(missing_ok=True)
        target = folder / (stem + ext)
        part = folder / f".{stem}.{os.getpid()}.part"      # dot first: never a cache hit
        part.write_bytes(data)
        os.replace(part, target)
    except OSError:      # full or read-only disk: same as an image that did not load
        return None
    return target


def _shown(ctx: ToolContext, path: Path, caption: str, index: int, total: int) -> ToolResult:
    ctx.bus.publish(ShowImage(str(path), caption, index, total))
    place = f"Image {index + 1} of {total}" if total > 1 else "Image"
    ctx.toast(f"{place}: {caption}")
    return ToolResult(f"Showing {place.lower()}.", silent=True)


def _step(ctx: ToolContext, start: int, direction: int) -> ToolResult | None:
    """Show the first candidate that loads, walking from start; None when none does."""
    total, give_up = len(_deck), _clock() + LOAD_BUDGET_S
    for hop in range(total):
        if ctx.cancel.is_set() or _clock() > give_up:
            break
        index = (start + hop * direction) % total
        path = _fetch(_deck[index]["url"])
        if path is not None:
            _at[0] = index
            return _shown(ctx, path, _deck[index]["caption"], index, total)
    return None


def _local(ctx: ToolContext, raw: str) -> ToolResult:
    path = guard.check_read(raw)
    if not path.is_file():
        raise ToolError("I could not find that image file.")
    try:
        if path.stat().st_size > FETCH_MAX_BYTES:
            raise ToolError("That image is too large to show.")
        with path.open("rb") as handle:
            head = handle.read(16)
    except OSError:
        raise ToolError("I could not open that image file.") from None
    if not _kind(head):
        raise ToolError("That file is not an image I can show.")
    _deck.clear()
    return _shown(ctx, path, path.name, 0, 1)


def _search(ctx: ToolContext, query: str) -> ToolResult:
    data = net.get_json(SEARCH_URL, params={"q": query, "page_size": SEARCH_LIMIT},
                        timeout=SEARCH_TIMEOUT_S)
    rows = data.get("results") if isinstance(data, dict) else None
    found = []
    for row in (rows or [])[:SEARCH_LIMIT]:
        if isinstance(row, dict) and row.get("url"):
            url = str(row["url"])
            creator = " ".join(str(row.get("creator") or "").split())[:60]
            credit = f" by {creator}" if creator else ""
            found.append({"url": url, "caption": f"{urlparse(url).hostname or 'web'}{credit}"})
    if not found:
        raise ToolError(f"I could not find an image of {query}.")
    return _open_deck(ctx, found, query)


def _open_deck(ctx: ToolContext, found: list[dict], query: str) -> ToolResult:
    _deck[:] = found
    result = _step(ctx, 0, 1)
    if result is None:
        _deck.clear()
        raise ToolError(f"I could not load an image of {query}.")
    return result


@tool(
    name="show_image",
    description="Shows a reference picture on screen, cycles through the other matches, or "
                "closes the picture. Use action='search' with a query for 'show me a picture "
                "of X', 'next' for another one, 'prev' for the one before, 'close' to close "
                "it. A local file path is opened as it is.",
    params={"action": S("search | next | prev | close"),
            "query": S("What to look for, e.g. 'Tesla Cybertruck', or a local path"),
            "path": S("Explicit local image file path")},
)
def show_image(args: dict, ctx: ToolContext) -> ToolResult:
    action = arg_str(args, "action", "search").lower()
    action = {"cycle": "next", "previous": "prev"}.get(action, action)
    path, query = arg_str(args, "path"), arg_str(args, "query")
    with _lock:
        if action == "close":
            _deck.clear()
            ctx.bus.publish(CloseImage())
            return ToolResult("Image closed.", silent=True)
        # The model often repeats the query with 'next': an open search always cycles.
        if action in ("next", "prev") and (_deck or not (path or query)):
            if not _deck:
                raise ToolError("There is no image search open.")
            if len(_deck) == 1:
                raise ToolError("That is the only image I found.")
            direction = 1 if action == "next" else -1
            result = _step(ctx, _at[0] + direction, direction)
            if result is None:
                raise ToolError("I could not load another image.")
            return result
        if not path and query.lower().startswith(("http://", "https://")):
            host = urlparse(query).hostname or "web"
            return _open_deck(ctx, [{"url": query, "caption": host}], "that")
        if (path or query[:1] in ("~", "/") or re.match(r"[A-Za-z]:[\\/]", query)
                or query.lower().endswith(_EXTS)):
            return _local(ctx, path or query)
        if not query:
            raise ToolError("Tell me what picture to look for.")
        return _search(ctx, query)


@tool(
    name="show_image_popup",
    description="Shows a local image file on screen. Use when the user names an image file "
                "to display.",
    params={"image_path": S("Path to the image file to display")},
    required=["image_path"],
    scheduling="WHEN_IDLE",
)
def show_image_popup(args: dict, ctx: ToolContext) -> ToolResult:
    with _lock:
        return _local(ctx, arg_str(args, "image_path"))
