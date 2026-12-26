"""Video service: turns a query or URL into a stream and forwards transport commands."""
from __future__ import annotations

import re
import threading
import time
from pathlib import Path
from typing import Any, Callable

from alfred import AlfredError, guard, log
from alfred.bus import VideoCommand, VideoRequested, VideoState

# Legacy order: one muxed stream first, because one player takes one URL.
YTDLP_FORMAT = ("best[vcodec!=none][acodec!=none]/18/22/"
                "bestvideo[vcodec^=vp9][height<=1080]+bestaudio[acodec=opus]/"
                "bestvideo[vcodec^=avc][height<=1080][ext=mp4]+bestaudio[ext=m4a]/"
                "bestvideo[height<=1080]+bestaudio/best")
DEFAULT_VOLUME = 75
VOLUME_STEP = 10
_log = log.get("services.video")


def clock_text(seconds: float) -> str:
    """75 -> '1:15', 3723 -> '1:02:03'."""
    s = max(0, int(seconds))
    hours = f"{s // 3600}:{s % 3600 // 60:02d}" if s >= 3600 else f"{s // 60}"
    return f"{hours}:{s % 60:02d}"


def _extract(target: str) -> dict:
    """yt-dlp metadata for a URL, or for the first search hit of a query. Blocks."""
    import yt_dlp
    # shortcut: the first hit may be a Short; filter by duration if that annoys.
    query = target if "://" in target else f"ytsearch1:{target}"
    opts = {"format": YTDLP_FORMAT, "noplaylist": True, "quiet": True, "no_warnings": True,
            "socket_timeout": 15, "logger": _log, "js_runtimes": {"deno": {}, "node": {}}}
    with yt_dlp.YoutubeDL(opts) as ydl:
        info = ydl.extract_info(query, download=False) or {}
    if info.get("entries") is not None:
        info = next((e for e in info["entries"] if e), {})
    return info


def _stream(info: dict) -> tuple[str, tuple]:
    src = info
    if not info.get("url"):  # a split video+audio pair came back: take a muxed format instead
        muxed = [f for f in info.get("formats") or [] if f.get("url")
                 and f.get("vcodec") not in (None, "none")
                 and f.get("acodec") not in (None, "none")]
        if not muxed:
            raise AlfredError("I could not find a playable stream for that video.")
        src = muxed[-1]
    return src["url"], tuple(sorted((src.get("http_headers") or {}).items()))


def _reason(error: Exception) -> str:
    lines = str(error).strip().splitlines() or ["unknown error"]
    text = re.sub(r"^(ERROR:\s*)?(\[[^\]]+\]\s*\S+:\s*)?", "", lines[-1]).strip()
    return text[:160].rstrip(".") or "unknown error"


class VideoService:
    """Implements alfred.api.Video. play() blocks on the tool thread; the UI does the playing."""

    def __init__(self, bus: Any, *, extract: Callable[[str], dict] | None = None,
                 clock: Callable[[], float] = time.monotonic) -> None:
        self._bus = bus
        self._extract = extract or _extract
        self._clock = clock
        self._lock = threading.Lock()
        self._gen = 0
        self._last: tuple[VideoState, float] = (VideoState("stopped"), 0.0)
        self._volume = DEFAULT_VOLUME
        self.close = bus.subscribe(VideoState, self._on_state)

    def _on_state(self, event: VideoState) -> None:
        self._last = (event, self._clock())  # one assignment: no lock needed

    def _resolve(self, target: str) -> tuple[str, str, tuple]:
        path = Path(target).expanduser()
        if "://" not in target and path.is_absolute() and path.is_file():
            return guard.check_read(path).as_uri(), path.stem, ()
        try:
            info = self._extract(target)
            if not info:
                raise AlfredError(f"I found no video for {target}.")
            url, headers = _stream(info)
        except AlfredError:
            raise
        except ImportError:
            raise AlfredError("The video resolver yt-dlp is not installed.") from None
        except Exception as e:  # yt-dlp raises its own types for every site failure
            raise AlfredError(f"I could not load that video: {_reason(e)}.") from None
        return url, str(info.get("title") or target), headers

    def play(self, target: str, *, start_s: float = 0.0) -> str:
        target = str(target or "").strip()
        if not target:
            raise AlfredError("What should I play?")
        if not self._bus.has_subscribers(VideoRequested):
            raise AlfredError("The video player is not available right now.")
        with self._lock:
            self._gen += 1
            gen = self._gen
        url, title, headers = self._resolve(target)
        with self._lock:
            if gen != self._gen:  # a newer play() started while this one resolved
                return f"A newer video request replaced {title}."
            self._bus.publish(VideoRequested(url, title, max(0.0, float(start_s)), headers))
        return f"Starting {title}."

    def status(self) -> dict:
        event, at = self._last
        position = event.position_s
        if event.state == "playing":  # the UI reports changes only; the clock fills the gap
            position += self._clock() - at
            if event.duration_s > 0:
                position = min(position, event.duration_s)
        return {"state": event.state, "title": event.title, "position_s": max(0.0, position),
                "duration_s": event.duration_s, "volume": self._volume}

    def _send(self, action: str, value: float = 0.0) -> None:
        self._bus.publish(VideoCommand(action, float(value)))

    def command(self, action: str, value: float = 0.0) -> str:
        action = str(action).strip().lower()
        now = self.status()
        # After the end the player stays loaded (title kept); after a close the title is empty.
        if now["state"] == "error" or (now["state"] == "stopped" and not now["title"]):
            return "No video is loaded."
        if action == "toggle":
            action = "resume" if now["state"] != "playing" else "pause"
        if action == "query_time":
            at, total = now["position_s"], now["duration_s"]
            if total <= 0:
                return f"At {clock_text(at)}."
            return f"At {clock_text(at)} of {clock_text(total)}, {clock_text(total - at)} left."
        if action in ("pause", "resume", "stop", "fullscreen"):
            self._send(action)
            return {"pause": "Pausing the video.", "resume": "Resuming the video.",
                    "stop": "Closing the video.", "fullscreen": "Switching full screen."}[action]
        if action == "replay":
            self._send("seek", 0.0)
            self._send("resume")
            return "Restarting the video."
        if action == "seek":
            self._send("seek", max(0.0, value))
            return f"Jumping to {clock_text(value)}."
        if action == "seek_rel":
            self._send("seek_rel", value)
            return f"Skipping {'back' if value < 0 else 'ahead'} {clock_text(abs(value))}."
        if action in ("volume", "louder", "quieter", "mute", "unmute"):
            if action != "mute" and action != "unmute":
                step = {"louder": VOLUME_STEP, "quieter": -VOLUME_STEP}.get(action)
                self._volume = int(max(0, min(100, self._volume + step if step else value)))
            self._send("volume", 0 if action == "mute" else self._volume)
            return "Video muted." if action == "mute" else f"Video volume {self._volume} percent."
        raise AlfredError(f"I do not know the video command '{action}'.")
