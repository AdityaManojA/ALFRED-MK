"""Audio device listing, picking by saved name, level maths and AudioStatus reports."""
from __future__ import annotations

from typing import Any

from alfred import log

_LEVEL_FLOOR = 60.0      # int16 RMS at or below this is room noise: level 0
_LEVEL_FULL = 2600.0     # int16 RMS that reads as level 1
_KEYS = {"input": ("max_input_channels", "input_device", 0),
         "output": ("max_output_channels", "output_device", 1)}
_names = {"input": "", "output": ""}     # devices in use, for AudioStatus
_live: set[int] = set()                  # ids of open streams


def backend(sd: Any = None) -> Any:
    """The sounddevice module, or the stand-in a test passed."""
    if sd is None:
        import sounddevice as sd
    return sd


def level(pcm: bytes, np: Any = None) -> float:
    """0..1 loudness of int16 PCM: rms <= 60 is 0, else min(1, (rms - 60) / 2540)."""
    if np is None:
        import numpy as np
    x = np.frombuffer(pcm, dtype=np.int16).astype(np.float32)
    if not x.size:
        return 0.0
    rms = float(np.sqrt(np.mean(x * x)))
    if rms <= _LEVEL_FLOOR:
        return 0.0
    return min(1.0, (rms - _LEVEL_FLOOR) / (_LEVEL_FULL - _LEVEL_FLOOR))


def _query(kind: str, sd: Any = None) -> list[tuple[int, str]]:
    """(index, name) of every device with channels of this kind. Never opens one:
    opening a microphone just to look connects an iPhone Continuity mic."""
    field = _KEYS[kind][0]
    return [(i, str(d.get("name", ""))) for i, d in enumerate(backend(sd).query_devices())
            if d.get(field, 0) > 0 and d.get("name")]


def list_devices(kind: str = "input", sd: Any = None) -> list[str]:
    """Device names for the settings sheet, duplicates removed. [] when audio is broken."""
    # shortcut: Windows lists a device once per host API and the first wins;
    # upgrade to a host-API preference if the wrong one gets picked there.
    try:
        return list(dict.fromkeys(name for _, name in _query(kind, sd)))
    except Exception as exc:
        log.get(__name__).warning("Could not list %s devices: %s", kind, exc)
        return []


def resolve(name: str, kind: str, sd: Any = None) -> int | None:
    """Index of the saved device: exact name, then a 24-character prefix. None = default."""
    if not name:
        return None
    found = _query(kind, sd)
    for match in (lambda n: n == name, lambda n: n[:24] == name[:24]):
        for index, dev_name in found:
            if match(dev_name):
                return index
    return None


def default_name(kind: str, sd: Any = None) -> str:
    try:
        sd = backend(sd)
        return str(sd.query_devices(sd.default.device[_KEYS[kind][2]])["name"])
    except Exception:
        return "System default"


def pick(config: Any, kind: str, sd: Any = None) -> tuple[int | None, str]:
    """(device index or None for the default, name) from config input_device/output_device.
    A saved device that is gone falls back to the system default."""
    saved = str(config.get(_KEYS[kind][1], "") or "") if config is not None else ""
    index = resolve(saved, kind, sd)
    if index is None:
        return None, default_name(kind, sd)
    return index, dict(_query(kind, sd))[index]


def report(bus: Any, kind: str, name: str, ok: bool, detail: str = "") -> None:
    """Remember the device in use and publish AudioStatus for both directions."""
    _names[kind] = name
    if bus is not None:
        from alfred.bus import AudioStatus
        bus.publish(AudioStatus(_names["input"], _names["output"], ok, detail))


def open_stream(kind: str, config: Any, bus: Any, make: Any, sd: Any = None) -> tuple[Any, str]:
    """Start a stream on the saved device, then on the default one. make(device) builds
    it. Returns (stream, name); (None, name) after publishing AudioStatus(ok=False)."""
    name, error = "", ""
    try:
        index, name = pick(config, kind, sd)
        for device in dict.fromkeys((index, None)):
            stream = None
            try:
                stream = make(device)
                stream.start()
            except Exception as exc:
                error = str(exc) or type(exc).__name__
                close_stream(stream)     # built but would not start: do not leak it
                continue
            if device != index:
                name = default_name(kind, sd)
            _live.add(id(stream))
            report(bus, kind, name, True)
            return stream, name
    except Exception as exc:     # device listing itself failed
        error = str(exc) or type(exc).__name__
    log.get(__name__).warning("Could not open the %s device: %s", kind, error)
    report(bus, kind, name, False, f"Audio {kind} is unavailable: {error}")
    return None, name


def close_stream(stream: Any) -> None:
    if stream is None:
        return
    _live.discard(id(stream))
    for step in ("stop", "close"):
        try:
            getattr(stream, step)()
        except Exception as exc:
            log.get(__name__).debug("Stream %s failed: %s", step, exc)


def rescan(sd: Any = None) -> bool:
    """Make PortAudio re-read the device list so a newly plugged device is found.
    Only safe with no stream open; answers False and does nothing otherwise."""
    # shortcut: with mic and speaker both open neither reopen() can rescan, so a
    # hot-plugged device shows up once both were closed; upgrade by closing both in app.
    if _live:
        return False
    try:
        sd = backend(sd)
        sd._terminate()
        sd._initialize()
        return True
    except Exception:
        return False
