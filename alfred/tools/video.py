"""Video tools: the in-app player, YouTube in the browser, Netflix and Crunchyroll by URL."""
from __future__ import annotations

import datetime as dt
import re
from urllib.parse import quote_plus

from alfred import guard, net, store
from alfred.tools import B, S, ToolContext, ToolError, arg_bool, arg_str, choice, tool

# ---- time phrases ------------------------------------------------------------
_WORDS = {"a": 1, "an": 1, "one": 1, "two": 2, "three": 3, "four": 4, "five": 5, "ten": 10,
          "fifteen": 15, "twenty": 20, "thirty": 30, "forty": 40, "fifty": 50}
_PART = re.compile(r"(\d+(?:\.\d+)?|\b(?:" + "|".join(_WORDS) + r")\b)\s*"
                   r"(hours?|hrs?|h|minutes?|mins?|m|seconds?|secs?|s)(?![a-z])")
_UNIT = {"h": 3600.0, "m": 60.0, "s": 1.0}
DEFAULT_SKIP_S = 10.0


def parse_time(text: object) -> tuple[float, bool] | None:
    """(seconds, relative) from '2:35', '1:02:03', '70', '2 minutes 35 seconds', '1h2m',
    'the start', 'forward 30 seconds', 'back a minute', '-15'. None when there is no time.
    shortcut: spelled-out clock times ('two thirty five') are not read; the model sends digits."""
    t = str(text or "").lower().strip()
    if not t:
        return None
    back = bool(re.search(r"\b(back|backwards?|rewind)\b", t)) or t.startswith("-")
    rel = back or bool(re.search(r"\b(forward|ahead|skip|advance)\b", t)) or t.startswith("+")
    colon = re.search(r"(\d{1,3}):(\d{2})(?::(\d{2}))?", t)
    parts = _PART.findall(t)
    number = re.search(r"\d+(?:\.\d+)?", t)
    if colon:
        a, b, c = int(colon.group(1)), int(colon.group(2)), colon.group(3)
        secs = float(a * 3600 + b * 60 + int(c)) if c else float(a * 60 + b)
    elif parts:
        secs = sum((_WORDS[n] if n in _WORDS else float(n)) * _UNIT[u[0]] for n, u in parts)
    elif number:
        secs = float(number.group())
    elif re.search(r"\b(start|beginning)\b", t):
        return 0.0, False
    elif rel:
        secs = DEFAULT_SKIP_S
    else:
        return None
    return (-secs if back else secs), rel


# ---- hud_video ---------------------------------------------------------------
_HUD_ACTIONS = ("play", "pause", "resume", "replay", "seek", "query_time", "stop", "mute",
                "unmute", "louder", "quieter", "toggle", "seek_rel", "fullscreen")


@tool(
    name="hud_video",
    description="The in-app video player. Use when the user wants a video played in the app "
                "or on screen ('play the keynote in the app'), and for its transport once a "
                "video is loaded: pause, resume, replay, 'jump to 2:35', 'how much is left', "
                "'close the video'. Bare 'play X' or 'play music' is spotify_control.",
    params={
        "action": S("play | pause | resume | replay | seek | query_time | stop | mute | "
                    "unmute | louder | quieter"),
        "target": S("For play: a search query, a URL or a file path."),
        "timestamp": S("Start time for play or position for seek: '2:35', '70', "
                       "'forward 30 seconds', 'back 10'."),
        "locus_confirmed": B("True when the user asked for in-app playback."),
    },
    required=["action"],
    repeat=5,
)
def hud_video(args: dict, ctx: ToolContext) -> str:
    video = ctx.services.need("video")
    action = choice(args, "action", _HUD_ACTIONS)
    target, stamp = arg_str(args, "target"), arg_str(args, "timestamp")
    if action == "play" and target:
        when = parse_time(stamp)
        return video.play(target, start_s=when[0] if when and not when[1] else 0.0)
    if action == "play":  # 'play' with nothing new to play means the loaded video
        action = "seek" if stamp else "resume"
    if action in ("seek", "seek_rel"):
        when = parse_time(stamp or target)
        if when is None:
            raise ToolError("What time should I jump to? Say it like 2:35.")
        relative = when[1] or action == "seek_rel"
        return video.command("seek_rel" if relative else "seek", when[0])
    return video.command(action)


# ---- youtube_video -----------------------------------------------------------
_UA = ("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 "
       "(KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36")
_YT_ID = re.compile(r"(?:[?&]v=|youtu\.be/|/shorts/|/embed/|/v/)([A-Za-z0-9_-]{11})")
_YT_VIDEOS_ONLY = "EgIQAQ=="
_LANGS = ["en", "tr", "de", "fr", "es", "it", "pt", "ru", "ja", "ko", "ar", "zh"]
TRANSCRIPT_CAP = 80_000
_SUMMARY_PROMPT = ("Summarise this video transcript in the language of the transcript: one "
                   "sentence of overview, then three to five key points as plain sentences. "
                   "No markdown, no lists, under 120 words.\n\nTRANSCRIPT:\n")


def _watch(video_id: str) -> str:
    return f"https://www.youtube.com/watch?v={video_id}"


def _first_result(query: str) -> str:
    """Id of the first search hit that is not a Short, or ''."""
    html = net.get_text("https://www.youtube.com/results",
                        params={"search_query": query, "sp": _YT_VIDEOS_ONLY},
                        headers={"User-Agent": _UA, "Accept-Language": "en"})
    for vid in dict.fromkeys(re.findall(r'"videoId":"([A-Za-z0-9_-]{11})"', html)):
        if f"/shorts/{vid}" not in html:
            return vid
    return ""


def _transcript(video_id: str) -> str:
    """The spoken text of a video. Blocks on the network inside the library."""
    try:
        from youtube_transcript_api import YouTubeTranscriptApi
    except ImportError:
        raise ToolError("The transcript reader is not installed.") from None
    try:
        listing = YouTubeTranscriptApi().list(video_id)
        try:
            chosen = listing.find_transcript(_LANGS)  # manual first, then generated
        except Exception:
            chosen = next(iter(listing))
        return " ".join(snippet.text for snippet in chosen.fetch()).strip()
    except Exception:  # the library has one exception type per YouTube refusal
        raise ToolError("I could not get a transcript for that video.") from None


def _find_video(url: str, query: str) -> str:
    vid = _YT_ID.search(url).group(1) if _YT_ID.search(url) else ""
    vid = vid or (_first_result(query) if query else "")
    if not vid:
        raise ToolError("Which video? Give me a YouTube link or a title.")
    return vid


@tool(
    name="youtube_video",
    description="YouTube in the browser. play opens the first result for a query (or a "
                "link); summarize reads a video's transcript and gives the key points; "
                "get_info names a video's title and channel. For a video inside the app "
                "window use hud_video.",
    params={
        "action": S("play | summarize | get_info | trending (default: play)"),
        "query": S("What to search for."),
        "save": B("summarize only: also save the summary as a text file on the desktop."),
        "region": S("Country code for trending."),
        "url": S("A video link, for summarize or get_info."),
    },
    blocking=False,
    timeout_s=90.0,
)
def youtube_video(args: dict, ctx: ToolContext) -> str:
    action = choice(args, "action", ("play", "summarize", "get_info", "trending"), "play")
    url, query = arg_str(args, "url"), arg_str(args, "query")
    if url and not url.lower().startswith(("http://", "https://")):
        query, url = query or url, ""
    if action == "trending":
        return "YouTube has retired its trending page, so I cannot read it. I can search instead."
    if action == "play":
        if url:
            ctx.platform.open_url(url)
            return "Opening that video in the browser."
        if not query:
            raise ToolError("What should I play on YouTube?")
        try:
            vid = _first_result(query)
        except net.NetError:
            vid = ""
        if vid:
            ctx.platform.open_url(_watch(vid))
            return f"Opening the first YouTube result for {query} in the browser."
        ctx.platform.open_url("https://www.youtube.com/results?search_query=" + quote_plus(query))
        return f"I opened the YouTube search for {query}. Pick a video there."
    vid = _find_video(url, query)
    if action == "get_info":
        info = net.get_json("https://www.youtube.com/oembed",
                            params={"url": _watch(vid), "format": "json"})
        return f"{info.get('title', 'Untitled')}, by {info.get('author_name', 'its channel')}."
    text = _transcript(vid)[:TRANSCRIPT_CAP]
    if not text:
        raise ToolError("That video has no transcript I can read.")
    summary = ctx.services.need("llm").text(_SUMMARY_PROMPT + text, tier="smart",
                                            timeout_s=60.0).strip()
    if not summary:
        raise ToolError("I could not summarise that video right now.")
    ctx.show("Video summary", summary)
    if arg_bool(args, "save"):
        name = f"youtube_summary_{dt.datetime.now():%Y%m%d_%H%M%S}.txt"
        store.atomic_write_text(guard.check_write(f"desktop/{name}"), summary + "\n")
        summary += f" Saved on the desktop as {name}."
    return summary


# ---- netflix_pilot, streaming_pilot --------------------------------------------
GENRE_MAP = {"action": 1365, "anime": 7424, "comedy": 6548, "documentary": 6839,
             "drama": 5763, "horror": 8711, "sci-fi": 1492, "thriller": 8933}
_PROVIDERS = {
    "netflix": ("Netflix", "https://www.netflix.com", "https://www.netflix.com/search?q="),
    "crunchyroll": ("Crunchyroll", "https://www.crunchyroll.com",
                    "https://www.crunchyroll.com/search?q="),
}
_ALIASES = {"launch": "open", "start": "open", "find": "search", "stream": "play",
            "watch": "play", "genre": "browse", "category": "browse",
            "profile": "select_profile", "choose_profile": "select_profile",
            "forget_browser": "forget_surface"}
_TRANSPORT = ("pause", "resume", "stop", "next_episode", "skip_intro")


def _action(args: dict, allowed: tuple[str, ...]) -> str:
    raw = arg_str(args, "action").lower().replace(" ", "_").replace("-", "_")
    action = _ALIASES.get(raw, raw)
    if action not in allowed:
        raise ToolError(f"Unknown action '{raw}'. Use one of: {', '.join(allowed)}.")
    return action


def genre_url(genre: str) -> str:
    """The Netflix genre page for a spoken genre name, or '' when it is not a known one."""
    key = genre.lower().strip().replace("science fiction", "sci-fi")
    key = {"sci fi": "sci-fi", "scifi": "sci-fi", "documentaries": "documentary",
           "comedies": "comedy", "dramas": "drama"}.get(key, key)
    return f"https://www.netflix.com/browse/genre/{GENRE_MAP[key]}" if key in GENRE_MAP else ""


def _pilot(ctx: ToolContext, provider: str, action: str, text: str, browser: str = "") -> str:
    """Everything a streaming site allows without touching its page: open the right URL."""
    name, home, search = _PROVIDERS[provider]
    go = (lambda url: ctx.platform.open_url(url, browser)) if browser else ctx.platform.open_url
    if action == "open":
        go(home)
        return f"Opened {name} in the browser."
    if action in ("search", "play", "browse"):
        if not text:
            raise ToolError(f"What should I look for on {name}?")
        go(search + quote_plus(text))
        if action == "play":
            return (f"I opened the {name} search for {text}. I cannot start a title myself, "
                    "so choose it there.")
        return f"Opened the {name} search for {text}."
    if action == "select_profile":
        return f"I cannot choose a {name} profile. Pick it on screen."
    if action == "forget_surface":
        return f"No browser choice is saved for {name}. Name the browser when you ask."
    return f"I cannot control playback on {name}. Use the player's own controls."


@tool(
    name="netflix_pilot",
    description="Opens Netflix pages in the browser: 'open Netflix', 'search Netflix for "
                "X', 'play X on Netflix' (opens the search for it), 'browse horror on "
                "Netflix'. It opens pages only: it cannot press play or pick a profile.",
    params={
        "action": S("open | search | play | browse | select_profile"),
        "query": S("Search words, or a genre for browse: action, anime, comedy, "
                   "documentary, drama, horror, sci-fi, thriller."),
        "title": S("The film or series for play."),
        "profile": S("Profile name."),
    },
    required=["action"],
)
def netflix_pilot(args: dict, ctx: ToolContext) -> str:
    action = _action(args, ("open", "search", "play", "browse", "select_profile"))
    query, title = arg_str(args, "query"), arg_str(args, "title")
    if action == "browse":
        genre = query or arg_str(args, "genre") or title
        url = genre_url(genre)
        if url:
            ctx.platform.open_url(url)
            return f"Opened the {genre} titles on Netflix."
    text = (title or query) if action == "play" else (query or title)
    return _pilot(ctx, "netflix", action, text or arg_str(args, "genre"))


@tool(
    name="streaming_pilot",
    description="Opens Netflix or Crunchyroll pages in the browser: open the site, search, "
                "or open the search for a title to play. It opens pages only: pause, "
                "resume, next episode, skip intro and profiles are answered with a "
                "sentence saying so.",
    params={
        "provider": S("netflix | crunchyroll"),
        "action": S("open | search | play | select_profile | skip_intro | pause | resume | "
                    "next_episode | forget_surface"),
        "query": S("Search words."),
        "title": S("Film, anime or series title."),
        "profile": S("Profile name."),
        "surface": S("Browser to use, e.g. 'chrome' or 'safari'. Leave out for the default."),
        "audio_pref": S("sub | dub (Crunchyroll)."),
    },
    required=["provider", "action"],
)
def streaming_pilot(args: dict, ctx: ToolContext) -> str:
    provider = choice(args, "provider", tuple(_PROVIDERS))
    action = _action(args, ("open", "search", "play", "select_profile", "forget_surface",
                            *_TRANSPORT))
    surface = arg_str(args, "surface")
    browser = "" if surface.lower() in ("", "app", "native", "default", "browser") else surface
    text = arg_str(args, "title") or arg_str(args, "query")
    pref = arg_str(args, "audio_pref").lower()
    if text and action in ("search", "play") and pref in ("sub", "dub"):
        text += f" {pref}"
    return _pilot(ctx, provider, action, text, browser)
