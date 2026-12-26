"""TurnState: the pure turn and presence state machine. No clock, no thread, no I/O:
every method takes `now` (monotonic seconds); the session arms one timer for next_deadline()."""
from __future__ import annotations

from dataclasses import dataclass
from enum import Enum
from typing import TYPE_CHECKING

from alfred import log as _log

if TYPE_CHECKING:
    from alfred.tunables import Tunables

log = _log.get(__name__)


class Verdict(Enum):
    DROP, WAKE, SEND = 0, 1, 2


class SendKind(Enum):
    MIC_AUDIO = 0
    USER_TEXT = 1
    APP_PROMPT = 2
    TOOL_RESPONSE = 3
    KEEPALIVE = 4
    IMAGE = 5


class Turn(Enum):
    QUIET, USER, MODEL, TOOL = 0, 1, 2, 3


@dataclass(frozen=True)
class GateView:
    """Immutable snapshot read by the audio thread."""
    muted: bool
    awake: bool
    wake_enabled: bool
    model_turn: bool
    echo_until: float
    hold_until: float

    def verdict(self, now: float) -> Verdict:
        if self.muted:
            return Verdict.DROP
        if not self.awake:
            return Verdict.WAKE if self.wake_enabled else Verdict.DROP
        if self.model_turn or now < self.echo_until:
            return Verdict.DROP
        if now < self.hold_until:
            return Verdict.DROP
        return Verdict.SEND


class TurnState:
    def __init__(self, t: "Tunables", *, wake_enabled: bool = True) -> None:
        self.t = t
        self.epoch = 0                      # bumped only by real user input
        self.turn = Turn.QUIET
        self._link = "offline"              # offline | connecting | online
        self._wake_enabled = wake_enabled
        self._awake = not wake_enabled      # with a wake word, boot asleep
        self._muted = False
        self._audio = False                 # model audio reached the speaker this turn
        self._drained_at: float | None = None   # speaker ran dry before the turn completed
        self._lat = 0.0
        self._draining = False              # server is done, speaker still playing
        self._tools = 0                     # tool calls not yet answered
        self._after_tool = False            # a tool response was the last thing that happened
        self._heard = False                 # this user turn already bumped the epoch
        self._prompt_at: float | None = None    # an app prompt is in flight since then
        self._prompt_tools = True
        self._echo_until = 0.0
        self._echo_armed = False
        self._hold_until = 0.0
        self._hold_armed = False
        self._holdoff_until = 0.0
        self._last_user: float | None = None
        self._last_speech = float("-inf")
        self._last_event = 0.0              # last sign of life in the current turn
        self._quiet_since = 0.0

    # ---- connection ----
    def on_connecting(self, now: float) -> None:
        self._link = "connecting"
        self._seen(now)

    def on_connected(self, now: float) -> None:
        self._link = "online"
        self._quiet_since = now
        self._seen(now)

    def on_disconnected(self, now: float) -> None:
        """Clears the turn, keeps presence and epoch. Audio already queued keeps the
        gate shut until the speaker drains."""
        self._link = "offline"
        self._tools = 0
        self._hold_until, self._hold_armed = 0.0, False
        if self.turn is Turn.USER:
            self._end_turn(now)
        else:
            self._model_stopped(now)
        self._prompt_at, self._prompt_tools = None, True

    # ---- user ----
    def on_user_speech(self, now: float) -> None:
        self._last_user = self._last_speech = now
        if self._awake and self.turn in (Turn.QUIET, Turn.USER):
            self.turn = Turn.USER
            self._last_event = now
            self._hold_until, self._hold_armed = 0.0, False

    def on_user_speech_end(self, now: float) -> None:
        self._hold_until, self._hold_armed = now + self.t.reply_hold_s, True
        if self.turn is Turn.USER:
            self._last_event = now

    def on_user_transcript(self, now: float) -> None:
        self._last_user = now
        if not self._heard:
            self._heard = True
            self.epoch += 1
            self._prompt_tools = True       # a real request may use tools again
        if self._awake and self.turn is Turn.QUIET:
            self.turn = Turn.USER
            self._last_event = now

    def on_user_text(self, now: float) -> None:
        self.on_interrupted(now)            # typed text cuts the model off
        self.epoch += 1
        self._heard = True
        self._prompt_tools = True
        self._last_user = self._last_event = now
        self.wake(now)
        self.turn = Turn.USER

    # ---- model ----
    def on_model_audio(self, now: float) -> None:
        self._model_output(now)
        self._audio, self._drained_at = True, None

    def on_model_text(self, now: float) -> None:
        self._model_output(now)

    def on_tool_calls(self, n: int, now: float) -> None:
        self._model_output(now)
        self._tools += max(n, 0)
        if self._tools:
            self.turn = Turn.TOOL

    def on_tool_done(self, now: float) -> None:
        """Once per call, answered or cancelled."""
        self._tools = max(self._tools - 1, 0)
        self._after_tool = True
        self._last_event = now
        if not self._tools and self.turn is Turn.TOOL:
            self.turn = Turn.MODEL

    def on_interrupted(self, now: float) -> None:
        if not self.model_turn():           # e.g. the server's echo of our own interrupt
            return
        tail = now + self.t.out_latency_s + self.t.echo_tail_s if self._audio else None
        self._end_turn(now, tail)

    def on_turn_done(self, now: float) -> None:
        if not self.model_turn():           # turn complete for a turn we already left
            self._prompt_at, self._prompt_tools = None, True
        elif self._tools:                   # the replies to these calls start another turn
            self._last_event = now
        else:
            self._model_stopped(now)

    def on_drained(self, now: float, out_latency_s: float) -> None:
        if self._draining:
            self._end_turn(now, now + out_latency_s + self.t.echo_tail_s)
        elif self._audio:
            self._drained_at, self._lat = now, out_latency_s

    def on_prompt_sent(self, now: float, tools_allowed: bool) -> None:
        self._prompt_at, self._prompt_tools = now, tools_allowed

    # ---- presence ----
    def sleep(self, now: float) -> bool:
        if not self._awake:
            return False
        self._awake = False
        return True

    def wake(self, now: float) -> bool:
        if self._awake:
            return False
        self._awake = True
        self._holdoff_until = now + self.t.wake_holdoff_s
        self._quiet_since = now
        return True

    def set_muted(self, muted: bool) -> None:
        self._muted = bool(muted)

    def set_wake_enabled(self, on: bool) -> None:
        self._wake_enabled = bool(on)
        if not on:
            self._awake = True              # nothing could wake him by voice otherwise

    # ---- queries ----
    def ui_state(self) -> str:
        if self._link != "online":
            return "offline" if self._link == "offline" else "initialising"
        if self._muted:
            return "muted"
        if not self._awake:
            return "sleeping"
        if self.model_turn():
            speaking = self._audio and self._drained_at is None and self.turn is not Turn.TOOL
            return "speaking" if speaking else "thinking"
        return "listening" if self.turn is Turn.USER else "idle"

    def gate(self) -> GateView:
        return GateView(self._muted, self._awake, self._wake_enabled, self.model_turn(),
                        self._echo_until, self._hold_until)

    def may_send(self, kind: SendKind, now: float) -> bool:
        """ARCHITECTURE 7.3. Whether a tool call is still live, and the 20 s since the
        last send for KEEPALIVE, are the session's to check: it owns those facts."""
        if self._link != "online":
            return False
        if kind is SendKind.MIC_AUDIO:
            return self.gate().verdict(now) is Verdict.SEND
        if kind is SendKind.APP_PROMPT:
            return self.foreground_idle(now)
        if kind is SendKind.KEEPALIVE:
            return self.turn is Turn.QUIET
        if kind is SendKind.IMAGE:
            return self._after_tool or self.foreground_idle(now)
        return True                         # USER_TEXT, TOOL_RESPONSE

    def foreground_idle(self, now: float) -> bool:
        """Presence is not checked here: Outbox.pop_ready(awake=...) decides that per prompt."""
        return (self._link == "online" and self.turn is Turn.QUIET and not self._tools
                and self._prompt_at is None and now >= self._echo_until
                and now - self._last_speech >= self.t.user_quiet_s)

    def tools_allowed(self) -> bool:
        return self._prompt_tools

    def model_turn(self) -> bool:
        return self.turn in (Turn.MODEL, Turn.TOOL)

    def awake(self) -> bool:
        return self._awake

    def want_mic_open(self) -> bool:
        return not self._muted and (self._awake or self._wake_enabled)

    def seconds_since_user(self, now: float) -> float:
        return 0.0 if self._last_user is None else max(now - self._last_user, 0.0)

    def next_deadline(self, now: float) -> float | None:
        """The single next time on_deadline must run; may already be in the past."""
        return min((when for when, _ in self._deadlines()), default=None)

    def on_deadline(self, now: float) -> list[str]:
        """Applies everything that is due. 'sleep' has already put him to sleep; call
        wake() to veto it."""
        fired = [name for when, name in sorted(self._deadlines()) if when <= now]
        for name in fired:
            if name == "echo_over":
                self._echo_armed = False
            elif name == "hold_over":
                self._hold_armed = False
            elif name == "prompt_cap":
                self._prompt_at, self._prompt_tools = None, True
            elif name == "stale_turn":
                log.warning("stale %s turn ended after %.1f s without an event",
                            self.turn.name, now - self._last_event)
                self._tools = 0
                self._end_turn(now)
            elif name == "sleep":
                self._awake = False
        return fired

    # ---- internals ----
    def _seen(self, now: float) -> None:
        if self._last_user is None:         # count silence from boot, not from the epoch
            self._last_user = now

    def _model_output(self, now: float) -> None:
        if self.turn is not Turn.TOOL:
            self.turn = Turn.MODEL
        self._draining = self._after_tool = False
        self._last_event = now
        self._hold_until, self._hold_armed = 0.0, False

    def _model_stopped(self, now: float) -> None:
        """The server will send no more of this turn; it ends when the speaker is dry."""
        if self._audio and self._drained_at is None:
            self.turn, self._draining, self._last_event = Turn.MODEL, True, now
        elif self._drained_at is not None:
            self._end_turn(now, self._drained_at + self._lat + self.t.echo_tail_s)
        else:
            self._end_turn(now)

    def _end_turn(self, now: float, echo_until: float | None = None) -> None:
        self.turn = Turn.QUIET
        self._audio = self._draining = self._after_tool = self._heard = False
        self._drained_at = None
        self._prompt_at, self._prompt_tools = None, True
        self._quiet_since = now
        if echo_until is not None and echo_until > max(now, self._echo_until):
            self._echo_until, self._echo_armed = echo_until, True

    def _deadlines(self) -> list[tuple[float, str]]:
        t, out = self.t, []
        if self._echo_armed:
            out.append((self._echo_until, "echo_over"))
        if self._hold_armed:
            out.append((self._hold_until, "hold_over"))
        if self._prompt_at is not None:
            out.append((self._prompt_at + t.prompt_turn_cap_s, "prompt_cap"))
        if self._draining:                  # a full speaker queue is legitimate silence
            out.append((self._last_event + t.out_queue_s + t.stale_turn_s, "stale_turn"))
        elif self.turn is Turn.TOOL:        # the dispatcher answers within tool_timeout_s
            out.append((self._last_event + t.tool_timeout_s + t.stale_turn_s, "stale_turn"))
        elif self.turn is not Turn.QUIET:
            out.append((self._last_event + t.stale_turn_s, "stale_turn"))
        elif self._awake and self._wake_enabled and self._prompt_at is None:
            out.append((max(self._quiet_since + t.auto_sleep_s, self._holdoff_until,
                            self._echo_until), "sleep"))
        return out
