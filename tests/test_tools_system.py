from __future__ import annotations

import os
import sys
import time
from pathlib import Path
from types import SimpleNamespace

import pytest

import alfred.tools.system as system
from alfred import paths
from alfred.platform import PlatformError
from alfred.tools import registry


class Proc:
    def __init__(self, pid: int, name: str, cpu: float = 0.0, mb: float = 10.0) -> None:
        self.pid, self._name, self._cpu, self._mb, self.samples = pid, name, cpu, mb, 0

    def name(self) -> str:
        return self._name

    def cpu_percent(self, interval=None) -> float:
        self.samples += 1                       # like psutil: the first call answers 0.0
        return 0.0 if self.samples == 1 else self._cpu

    def memory_info(self):
        return SimpleNamespace(rss=self._mb * 1e6)


class FakePsutil:
    class Error(Exception):
        pass

    def __init__(self, *procs: Proc, battery: bool = True) -> None:
        self.procs = {p.pid: p for p in (Proc(os.getpid(), "Alfred", 3.0, 300.0), *procs)}
        self.battery = battery

    def Process(self, pid: int) -> Proc:
        if pid not in self.procs:
            raise self.Error(pid)
        return self.procs[pid]

    def process_iter(self):
        return list(self.procs.values())

    def cpu_percent(self, interval=None) -> float:
        return 0.0 if interval is None else 37.5

    def virtual_memory(self):
        return SimpleNamespace(percent=50.0, used=8e9, total=16e9)

    def disk_usage(self, path: str):
        return SimpleNamespace(percent=70.0, free=120e9)

    def sensors_battery(self):
        return SimpleNamespace(percent=81.0, power_plugged=False) if self.battery else None

    def boot_time(self) -> float:
        return time.time() - 3700

    def pids(self) -> list[int]:
        return list(self.procs)


@pytest.fixture
def ps(monkeypatch) -> FakePsutil:
    fake = FakePsutil(Proc(77, "Spotify", 12.0, 400.0), Proc(88, "Blender", 180.0, 2000.0),
                      Proc(90, "python", 1.0), Proc(91, "python", 2.0), Proc(55, "launchd"))
    monkeypatch.setitem(sys.modules, "psutil", fake)
    return fake


@pytest.fixture
def procs(ctx):
    """process_manager has a parameter called 'name', which call_tool's own signature takes."""
    return lambda **args: registry.call("process_manager", args, ctx).text


def test_schemas_match_legacy(assert_matches_legacy):
    for name in ("system_status", "system_monitor", "process_manager", "update_app_icon",
                 "game_updater"):
        assert_matches_legacy(name)


def test_status_uses_a_primed_cpu_sample(call_tool, ps):
    snap = system.snapshot()
    assert snap["cpu_percent"] == 37.5              # not the interval-less first-call zero
    assert snap["alfred_cpu_percent"] == 3.0 and snap["alfred_ram_mb"] == 300
    assert snap["uptime"] == "1h 1m" and snap["battery_percent"] == 81
    out = call_tool("system_status")
    assert "CPU is at 37.5 percent" in out and "8 of 16 GB" in out and "120 GB free" in out
    assert "81 percent, on battery" in out and "300 MB" in out
    assert call_tool("system_monitor", action="metrics") == out


def test_status_without_a_battery(call_tool, ps):
    ps.battery = False
    assert "Battery" not in call_tool("system_status")


def test_heavy_lists_use_the_second_sample(call_tool, procs, ps):
    out = procs(action="list_heavy")
    assert out.startswith("Heaviest by CPU: Blender (pid 88): 180 percent of a core, 2000 MB")
    assert procs(action="list_heavy", sort_by="ram").startswith("Heaviest by memory: Blender")
    watch = call_tool("system_monitor", action="watch")
    assert "Blender" in watch and "Spotify" not in watch
    assert "Nothing is above 500 percent" in call_tool("system_monitor", action="watch",
                                                       cpu_threshold=500)


def test_find_is_exact(call_tool, procs, ps):
    assert procs(action="find", name="spotify").startswith("spotify is running: Spotify (pid 77)")
    assert procs(action="find", name="Spot") == \
        "Nothing called exactly Spot is running. Similar names: Spotify."
    assert procs(action="find") == "Which process do you mean?"


def test_kill_waits_for_the_click(call_tool, procs, ps, fake_platform, confirm, fake_session):
    out = procs(action="kill", name="Spotify")
    assert out.startswith("[CONFIRMATION_PENDING]")
    assert fake_platform.called("kill_process") == []
    confirm.resolve("terminate_proc_77", True)
    assert fake_platform.called("kill_process") == [(77,)]
    assert fake_session.said[-1][0] == "Ended Spotify."


def test_kill_declined_does_nothing(call_tool, ps, fake_platform, confirm):
    assert "[CONFIRMATION_PENDING]" in call_tool("system_monitor", action="terminate", pid=88)
    confirm.resolve("terminate_proc_88", False)
    assert fake_platform.called("kill_process") == []


def test_kill_failure_is_a_sentence(call_tool, procs, ps, fake_platform, confirm, fake_session):
    fake_platform.answers["kill_process"] = PlatformError("I could not stop process 77.")
    procs(action="kill", pid=77)
    confirm.resolve("terminate_proc_77", True)
    assert "I could not stop process 77." in fake_session.said[-1][0]


def test_kill_refusals(call_tool, procs, ps, fake_platform, fake_bus):
    from alfred.bus import ConfirmRequested
    for args in ({"pid": os.getpid()}, {"pid": 1}, {"pid": 0}, {"name": "Alfred"}):
        out = procs(action="kill", **args)
        assert "PENDING" not in out, args
    assert call_tool("system_monitor", action="terminate", pid=os.getpid()) == \
        "I will not end that process."
    assert call_tool("system_monitor", action="kill", pid=55) == \
        "launchd is a system process. I will not end it."
    assert call_tool("system_monitor", action="terminate", pid=4040) == \
        "There is no process with id 4040."
    assert "Which pid" in procs(action="kill", name="python")
    assert call_tool("system_monitor", action="terminate") == "Which process id should I end?"
    assert fake_bus.of(ConfirmRequested) == [] and fake_platform.called("kill_process") == []


def test_unsupported_actions_say_so(call_tool, procs, ps):
    for action in ("throttle", "resume"):
        assert "not supported" in call_tool("system_monitor", action=action, pid=77)
    assert call_tool("system_monitor", action="sockets") == \
        "Scanning network connections is not supported."
    for action in ("restart", "suspend", "resume_process"):
        assert "not supported" in procs(action=action, name="Spotify")
    assert procs(action="dance").startswith("Unknown action 'dance'")


@pytest.mark.parametrize("spoken,file", [
    ("Arkham Asylum", "baticon_Arlham_Asylum.png"), ("Batman Beyond", "baticon_Beyond.png"),
    ("Classic Bat", "baticon_Default.png"), ("White Knight Bat", "baticon_White.png"),
    ("Stealth / Transparent", "Trasparent.png"), ("Wayne Crest", "baticon_Default.png")])
def test_icon_names_map_to_files(call_tool, ctx, fake_platform, spoken, file):
    paths.icon(file).parent.mkdir(parents=True, exist_ok=True)
    paths.icon(file).write_bytes(b"png")
    fake_platform.answers["set_app_icon"] = True
    assert call_tool("update_app_icon", icon_name=spoken) == f"The app icon is now {spoken}."
    assert fake_platform.called("set_app_icon") == [(str(paths.icon(file)),)]
    assert ctx.config.get("app_icon") == file


def test_icon_unknown_missing_and_unsupported(call_tool, ctx, fake_platform):
    assert call_tool("update_app_icon", icon_name="Joker").startswith(
        "I do not have an icon called Joker.")
    assert call_tool("update_app_icon", icon_name="beyond") == \
        "The icon file baticon_Beyond.png is missing."
    assert fake_platform.calls == [] and ctx.config.get("app_icon") is None
    paths.icon("x").parent.mkdir(parents=True)
    paths.icon("baticon_Beyond.png").write_bytes(b"png")
    fake_platform.answers["set_app_icon"] = False
    assert "after a restart" in call_tool("update_app_icon", icon_name="beyond")


ACF = '''"AppState"
{
\t"appid"\t\t"%s"
\t"Universe"\t\t"1"
\t"name"\t\t"%s"
\t"StateFlags"\t\t"%s"
\t"SizeOnDisk"\t\t"1000"
\t"BytesToDownload"\t\t"%s"
\t"BytesDownloaded"\t\t"%s"
\t"UserConfig"
\t{
\t\t"name"\t\t"shadowed"
\t}
}
'''


@pytest.fixture
def steam(tmp_paths) -> Path:
    main = Path.home() / "Library/Application Support/Steam/steamapps"
    extra = tmp_paths / "disk2" / "steamapps"
    main.mkdir(parents=True)
    extra.mkdir(parents=True)
    (main / "libraryfolders.vdf").write_text(
        '"libraryfolders"\n{\n\t"1"\n\t{\n\t\t"path"\t\t"%s"\n\t}\n}\n' % extra.parent)
    (main / "appmanifest_570.acf").write_text(ACF % (570, "Dota 2", 4, 0, 0))
    (main / "appmanifest_730.acf").write_text(ACF % (730, "Counter-Strike 2", 1026, 200, 50))
    (extra / "appmanifest_1145360.acf").write_text(ACF % (1145360, "Hades", 6, 0, 0))
    return main


def test_parse_acf():
    m = system.parse_acf(ACF % (570, "Dota 2", 4, 0, 0))
    assert m["appid"] == "570" and m["name"] == "Dota 2" and m["stateflags"] == "4"


def test_steam_list_and_status(call_tool, steam):
    assert call_tool("game_updater", action="list") == \
        "3 Steam games installed: Counter-Strike 2, Dota 2, Hades."
    assert call_tool("game_updater", action="download_status") == (
        "Downloading: Counter-Strike 2 at 25 percent. Update waiting: Hades. "
        "1 of 3 games are up to date.")


def test_steam_urls(call_tool, steam, fake_platform):
    def last() -> str:
        return fake_platform.called("open_url")[-1][0]
    assert call_tool("game_updater", game_name="hades") == "Asked Steam to update Hades."
    assert last() == "steam://update/1145360"
    assert call_tool("game_updater", action="open", game_name="dota") == "Starting Dota 2."
    assert last() == "steam://rungameid/570"
    call_tool("game_updater", action="install", app_id="440")
    assert last() == "steam://install/440"
    call_tool("game_updater", action="install", game_name="Dota 2")
    assert last() == "steam://install/570"
    assert "store search" in call_tool("game_updater", action="install", game_name="Half Life")
    assert last() == "steam://openurl/https://store.steampowered.com/search/?term=Half%20Life"
    n = len(fake_platform.called("open_url"))
    assert call_tool("game_updater", action="update", shutdown_when_done=True) == (
        "Asked Steam to update Hades. Auto-shutdown is not supported, so the computer stays on.")
    assert fake_platform.called("open_url")[n:] == [("steam://update/1145360",)]
    assert call_tool("game_updater", action="open", game_name="Portal") == \
        "Portal is not in the Steam library."
    assert call_tool("game_updater", action="install", app_id="abc") == \
        "A Steam app id is a number."


def test_steam_missing_epic_and_scheduling(call_tool, fake_platform):
    assert call_tool("game_updater", action="list") == \
        "I could not find a Steam library on this computer."
    for args in ({"platform": "epic"}, {"action": "schedule", "hour": 3},
                 {"action": "cancel_schedule"}, {"action": "schedule_status"}):
        assert "Only Steam is supported" in call_tool("game_updater", **args)
    fake_platform.answers["open_url"] = PlatformError("I could not open the browser.")
    assert call_tool("game_updater", action="install", app_id="440") == \
        "I could not open the browser."
