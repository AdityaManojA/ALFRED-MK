"""
Process-level Audio Ducking for ALFRED.

Automatically ducks background media applications (Spotify, Chrome, VLC, Edge, etc.)
by a configured factor (default: 70% reduction -> volume_factor=0.3) when ALFRED
speaks, and restores their original volumes when speech ends or is interrupted.
"""

from __future__ import annotations

import atexit
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import json
import logging
import os
import platform
import subprocess
import sys
import threading
from typing import Dict, Optional

logger = logging.getLogger("audio_ducker")

# Named constants for volume ducking configuration
DUCK_VOLUME_PCT: int = 30
DEFAULT_DUCK_FACTOR: float = DUCK_VOLUME_PCT / 100.0  # 0.3 (duck by 70%)
SAFE_RESTORE_VOLUME_PCT: int = 50
SAFE_RESTORE_VOLUME_FACTOR: float = SAFE_RESTORE_VOLUME_PCT / 100.0  # 0.5 (fallback if volume was 0)

# Default target media processes (case-insensitive)
DEFAULT_MEDIA_PROCESSES = {
    "spotify.exe",
    "chrome.exe",
    "vlc.exe",
    "msedge.exe",
    "brave.exe",
    "firefox.exe",
    "opera.exe",
    "discord.exe",
    "wmplayer.exe",
    "musicbee.exe",
    "itunes.exe",
    "tidal.exe",
    "foobar2000.exe",
    "mpv.exe",
    "potplayer.exe",
    "potplayermini64.exe",
    "kmplayer.exe",
    "aimp.exe",
    "audacity.exe",
    "netflix.exe",
    "steam.exe",
    "vivaldi.exe",
    "arc.exe",
    "thorium.exe",
    "zen.exe",
    "waterfox.exe",
    "chromium.exe",
    "apple music.exe",
    # Linux common process names (without .exe)
    "spotify",
    "chrome",
    "vlc",
    "msedge",
    "brave",
    "firefox",
    "opera",
    "discord",
    "mpv",
    "chromium",
}

_duck_lock = threading.Lock()
# Maps PID -> original volume (float 0.0 - 1.0)
_original_volumes: Dict[int, float] = {}
_is_ducked = False

# Original volumes are also kept on disk while ducked: atexit does not run when ALFRED is
# killed, the apps then stayed at 30%, and the next duck took 30% for their real level and
# lowered it again (100 -> 30 -> 9 -> 3 -> 0 over a few restarts). restore_leftover_volumes()
# at startup puts them back.
_STATE_FILE = os.environ.get("ALFRED_DUCK_STATE") or os.path.join(
    os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "data", "duck_state.json")
_names: Dict[int, str] = {}  # PID -> process name, for the state file

# One worker, so duck and unduck run in the order they were asked for. With a thread
# each, an unduck could run before the duck it was meant to undo and leave apps ducked.
_worker_pool = ThreadPoolExecutor(max_workers=1, thread_name_prefix="alfred-audio-duck")


def _save_state() -> None:
    try:
        if _original_volumes:
            os.makedirs(os.path.dirname(_STATE_FILE), exist_ok=True)
            tmp = _STATE_FILE + ".tmp"
            with open(tmp, "w", encoding="utf-8") as f:
                json.dump({str(pid): {"name": _names.get(pid, ""), "volume": v}
                           for pid, v in _original_volumes.items()}, f)
            os.replace(tmp, _STATE_FILE)
        elif os.path.exists(_STATE_FILE):
            os.remove(_STATE_FILE)
    except Exception as e:
        logger.debug(f"Duck state not saved: {e}")


def restore_leftover_volumes() -> dict[str, float]:
    """Put back volumes a previous ALFRED lowered and never restored (it was killed while
    speaking). Matches by process name as well as PID, since the app may have restarted."""
    try:
        with open(_STATE_FILE, encoding="utf-8") as f:
            saved = json.load(f)
    except (OSError, ValueError):
        return {}
    by_pid = {int(k): float(v["volume"]) for k, v in saved.items()}
    by_name = {}
    for v in saved.values():
        if v.get("name"):
            by_name[v["name"]] = max(by_name.get(v["name"], 0.0), float(v["volume"]))
    restored: dict[str, float] = {}
    if platform.system() == "Windows":
        try:
            import comtypes
            comtypes.CoInitialize()
        except Exception:
            pass
        try:
            from pycaw.pycaw import AudioUtilities, ISimpleAudioVolume
            for session in AudioUtilities.GetAllSessions():
                pid = getattr(session, "ProcessId", None)
                try:
                    name = session.Process.name().lower() if session.Process else ""
                except Exception:
                    name = ""
                vol = by_pid.get(pid) if pid in by_pid else by_name.get(name)
                if vol is None:
                    continue
                ctl = session._ctl.QueryInterface(ISimpleAudioVolume)
                ctl.SetMasterVolume(vol if vol > 0.0 else SAFE_RESTORE_VOLUME_FACTOR, None)
                restored[name or str(pid)] = vol
        except Exception as e:
            logger.debug(f"Leftover volume restore failed: {e}")
            return restored
    try:
        os.remove(_STATE_FILE)
    except OSError:
        pass
    if restored:
        logger.warning(f"Restored volumes left lowered by a previous run: {restored}")
    return restored


def restore_leftover_volumes_soon() -> None:
    """restore_leftover_volumes on the duck worker, so it runs before any new duck."""
    def _job():
        with _duck_lock:
            restore_leftover_volumes()
    _worker_pool.submit(_job)


# Watchdog to guarantee ducked apps are NEVER stuck ducked permanently
_watchdog_timer: Optional[threading.Timer] = None
_watchdog_lock = threading.Lock()


def _cancel_auto_unduck_watchdog() -> None:
    """Cancel and clear the pending auto-unduck watchdog timer, if any."""
    global _watchdog_timer
    with _watchdog_lock:
        if _watchdog_timer:
            _watchdog_timer.cancel()
            _watchdog_timer = None


def _schedule_auto_unduck_watchdog(timeout_s: float = 30.0) -> None:
    """(Re)start a daemon timer that auto-restores media volumes after ``timeout_s`` seconds."""
    global _watchdog_timer
    with _watchdog_lock:
        if _watchdog_timer:
            _watchdog_timer.cancel()
        _watchdog_timer = threading.Timer(timeout_s, _on_watchdog_timeout)
        _watchdog_timer.daemon = True
        _watchdog_timer.start()


def _on_watchdog_timeout() -> None:
    """Log a warning and synchronously restore ducked media app volumes."""
    logger.warning("Audio ducker watchdog timeout: auto-restoring external media app volume levels.")
    unduck_media_apps(sync=True)


def _duck_windows(volume_factor: float, targets: set[str]) -> dict[str, float]:
    """Execute ducking on Windows via pycaw with resilient session inspection."""
    global _is_ducked
    ducked_apps: dict[str, float] = {}
    current_pid = os.getpid()

    try:
        import comtypes
        comtypes.CoInitialize()
    except Exception:
        pass

    try:
        from pycaw.pycaw import AudioUtilities, ISimpleAudioVolume

        sessions = AudioUtilities.GetAllSessions()
        for session in sessions:
            try:
                proc = session.Process
            except Exception:
                proc = None

            pid = None
            raw_pid = getattr(session, "ProcessId", None)
            if isinstance(raw_pid, int):
                pid = raw_pid
            elif proc and isinstance(getattr(proc, "pid", None), int):
                pid = proc.pid

            # Constraint: Do not affect ALFRED's own process audio or invalid PIDs
            if not pid or pid == current_pid:
                continue

            pname = ""
            if proc:
                try:
                    pname = proc.name().lower()
                except Exception:
                    pass
            if not pname and pid:
                try:
                    import psutil
                    pname = psutil.Process(pid).name().lower()
                except Exception:
                    pass

            if pname in targets or "*" in targets or "all" in targets:
                try:
                    vol_ctrl = None
                    if hasattr(session, "_ctl") and hasattr(session._ctl, "QueryInterface"):
                        try:
                            vol_ctrl = session._ctl.QueryInterface(ISimpleAudioVolume)
                        except Exception:
                            vol_ctrl = None
                    if vol_ctrl is None:
                        vol_ctrl = getattr(session, "SimpleAudioVolume", None)

                    if vol_ctrl is not None:
                        cur_vol = float(vol_ctrl.GetMasterVolume())

                        # Record original volume only if not already recorded
                        if pid not in _original_volumes:
                            # Safety check: if original_volume == 0, fallback to 50%
                            # so external apps are never permanently stuck in a muted state
                            if cur_vol <= 0.0:
                                cur_vol = SAFE_RESTORE_VOLUME_FACTOR
                            _original_volumes[pid] = cur_vol
                            _names[pid] = pname
                            _save_state()  # before lowering it, so a kill cannot lose it

                        target_vol = max(0.0, min(1.0, _original_volumes[pid] * volume_factor))
                        vol_ctrl.SetMasterVolume(target_vol, None)
                        ducked_apps[pname or str(pid)] = target_vol
                except Exception as e:
                    logger.debug(f"Failed to duck session {pname} (PID {pid}): {e}")

        if ducked_apps or _original_volumes:
            _is_ducked = True
            _schedule_auto_unduck_watchdog(timeout_s=30.0)
    except Exception as e:
        logger.debug(f"Windows pycaw audio ducking error: {e}")
    finally:
        sessions = None
        session = None
        vol_ctrl = None

    return ducked_apps


def _unduck_windows(targets: set[str]) -> dict[str, float]:
    """Execute unducking on Windows via pycaw, restoring exact prior volume levels."""
    global _is_ducked
    restored_apps: dict[str, float] = {}

    if not _original_volumes:
        _is_ducked = False
        _cancel_auto_unduck_watchdog()
        return restored_apps

    try:
        import comtypes
        comtypes.CoInitialize()
    except Exception:
        pass

    try:
        from pycaw.pycaw import AudioUtilities, ISimpleAudioVolume

        sessions = AudioUtilities.GetAllSessions()
        restored_pids = set()

        for session in sessions:
            try:
                proc = session.Process
            except Exception:
                proc = None

            pid = None
            raw_pid = getattr(session, "ProcessId", None)
            if isinstance(raw_pid, int):
                pid = raw_pid
            elif proc and isinstance(getattr(proc, "pid", None), int):
                pid = proc.pid

            if not pid:
                continue

            pname = ""
            if proc:
                try:
                    pname = proc.name().lower()
                except Exception:
                    pass
            if not pname and pid:
                try:
                    import psutil
                    pname = psutil.Process(pid).name().lower()
                except Exception:
                    pass

            if pid in _original_volumes:
                try:
                    orig_vol = _original_volumes[pid]
                    if orig_vol <= 0.0:
                        orig_vol = SAFE_RESTORE_VOLUME_FACTOR
                    vol_ctrl = None
                    if hasattr(session, "_ctl") and hasattr(session._ctl, "QueryInterface"):
                        try:
                            vol_ctrl = session._ctl.QueryInterface(ISimpleAudioVolume)
                        except Exception:
                            vol_ctrl = None
                    if vol_ctrl is None:
                        vol_ctrl = getattr(session, "SimpleAudioVolume", None)

                    if vol_ctrl is not None:
                        vol_ctrl.SetMasterVolume(orig_vol, None)
                        restored_apps[pname or str(pid)] = orig_vol
                        restored_pids.add(pid)
                except Exception as e:
                    logger.debug(f"Failed to restore volume for {pname} (PID {pid}): {e}")

        # Remove restored sessions from original volumes tracking
        for pid in restored_pids:
            _original_volumes.pop(pid, None)

        # Also purge any PIDs whose processes have exited in the meantime
        try:
            import psutil
            stale_pids = [p for p in _original_volumes if not psutil.pid_exists(p)]
            for p in stale_pids:
                _original_volumes.pop(p, None)
        except Exception:
            pass

        # Clear tracking if everything restored or no active sessions remain
        if not _original_volumes or len(restored_apps) > 0:
            _original_volumes.clear()
            _names.clear()
            _save_state()
            _is_ducked = False
            _cancel_auto_unduck_watchdog()
    except Exception as e:
        logger.debug(f"Windows pycaw audio unducking error: {e}")
        # On error, if all or most were handled, ensure we don't leave ducked state permanently
        if not _original_volumes:
            _is_ducked = False
            _cancel_auto_unduck_watchdog()
    finally:
        sessions = None
        session = None
        vol_ctrl = None

    return restored_apps


def _duck_linux(volume_factor: float, targets: set[str]) -> dict[str, float]:
    """Execute ducking on Linux via pulsectl."""
    global _is_ducked
    ducked_apps: dict[str, float] = {}
    current_pid = os.getpid()

    try:
        import pulsectl
        with pulsectl.Pulse("alfred-ducker") as pulse:
            for sink_input in pulse.sink_input_list():
                pname = (sink_input.proplist.get("application.process.binary") or
                         sink_input.proplist.get("application.name") or "").lower()
                pid_str = sink_input.proplist.get("application.process.id")
                try:
                    pid = int(pid_str) if pid_str else sink_input.index
                except Exception:
                    pid = sink_input.index

                if pid == current_pid:
                    continue

                if pname in targets or "*" in targets or "all" in targets:
                    cur_vol = sink_input.volume.value_flat
                    if pid not in _original_volumes:
                        if cur_vol <= 0.0:
                            cur_vol = SAFE_RESTORE_VOLUME_FACTOR
                        _original_volumes[pid] = cur_vol

                    target_vol = max(0.0, min(1.0, _original_volumes[pid] * volume_factor))
                    pulse.volume_set_all_flat(sink_input, target_vol)
                    ducked_apps[pname or str(pid)] = target_vol

            if ducked_apps or _original_volumes:
                _is_ducked = True
                _schedule_auto_unduck_watchdog(timeout_s=30.0)
    except Exception as e:
        logger.debug(f"Linux pulsectl audio ducking error: {e}")

    return ducked_apps


def _unduck_linux(targets: set[str]) -> dict[str, float]:
    """Execute unducking on Linux via pulsectl."""
    global _is_ducked
    restored_apps: dict[str, float] = {}

    if not _original_volumes:
        _is_ducked = False
        _cancel_auto_unduck_watchdog()
        return restored_apps

    try:
        import pulsectl
        with pulsectl.Pulse("alfred-ducker") as pulse:
            for sink_input in pulse.sink_input_list():
                pname = (sink_input.proplist.get("application.process.binary") or
                         sink_input.proplist.get("application.name") or "").lower()
                pid_str = sink_input.proplist.get("application.process.id")
                try:
                    pid = int(pid_str) if pid_str else sink_input.index
                except Exception:
                    pid = sink_input.index

                if pid in _original_volumes:
                    orig_vol = _original_volumes[pid]
                    if orig_vol <= 0.0:
                        orig_vol = SAFE_RESTORE_VOLUME_FACTOR
                    pulse.volume_set_all_flat(sink_input, orig_vol)
                    restored_apps[pname or str(pid)] = orig_vol

            _original_volumes.clear()
            _is_ducked = False
            _cancel_auto_unduck_watchdog()
    except Exception as e:
        logger.debug(f"Linux pulsectl audio unducking error: {e}")

    return restored_apps


def _duck_macos(volume_factor: float, targets: set[str]) -> dict[str, float]:
    """Execute audio ducking on macOS for media players (Spotify, Music)."""
    global _is_ducked
    ducked_apps: dict[str, float] = {}

    media_apps = [("Spotify", "spotify"), ("Music", "music")]
    for app_display, app_key in media_apps:
        if app_key in targets or "*" in targets or "all" in targets:
            try:
                # Check if app is running
                r = subprocess.run(
                    ["osascript", "-e", f'application "{app_display}" is running'],
                    capture_output=True, text=True, timeout=1
                )
                if r.returncode == 0 and r.stdout.strip() == "true":
                    # Get current sound volume (0-100)
                    r_vol = subprocess.run(
                        ["osascript", "-e", f'tell application "{app_display}" to sound volume'],
                        capture_output=True, text=True, timeout=1
                    )
                    if r_vol.returncode == 0 and r_vol.stdout.strip().isdigit():
                        cur_vol = float(r_vol.stdout.strip())
                        if app_key not in _original_volumes:
                            if cur_vol <= 0.0:
                                cur_vol = float(SAFE_RESTORE_VOLUME_PCT)
                            _original_volumes[app_key] = cur_vol
                        target_vol = max(0, min(100, int(_original_volumes[app_key] * volume_factor)))
                        subprocess.run(
                            ["osascript", "-e", f'tell application "{app_display}" to set sound volume to {target_vol}'],
                            capture_output=True, timeout=1
                        )
                        ducked_apps[app_key] = target_vol / 100.0
            except Exception as e:
                logger.debug(f"macOS ducking failed for {app_display}: {e}")

    if ducked_apps or _original_volumes:
        _is_ducked = True
        _schedule_auto_unduck_watchdog(timeout_s=30.0)

    return ducked_apps


def _unduck_macos(targets: set[str]) -> dict[str, float]:
    """Restore ducked audio on macOS for media players (Spotify, Music)."""
    global _is_ducked
    restored_apps: dict[str, float] = {}

    if not _original_volumes:
        _is_ducked = False
        _cancel_auto_unduck_watchdog()
        return restored_apps

    media_apps = [("Spotify", "spotify"), ("Music", "music")]
    for app_display, app_key in media_apps:
        if app_key in _original_volumes:
            try:
                orig_vol = int(_original_volumes[app_key])
                if orig_vol <= 0:
                    orig_vol = SAFE_RESTORE_VOLUME_PCT
                subprocess.run(
                    ["osascript", "-e", f'tell application "{app_display}" to set sound volume to {orig_vol}'],
                    capture_output=True, timeout=1
                )
                restored_apps[app_key] = orig_vol / 100.0
            except Exception as e:
                logger.debug(f"macOS unducking failed for {app_display}: {e}")

    _original_volumes.clear()
    _is_ducked = False
    _cancel_auto_unduck_watchdog()
    return restored_apps


def duck_media_apps(
    volume_factor: float = DEFAULT_DUCK_FACTOR,
    targets: Optional[set[str]] = None,
    sync: bool = False,
) -> dict[str, float]:
    """
    Lower external media application volume (by default to 30%, i.e. ducking by 70%).

    :param volume_factor: Remaining volume fraction (0.3 = duck by 70%).
    :param targets: Set of process names to target (e.g. spotify.exe, chrome.exe).
    :param sync: If False (default), run in a background daemon thread to avoid blocking audio stream.
    :return: Dict of {process_name: new_volume}.
    """
    target_names = {t.lower() for t in (targets or DEFAULT_MEDIA_PROCESSES)}

    def _worker():
        """Duck media apps under the duck lock using the current platform's implementation."""
        with _duck_lock:
            sys_name = platform.system()
            if sys_name == "Windows":
                return _duck_windows(volume_factor, target_names)
            elif sys_name == "Linux":
                return _duck_linux(volume_factor, target_names)
            elif sys_name == "Darwin":
                return _duck_macos(volume_factor, target_names)
            return {}

    if sync:
        return _worker()
    _worker_pool.submit(_worker)
    return {}


def unduck_media_apps(
    targets: Optional[set[str]] = None,
    sync: bool = False,
) -> dict[str, float]:
    """
    Restore ducked media applications to their exact original volume levels.

    :param targets: Set of process names to target.
    :param sync: If False (default), run in a background daemon thread to avoid blocking audio stream.
    :return: Dict of {process_name: restored_volume}.
    """
    target_names = {t.lower() for t in (targets or DEFAULT_MEDIA_PROCESSES)}

    def _worker():
        """Restore media app volumes under the duck lock using the current platform's implementation."""
        with _duck_lock:
            sys_name = platform.system()
            if sys_name == "Windows":
                return _unduck_windows(target_names)
            elif sys_name == "Linux":
                return _unduck_linux(target_names)
            elif sys_name == "Darwin":
                return _unduck_macos(target_names)
            return {}

    if sync:
        return _worker()
    _worker_pool.submit(_worker)
    return {}


def is_ducked() -> bool:
    """Return whether media ducking is currently active."""
    return _is_ducked


class AudioDuckContext:
    """
    Context manager guaranteeing that media app volumes are ducked during
    speech or an execution task, and ALWAYS restored to original levels upon completion or error.
    """
    def __init__(
        self,
        volume_factor: float = DEFAULT_DUCK_FACTOR,
        targets: Optional[set[str]] = None,
        sync: bool = False,
    ):
        """Store the duck volume factor, target app names and sync flag."""
        self.volume_factor = volume_factor
        self.targets = targets
        self.sync = sync

    def __enter__(self):
        """Duck media app volumes and return the context manager."""
        duck_media_apps(volume_factor=self.volume_factor, targets=self.targets, sync=self.sync)
        return self

    def __exit__(self, exc_type, exc_val, exc_tb):
        """Restore media app volumes; never suppresses exceptions."""
        unduck_media_apps(targets=self.targets, sync=self.sync)
        return False


@contextmanager
def ducked_audio(
    volume_factor: float = DEFAULT_DUCK_FACTOR,
    targets: Optional[set[str]] = None,
    sync: bool = False,
):
    """
    Context manager function to guarantee volume ducking and restoration.
    """
    try:
        duck_media_apps(volume_factor=volume_factor, targets=targets, sync=sync)
        yield
    finally:
        unduck_media_apps(targets=targets, sync=sync)


# Guarantee volume restoration if interpreter shuts down while ducked
atexit.register(lambda: unduck_media_apps(sync=True))

