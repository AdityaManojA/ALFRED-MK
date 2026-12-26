"""System prompt assembly: alfred/prompt.txt with the clock, identity, memory block
and tool names filled in. Built once per connection, off the main thread."""
from __future__ import annotations

import datetime as dt
import re
from typing import Any

from alfred import log as alog

FALLBACK = ("You are {assistant_name}, a voice assistant on the user's computer. Be "
            "concise and direct, reply in the user's language, and use the provided "
            "tools instead of describing what you would do.")
_WELLBEING_OFF = ("Mention the time only when it matters. Do not tell the user to rest, "
                  "sleep or take a break.")
_SYSTEMS = {"Darwin": "macOS", "Windows": "Windows", "Linux": "Linux"}


def load_template() -> str:
    """prompt.txt without its editor notes; FALLBACK when it cannot be read."""
    try:
        from importlib import resources
        raw = resources.files("alfred").joinpath("prompt.txt").read_text(encoding="utf-8")
    except Exception:
        alog.get(__name__).exception("prompt.txt could not be read")
        return FALLBACK
    return "\n".join(line for line in raw.splitlines()
                     if line != "#" and not line.startswith("# "))


def render(template: str, values: dict[str, str]) -> str:
    """Plain {key} replacement, in the order given; unknown {braces} survive."""
    for key, value in values.items():
        template = template.replace("{" + key + "}", value)
    return re.sub(r"\n{3,}", "\n\n", template).strip() + "\n"


def build_system_prompt(config: Any, memory: Any = None, registry: Any = None,
                        now: dt.datetime | None = None) -> str:
    """config: Config. memory: a Memory or None. registry: a tools Registry or None."""
    import platform as os_platform       # the stdlib module, not alfred.platform
    now = now or dt.datetime.now()
    user = str(config.user_name or "").strip()
    try:
        block = memory.prompt_block().strip() if memory is not None else ""
    except Exception:        # a locked memory file must not stop the connection
        alog.get(__name__).exception("memory block failed")
        block = ""
    names = [d["name"] for d in registry.declarations()] if registry is not None else []
    system = os_platform.system()
    return render(load_template(), {
        "now": now.strftime("%A, %B %d, %Y — %I:%M %p"),
        "wellbeing": "" if config.flag("wellbeing_remarks") else _WELLBEING_OFF,
        "assistant_name": str(config.assistant_name or "Alfred").strip() or "Alfred",
        "platform": f"{_SYSTEMS.get(system, system)} {os_platform.release()}".strip(),
        "address": (f"Always call the user '{user}'." if user else
                    "Call the user 'sir' in English, or use the ordinary respectful form "
                    "of address of the language you are speaking."),
        "capabilities": ", ".join(names) or "none",
        "memory": block,     # last, so nothing the user stored is treated as a token
    })
