"""ALFRED.app's entry point (macOS): starts the Echo bridge if it is paired, then ALFRED.

The app is built by tools/build_mac_app.sh in py2app's alias mode, so it runs this checkout's
code with its .venv: edits take effect without rebuilding.
"""
from __future__ import annotations

import atexit
import os
import runpy
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
# py2app sets sys.frozen even in alias mode; ALFRED would then look for config/ and data/ in the
# bundle instead of this checkout, start with defaults (blue theme, no frost, setup dialog)
sys.__dict__.pop("frozen", None)
# A Dock launch has no LANG: Python then reads every tool's output as ASCII and fails on the
# first "—" in a web page. The child processes (the Echo bridge) inherit it from here.
os.environ.setdefault("LANG", "en_US.UTF-8")
import locale
locale.setlocale(locale.LC_CTYPE, "en_US.UTF-8")

# opened from the Dock, ALFRED's output went nowhere; keep it where the other launchers do
(ROOT / "logs").mkdir(exist_ok=True)
sys.stdout = open(ROOT / "logs" / "alfred.out.log", "a", buffering=1, encoding="utf-8")
sys.stderr = open(ROOT / "logs" / "alfred.err.log", "a", buffering=1, encoding="utf-8")
os.chdir(ROOT)
sys.path.insert(0, str(ROOT))
# sys.executable is the bundle's stub, which has none of the .venv's packages: every
# `sys.executable -m yt_dlp` (the in-app video player) or `-m pip` failed with "No module named"
sys.executable = str(ROOT / ".venv" / "bin" / "python")

# python.org's Python has no CA certificates of its own (see run_macos.command)
try:
    import certifi
    os.environ.setdefault("SSL_CERT_FILE", certifi.where())
    os.environ.setdefault("REQUESTS_CA_BUNDLE", certifi.where())
except ImportError:
    pass


def echo_over_usb() -> bool:
    """The Echo plugged into this Mac by a data cable: carry its link over USB (adb forward),
    so it works on any Wi-Fi, even one where the Mac and the Echo cannot see each other
    (an IPv6-only hotspot, a 5 GHz-only network, guest Wi-Fi)."""
    adb = Path.home() / "Library/Android/sdk/platform-tools/adb"
    try:
        out = subprocess.run([str(adb), "devices"], capture_output=True, text=True, timeout=10).stdout
        if not any(l.endswith("\tdevice") and ":" not in l for l in out.splitlines()[1:]):
            return False
        return subprocess.run([str(adb), "forward", "tcp:16700", "tcp:16700"],
                              capture_output=True, timeout=10).returncode == 0
    except (OSError, subprocess.TimeoutExpired):
        return False


def start_bridge() -> None:
    """The Echo bridge, when it has been paired and the Echo's address is known."""
    addr_file = ROOT / "data" / "echo_address.txt"
    if not (Path.home() / ".alfred_echo_bridge.json").exists() or not addr_file.exists():
        return
    py = ROOT / ".venv" / "bin" / "python"
    subprocess.run(["pkill", "-f", r"echo_bridge\.py"], capture_output=True)
    (ROOT / "logs").mkdir(exist_ok=True)
    log = open(ROOT / "logs" / "echo_bridge.err.log", "ab")
    proc = subprocess.Popen(
        [str(py if py.exists() else sys.executable), "-u", "tools/echo_bridge.py",
         "--echo", "127.0.0.1" if echo_over_usb() else addr_file.read_text().strip(), "--wake", "alfred", "--follow-up", "7"],
        stdout=subprocess.DEVNULL, stderr=log, stdin=subprocess.DEVNULL)
    atexit.register(proc.terminate)


start_bridge()
sys.argv = [str(ROOT / "main.py")] + sys.argv[1:]
runpy.run_path(str(ROOT / "main.py"), run_name="__main__")
