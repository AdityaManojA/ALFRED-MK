"""Every timing constant, in one frozen object."""
from __future__ import annotations

from dataclasses import dataclass, fields, replace


@dataclass(frozen=True)
class Tunables:
    # audio
    mic_rate: int = 16000
    mic_block: int = 512
    out_rate: int = 24000
    speech_level: float = 0.03
    hangover_s: float = 1.2
    preroll_chunks: int = 16
    mic_backlog: int = 40
    reply_hold_s: float = 0.5
    echo_tail_s: float = 0.25
    out_latency_s: float = 0.08
    out_prebuffer_bytes: int = 7200
    out_queue_s: float = 30.0
    # session
    keepalive_s: float = 20.0
    stale_turn_s: float = 20.0
    user_quiet_s: float = 0.25
    prompt_turn_cap_s: float = 120.0
    auto_sleep_s: float = 15.0
    wake_holdoff_s: float = 3.0
    goodbye_start_s: float = 3.0
    goodbye_finish_s: float = 8.0
    # reconnect
    backoff_base_s: float = 0.5
    backoff_cap_s: float = 30.0
    backoff_jitter: float = 0.2
    lived_reset_s: float = 30.0
    storm_connects: int = 6
    storm_window_s: float = 60.0
    storm_hold_s: float = 60.0
    storm_hold_cap_s: float = 300.0
    policy_delay_s: float = 60.0
    # tools
    tool_pool: int = 4
    tool_timeout_s: float = 30.0
    calls_per_epoch: int = 12
    suppressed_before_reset: int = 3
    confirm_timeout_s: float = 90.0
    result_cap_chars: int = 4000
    # wake word
    wake_threshold: float = 0.038
    wake_frames: int = 2
    wake_rms_min: float = 50.0
    wake_cooldown_s: float = 1.2
    # proactive
    checkin_silence_s: float = 900.0
    checkin_cooldown_s: float = 1200.0
    alert_cooldown_s: float = 300.0

    @classmethod
    def fast(cls) -> "Tunables":
        """Every wait divided by 100 (minimum 1 ms) for tests: each *_s field except
        out_queue_s, which is a buffer length, not a wait."""
        base = cls()
        return replace(base, **{f.name: max(getattr(base, f.name) / 100, 0.001)
                                for f in fields(cls)
                                if f.name.endswith("_s") and f.name != "out_queue_s"})
