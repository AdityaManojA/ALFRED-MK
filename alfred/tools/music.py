"""Music tools: Spotify playback and the app's own background music."""
from __future__ import annotations

import re
import threading

from alfred import AlfredError
from alfred.tools import (I, S, ToolContext, ToolError, ToolResult, arg_bool, arg_int, arg_str,
                          choice, tool)

QUIET_S = 15.0      # hold app prompts back so nothing is said over the first bars

_SPOTIFY_ACTIONS = {
    "play": "play", "start": "play",
    "pause": "pause", "stop": "pause",
    "resume": "resume", "unpause": "resume",
    "next": "next", "skip_next": "next", "skip": "next",
    "prev": "prev", "previous": "prev", "skip_previous": "prev",
    "queue": "queue", "add_to_queue": "queue",
    "set_volume": "volume", "volume": "volume",
    "get_devices": "devices", "devices": "devices", "list_devices": "devices",
    "shuffle": "shuffle", "set_shuffle": "shuffle",
    "repeat": "repeat", "set_repeat": "repeat",
    "search": "search", "find": "search",
    "current_track": "current", "what_is_playing": "current", "now_playing": "current",
    "close": "close", "exit": "close", "quit": "close", "kill": "close",
    "restore_tron": "restore", "tron_music": "restore", "default_music": "restore",
    "connect": "connect", "authorize": "connect", "login": "connect",
}
_TRANSPORT_SAID = {"pause": "Spotify playback paused.", "resume": "Resuming Spotify playback.",
                   "next": "Skipped to the next track.", "prev": "Back to the previous track."}

_CORE_ACTIONS = {
    **dict.fromkeys(("pause", "stop", "halt", "mute", "turn_off", "off", "disable"), "pause"),
    **dict.fromkeys(("resume", "play", "start", "unpause", "turn_on", "on", "enable"), "play"),
    **dict.fromkeys(("toggle", "toggle_play"), "toggle"),
    **dict.fromkeys(("set_volume", "volume"), "volume"),
    **dict.fromkeys(("next", "skip_next", "skip"), "next"),
    **dict.fromkeys(("prev", "previous", "skip_prev"), "prev"),
    **dict.fromkeys(("status", "info", "what_is_playing"), "status"),
    **dict.fromkeys(("restore_tron", "tron_music", "default_score"), "play"),
}


def _action(args: dict, table: dict[str, str], default: str, what: str, listed: str) -> str:
    raw = arg_str(args, "action", default).lower().replace(" ", "_").replace("-", "_")
    if raw not in table:
        raise ToolError(f"Unknown {what} action '{raw}'. Use one of: {listed}.")
    return table[raw]


def _quiet(text: str) -> ToolResult:
    return ToolResult(text, silent=True, quiet_s=QUIET_S)


def _title(row: dict) -> str:
    name, artist = row.get("name") or "", row.get("artist") or ""
    return f"{name} by {artist}" if artist and artist.lower() != name.lower() else name


def _connect(sp: object, ctx: ToolContext) -> str:
    """The sign-in waits for the browser for up to two minutes: far too long for a
    tool call, so it runs on its own thread and the outcome is spoken later."""
    def run() -> None:
        try:
            ctx.say(sp.connect(), key="spotify_connect")
        except AlfredError as e:
            ctx.say(str(e), key="spotify_connect")
        except Exception:
            ctx.log.exception("spotify sign-in failed")
            ctx.say("The Spotify sign-in failed.", key="spotify_connect")
    threading.Thread(target=run, name="spotify-connect", daemon=True).start()
    return "The Spotify sign-in page is opening in the browser. Approve it there."


@tool(
    name="spotify_control",
    description="Controls Spotify through its Web API: play songs, albums, artists or "
                "playlists, pause, resume, skip, queue, volume, shuffle, repeat, search, list "
                "devices, say what is playing. Requests to play a song or music go here by "
                "default. Needs a Spotify device; when none is active it may open the Spotify "
                "app on this computer.",
    params={
        "action": S("play | pause | resume | next | prev | queue | set_volume | get_devices | "
                    "shuffle | repeat | search | current_track | close | restore_tron "
                    "(default: play)"),
        "query": S("Song name, artist, album, or playlist search query"),
        "search_type": S("track | album | artist | playlist (default: track)"),
        "uri": S("Spotify URI (e.g. spotify:track:..., spotify:album:..., spotify:playlist:...)"),
        "device_id": S("Optional target Spotify device ID"),
        "volume_percent": I("Volume percentage 0 to 100"),
        "state": S("For shuffle: 'true'/'false'. For repeat: 'track'|'context'|'off'"),
    },
    scheduling="WHEN_IDLE",
    repeat=5,
)
def spotify_control(args: dict, ctx: ToolContext) -> "str | ToolResult":
    action = _action(args, _SPOTIFY_ACTIONS, "play", "Spotify",
                     "play, pause, resume, next, prev, queue, set_volume, get_devices, shuffle, "
                     "repeat, search, current_track, close")
    query, uri, device = (arg_str(args, k) for k in ("query", "uri", "device_id"))
    kind = arg_str(args, "search_type", "track").lower()
    core = re.search(r"\b(audio core|tron|background music)\b", query.lower())
    if action == "restore" or (core and action in ("pause", "resume")):
        # the legacy tool also steered the app's own score; that lives in audio_core now
        verb = "pause" if action == "pause" else "play"
        return ctx.services.need("music").command(verb)
    if action == "close":
        ctx.platform.quit_app("Spotify")
        return "Spotify closed."
    sp = ctx.services.extra.get("spotify")
    if sp is None:
        raise ToolError("Spotify is not available right now.")
    if action == "connect":
        return _connect(sp, ctx)
    if action == "play":
        row = sp.play(query=query, uri=uri, kind=kind, device_id=device)
        return _quiet(f"Playing {_title(row)} on Spotify." if row.get("name")
                      else "Playing on Spotify.")
    if action in _TRANSPORT_SAID:
        sp.transport(action, device)
        return _quiet(_TRANSPORT_SAID[action])
    if action == "queue":
        row = {"name": "", "uri": uri}
        if not uri:
            if not query:
                raise ToolError("Say which song to add to the queue.")
            rows = sp.search(query, "track", 1)
            if not rows:
                raise ToolError(f"No Spotify result found for '{query}'.")
            row = rows[0]
        sp.queue(row["uri"], device)
        return _quiet(f"Added {_title(row) or 'the track'} to the Spotify queue.")
    if action == "volume":
        percent = max(0, min(100, arg_int(args, "volume_percent", 50)))
        sp.volume(percent, device)
        return _quiet(f"Spotify volume set to {percent} percent.")
    if action == "shuffle":
        on = arg_bool(args, "state", True)
        sp.shuffle(on, device)
        return _quiet(f"Spotify shuffle {'on' if on else 'off'}.")
    if action == "repeat":
        mode = choice(args, "state", ("track", "context", "off"), "off")
        sp.repeat(mode, device)
        return _quiet(f"Spotify repeat set to {mode}.")
    if action == "search":
        rows = sp.search(query, kind, 5)
        if not rows:
            return f"No Spotify results found for '{query}'."
        return f"Spotify results for '{query}': " + "; ".join(
            f"{i}. {_title(r)}" for i, r in enumerate(rows, 1)) + "."
    if action == "devices":
        found = sp.devices()
        if not found:
            return "No Spotify devices found. Open Spotify on a device first."
        return "Spotify devices: " + ", ".join(
            f"{d.get('name', 'unnamed')} ({str(d.get('type', 'device')).lower()}"
            f"{', active' if d.get('is_active') else ''})" for d in found) + "."
    now = sp.now_playing()
    if not now:
        return "Nothing is playing on Spotify."
    return f"{'Playing now' if now['playing'] else 'Paused'}: {_title(now)}."


@tool(
    name="audio_core",
    description="Controls the app's own background music player (the ambient score, also "
                "called the audio core), not Spotify. Use when the user asks to pause, "
                "resume, stop, mute, skip or change the volume of the background music, "
                "ambient music or audio core, or asks what it is playing.",
    params={
        "action": S("pause | resume | play | stop | set_volume | status | next | prev | "
                    "restore_tron (default: pause)"),
        "volume_percent": I("Base volume percentage 0 to 100 (for set_volume action)"),
    },
    scheduling="WHEN_IDLE",
    repeat=5,
)
def audio_core(args: dict, ctx: ToolContext) -> str:
    action = _action(args, _CORE_ACTIONS, "pause", "background music",
                     "pause, resume, toggle, set_volume, status, next, prev")
    music = ctx.services.need("music")
    if action == "status":
        now = music.status()
        text = f"Background music is {'playing' if now.get('playing') else 'paused'}"
        if now.get("track"):
            text += f": {now['track']}"
        return f"{text}, at {int(now.get('volume') or 0)} percent volume."
    if action == "volume":
        return music.command("volume", max(0, min(100, arg_int(args, "volume_percent", 10))))
    return music.command(action)
