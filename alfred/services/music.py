"""Bridge between the audio_core tool and the UI's background-music player."""
from __future__ import annotations

from typing import Any

from alfred import AlfredError
from alfred.bus import MusicCommand, MusicState
from alfred.services.spotify import Spotify

ACTIONS = ("play", "pause", "toggle", "next", "prev", "volume", "stop")
_SAID = {"play": "Background music resumed.", "pause": "Background music paused.",
         "stop": "Background music stopped.", "next": "Next background track.",
         "prev": "Previous background track."}


class MusicBridge:
    """Implements alfred.api.Music. The player lives on the Qt thread and is only
    reached through the bus: MusicCommand out, MusicState back."""

    def __init__(self, bus: Any, config: Any = None, platform: Any = None,
                 services: Any = None) -> None:
        self._bus = bus
        self._state = MusicState(False)
        bus.subscribe(MusicState, self._on_state)
        # the Spotify client rides along: boot builds services by name and has no slot
        # for it, and a tool file may not import a service module
        self.spotify = Spotify(config, platform)
        if services is not None:
            services.extra["spotify"] = self.spotify

    def _on_state(self, event: MusicState) -> None:
        self._state = event

    def command(self, action: str, value: float = 0.0) -> str:
        """value is a percentage 0..100 for "volume" and ignored otherwise."""
        if action not in ACTIONS:
            raise AlfredError(f"Unknown music action '{action}'.")
        if not self._bus.has_subscribers(MusicCommand):
            raise AlfredError("The background music player is not available right now.")
        if action == "volume":
            value = max(0.0, min(100.0, float(value)))
        was_playing = self._state.playing
        self._bus.publish(MusicCommand(action, float(value)))
        if action == "volume":
            return f"Background music volume set to {int(value)} percent."
        if action == "toggle":
            # the player answers on its own thread: report from the state before the command
            return _SAID["pause" if was_playing else "play"]
        return _SAID[action]

    def status(self) -> dict:
        s = self._state
        return {"playing": s.playing, "track": s.track, "volume": s.volume}
