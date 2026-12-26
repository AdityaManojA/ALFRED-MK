"""Computer health, processes, the app icon and the Steam library."""
from __future__ import annotations

import os
import re
import time
from pathlib import Path
from typing import Any
from urllib.parse import quote

from alfred import paths
from alfred.tools import B, I, N, S, ToolContext, ToolError, arg_int, arg_num, arg_str, tool

# Ending one of these takes the desktop session down with it.
_PROTECTED = frozenset({
    "kernel_task", "launchd", "windowserver", "loginwindow", "systemd", "init", "kthreadd",
    "system", "system idle process", "registry", "smss", "csrss", "wininit", "winlogon",
    "services", "lsass", "svchost", "dwm", "explorer",
})
_NO_PRIORITY = ("Pausing a process or changing its priority is not supported. "
                "I can end a process instead.")
_NO_SOCKETS = "Scanning network connections is not supported."
_NO_RESTART = "Restarting, pausing and resuming a process are not supported. I can end one."


def _base(name: str) -> str:
    return re.sub(r"\.(exe|app)$", "", name.strip().lower())


def _sample(ps: Any, procs: list[Any]) -> tuple[float, list[tuple[Any, float]]]:
    """System CPU and each process's CPU, all measured over the same 0.1 s window."""
    live = []
    for p in procs:
        try:
            p.cpu_percent(None)     # the first call only starts the counter and answers 0.0
            live.append(p)
        except ps.Error:
            continue
    total = ps.cpu_percent(interval=0.1)
    out = []
    for p in live:
        try:
            out.append((p, p.cpu_percent(None)))
        except ps.Error:
            continue
    return total, out


def snapshot() -> dict[str, Any]:
    """One reading of the machine and of this app."""
    import psutil as ps
    me = ps.Process(os.getpid())
    cpu, mine = _sample(ps, [me])
    vm, disk = ps.virtual_memory(), ps.disk_usage(str(Path.home()))
    battery = getattr(ps, "sensors_battery", lambda: None)()
    minutes = int(max(0.0, time.time() - ps.boot_time()) // 60)
    return {
        "cpu_percent": round(cpu, 1), "ram_percent": round(vm.percent, 1),
        "ram_used_gb": round(vm.used / 1e9, 1), "ram_total_gb": round(vm.total / 1e9, 1),
        "disk_percent": round(disk.percent, 1), "disk_free_gb": round(disk.free / 1e9, 1),
        "battery_percent": None if battery is None else round(battery.percent),
        "battery_plugged": None if battery is None else bool(battery.power_plugged),
        "uptime": f"{minutes // 60}h {minutes % 60}m", "process_count": len(ps.pids()),
        "alfred_cpu_percent": round(mine[0][1], 1) if mine else 0.0,
        "alfred_ram_mb": round(me.memory_info().rss / 1e6),
    }


def _status_text() -> str:
    s = snapshot()
    parts = [
        f"CPU is at {s['cpu_percent']:g} percent.",
        f"Memory: {s['ram_used_gb']:g} of {s['ram_total_gb']:g} GB used, "
        f"{s['ram_percent']:g} percent.",
        f"Disk: {s['disk_percent']:g} percent used, {s['disk_free_gb']:g} GB free.",
    ]
    if s["battery_percent"] is not None:
        parts.append(f"Battery: {s['battery_percent']} percent, "
                     f"{'plugged in' if s['battery_plugged'] else 'on battery'}.")
    parts.append(f"Up for {s['uptime']} with {s['process_count']} processes.")
    parts.append(f"This app uses {s['alfred_cpu_percent']:g} percent of a core "
                 f"and {s['alfred_ram_mb']} MB.")
    return " ".join(parts)


def _rows(ps: Any) -> list[dict[str, Any]]:
    """Every readable process: pid, name, CPU (percent of one core), memory in MB."""
    rows = []
    for p, cpu in _sample(ps, list(ps.process_iter()))[1]:
        try:
            name = p.name()
        except ps.Error:
            continue
        try:
            mb = p.memory_info().rss / 1e6
        except ps.Error:            # other users' processes on macOS
            mb = 0.0
        rows.append({"pid": p.pid, "name": name, "cpu": cpu, "mb": mb})
    return rows


def _line(r: dict[str, Any]) -> str:
    return f"{r['name']} (pid {r['pid']}): {r['cpu']:.0f} percent of a core, {r['mb']:.0f} MB"


def _kill(ctx: ToolContext, pid: int) -> str:
    """The only way a process is ended: on-screen confirmation, then the platform."""
    import psutil as ps
    if pid <= 1 or pid in (os.getpid(), os.getppid()):
        raise ToolError("I will not end that process.")
    try:
        name = ps.Process(pid).name()
    except ps.Error:
        raise ToolError(f"There is no process with id {pid}.") from None
    if _base(name) in _PROTECTED:
        raise ToolError(f"{name} is a system process. I will not end it.")

    def run() -> str:
        ctx.platform.kill_process(pid)
        return f"Ended {name}."
    return ctx.confirm(f"terminate_proc_{pid}", f"End {name}",
                       f"Process {pid} will be closed. Unsaved work in it is lost.", run)


def _action(args: dict, aliases: dict[str, str], default: str) -> str:
    raw = arg_str(args, "action", default).lower().replace(" ", "_").replace("-", "_")
    if raw not in aliases:
        names = " | ".join(dict.fromkeys(aliases.values()))
        raise ToolError(f"Unknown action '{raw}'. Use one of: {names}.")
    return aliases[raw]


@tool(name="system_status",
      description="Reads the computer's health right now: CPU, memory, disk, battery, uptime, "
                  "process count and this app's own CPU and memory use. Use only when the user "
                  "asks about performance, memory, battery or resource usage.",
      once_per_request=True)
def system_status(args: dict, ctx: ToolContext) -> str:
    return _status_text()


_MONITOR = {"status": "status", "metrics": "status", "watch": "watch", "process_tree": "watch",
            "processes": "watch", "throttle": "throttle", "lower_priority": "throttle",
            "resume": "throttle", "terminate": "terminate", "kill": "terminate",
            "sockets": "sockets", "connections": "sockets"}


@tool(name="system_monitor",
      description="Inspects system load and runaway processes. status gives the health "
                  "reading, watch lists processes above the CPU threshold, terminate ends a "
                  "process by pid after an on-screen confirmation.",
      params={"action": S("status | watch | throttle | resume | terminate | sockets"),
              "pid": I("Process id to terminate"),
              "pause": B("Unused; pausing is not supported"),
              "cpu_threshold": N("CPU percent of one core that counts as heavy (default 90)"),
              "duration": N("Unused; the reading is taken once")},
      required=["action"])
def system_monitor(args: dict, ctx: ToolContext) -> str:
    action = _action(args, _MONITOR, "status")
    if action == "status":
        return _status_text()
    if action == "throttle":
        return _NO_PRIORITY
    if action == "sockets":
        return _NO_SOCKETS
    if action == "terminate":
        if "pid" not in args:
            return "Which process id should I end?"
        return _kill(ctx, arg_int(args, "pid"))
    import psutil as ps
    limit = arg_num(args, "cpu_threshold", 90.0)
    rows = sorted(_rows(ps), key=lambda r: r["cpu"], reverse=True)
    heavy = [r for r in rows if r["cpu"] >= limit][:8]
    if heavy:
        return f"Above {limit:g} percent of a core right now: " + "; ".join(map(_line, heavy))
    return (f"Nothing is above {limit:g} percent of a core right now. Heaviest: "
            + "; ".join(map(_line, rows[:3])))


_PROCESS = {"list_heavy": "list", "top": "list", "what_is_heavy": "list", "cpu_hogs": "list",
            "ram_hogs": "list", "find": "find", "search": "find", "is_running": "find",
            "kill": "kill", "terminate": "kill", "end": "kill", "close_process": "kill",
            "restart": "no", "suspend": "no", "pause_process": "no", "resume_process": "no",
            "unpause_process": "no"}


@tool(name="process_manager",
      description="Lists the heaviest running processes, checks whether a program is running, "
                  "or ends one by exact name or pid after an on-screen confirmation.",
      params={"action": S("list_heavy | find | kill | restart | suspend | resume_process"),
              "name": S("Exact process name, for example 'Spotify'"),
              "pid": I("Process id; more precise than a name"),
              "sort_by": S("cpu | ram: order for list_heavy (default cpu)")},
      required=["action"])
def process_manager(args: dict, ctx: ToolContext) -> str:
    action = _action(args, _PROCESS, "list_heavy")
    if action == "no":
        return _NO_RESTART
    import psutil as ps
    if action == "kill" and "pid" in args:
        return _kill(ctx, arg_int(args, "pid"))
    rows = _rows(ps)
    if action == "list":
        by_ram = (arg_str(args, "sort_by").lower() in ("ram", "memory", "mem")
                  or arg_str(args, "action").lower() == "ram_hogs")
        rows.sort(key=lambda r: r["mb" if by_ram else "cpu"], reverse=True)
        return f"Heaviest by {'memory' if by_ram else 'CPU'}: " + "; ".join(map(_line, rows[:8]))
    name = arg_str(args, "name")
    if not name:
        return "Which process do you mean?"
    hits = [r for r in rows if _base(r["name"]) == _base(name) and r["pid"] != os.getpid()]
    if not hits:
        close = sorted({r["name"] for r in rows if _base(name) in _base(r["name"])})[:5]
        hint = f" Similar names: {', '.join(close)}." if close else ""
        return f"Nothing called exactly {name} is running.{hint}"
    if action == "find":
        return f"{name} is running: " + "; ".join(map(_line, hits[:8]))
    if len(hits) > 1:
        ids = ", ".join(str(r["pid"]) for r in hits[:10])
        return f"{len(hits)} processes are called {name}: pids {ids}. Which pid should I end?"
    return _kill(ctx, hits[0]["pid"])


# keyword in the spoken name -> file under Icons/ (the legacy spellings are the real names)
_ICONS = (("arkham", "baticon_Arlham_Asylum.png"), ("asylum", "baticon_Arlham_Asylum.png"),
          ("beyond", "baticon_Beyond.png"), ("white", "baticon_White.png"),
          ("stealth", "Trasparent.png"), ("transparent", "Trasparent.png"),
          ("classic", "baticon_Default.png"), ("default", "baticon_Default.png"),
          ("wayne", "baticon_Default.png"))


@tool(name="update_app_icon",
      description="Switches the application icon. Use when the user asks to change the app "
                  "icon. Names: Arkham Asylum, Batman Beyond, Classic Bat, White Bat, Stealth.",
      params={"icon_name": S("Arkham Asylum | Batman Beyond | Classic Bat | White Bat | "
                             "Stealth | Wayne Crest")},
      required=["icon_name"], scheduling="WHEN_IDLE", declare_behavior=True)
def update_app_icon(args: dict, ctx: ToolContext) -> str:
    spoken = arg_str(args, "icon_name")
    file = next((f for key, f in _ICONS if key in spoken.lower()), "")
    if not file:
        return (f"I do not have an icon called {spoken}. Choose Arkham Asylum, Batman Beyond, "
                "Classic Bat, White Bat or Stealth.")
    path = paths.icon(file)
    if not path.is_file():
        return f"The icon file {file} is missing."
    ctx.config.set("app_icon", file)
    if ctx.platform.set_app_icon(str(path)):
        return f"The app icon is now {spoken}."
    return f"Saved {spoken} as the app icon. It will show after a restart."


# ---- Steam ----
_STEAM_HOMES = ("Library/Application Support/Steam", ".steam/steam", ".local/share/Steam")
_NO_GAMES = "Only Steam is supported, and scheduled updates and auto-shutdown are not."
_GAMES = {"update": "update", "install": "install", "download": "install", "list": "list",
          "list_games": "list", "download_status": "status", "status": "status",
          "open": "open", "launch": "open", "play": "open", "schedule": "no",
          "cancel_schedule": "no", "schedule_status": "no"}


def parse_acf(text: str) -> dict[str, str]:
    """Flat "key" "value" pairs of a Steam manifest; the first occurrence of a key wins."""
    out: dict[str, str] = {}
    for key, value in re.findall(r'"([^"]+)"[ \t]+"([^"]*)"', text):
        out.setdefault(key.lower(), value)
    return out


def _read(path: Path) -> str:
    try:
        return path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return ""


def steam_games() -> list[dict[str, Any]] | None:
    """Installed games from every local library, or None when Steam is not installed."""
    roots = [Path.home() / h for h in _STEAM_HOMES]
    roots += [Path(os.environ[v]) / "Steam" for v in ("ProgramFiles(x86)", "ProgramFiles")
              if os.environ.get(v)]
    roots = [r for r in roots if (r / "steamapps").is_dir()]
    if not roots:
        return None
    libs = {r.resolve() for r in roots}
    for r in roots:
        for extra in re.findall(r'"path"\s+"([^"]+)"', _read(r / "steamapps/libraryfolders.vdf")):
            libs.add(Path(extra.replace("\\\\", "\\")).resolve())
    games: dict[str, dict[str, Any]] = {}
    for lib in sorted(libs):
        for manifest in sorted((lib / "steamapps").glob("appmanifest_*.acf")):
            m = parse_acf(_read(manifest))
            if m.get("appid", "").isdigit() and m.get("name"):
                flags, todo, done = (int(m[k]) if m.get(k, "").isdigit() else 0 for k in
                                     ("stateflags", "bytestodownload", "bytesdownloaded"))
                # StateFlags bits: 4 installed, 2 update required, 1024 update started,
                # 1048576 downloading
                state = ("downloading" if flags & (1024 | 1048576) else
                         "ready" if flags == 4 else "pending")
                games[m["appid"]] = {"id": m["appid"], "name": m["name"], "state": state,
                                     "percent": round(100 * done / todo) if todo else None}
    return sorted(games.values(), key=lambda g: g["name"].lower())


@tool(name="game_updater",
      description="Steam games: list installed games, install, update or open one, and report "
                  "download status. Use for any Steam request instead of the browser. Epic "
                  "Games, scheduled updates and auto-shutdown are not supported.",
      params={"action": S("update | install | list | download_status | open | schedule | "
                          "cancel_schedule | schedule_status"),
              "platform": S("steam (epic is not supported)"),
              "game_name": S("Game name; a partial name is enough"),
              "app_id": S("Steam app id, for install"),
              "hour": I("Unused; scheduling is not supported"),
              "minute": I("Unused; scheduling is not supported"),
              "shutdown_when_done": B("Unused; auto-shutdown is not supported")})
def game_updater(args: dict, ctx: ToolContext) -> str:
    action = _action(args, _GAMES, "update")
    if action == "no" or arg_str(args, "platform").lower() == "epic":
        return _NO_GAMES
    wanted, app_id = arg_str(args, "game_name"), arg_str(args, "app_id")
    if action == "install" and app_id:
        if not app_id.isdigit():
            return "A Steam app id is a number."
        ctx.platform.open_url(f"steam://install/{app_id}")
        return f"Steam is opening the install window for app {app_id}."
    games = steam_games()
    if games is None and not (action == "install" and wanted):
        return "I could not find a Steam library on this computer."
    games = games or []
    match = [g for g in games if wanted.lower() in g["name"].lower()] if wanted else []
    exact = [g for g in match if g["name"].lower() == wanted.lower()]
    game = (exact or match or [None])[0]
    if action == "list":
        if not games:
            return "No Steam games are installed."
        return f"{len(games)} Steam games installed: " + ", ".join(g["name"] for g in games) + "."
    if action == "status":
        busy = [f"{g['name']}" + (f" at {g['percent']} percent" if g["percent"] is not None else "")
                for g in games if g["state"] == "downloading"]
        waiting = [g["name"] for g in games if g["state"] == "pending"]
        ready = sum(g["state"] == "ready" for g in games)
        return " ".join(filter(None, (
            f"Downloading: {', '.join(busy)}." if busy else "Nothing is downloading.",
            f"Update waiting: {', '.join(waiting)}." if waiting else "",
            f"{ready} of {len(games)} games are up to date.")))
    if wanted and game is None:
        if action != "install":
            return f"{wanted} is not in the Steam library."
        ctx.platform.open_url("steam://openurl/https://store.steampowered.com/search/?term="
                              + quote(wanted))
        return f"I do not know the Steam id of {wanted}, so I opened the store search for it."
    note = (" Auto-shutdown is not supported, so the computer stays on."
            if args.get("shutdown_when_done") in (True, "true", "True") else "")
    if action == "update" and game is None:
        todo = [g for g in games if g["state"] == "pending"]
        for g in todo:
            ctx.platform.open_url(f"steam://update/{g['id']}")
        if not todo:
            return f"All {len(games)} Steam games are up to date or already downloading.{note}"
        return f"Asked Steam to update {', '.join(g['name'] for g in todo)}.{note}"
    if game is None:
        return "Which game do you mean?"
    url, said = {"update": ("update", "Asked Steam to update"),
                 "install": ("install", "Steam is opening the install window for"),
                 "open": ("rungameid", "Starting")}[action]
    ctx.platform.open_url(f"steam://{url}/{game['id']}")
    return f"{said} {game['name']}.{note}"
