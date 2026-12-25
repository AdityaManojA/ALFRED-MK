"""ALFRED.app's entry point (macOS): starts ALFRED.

The app is built by tools/build_mac_app.sh in py2app's alias mode, so it runs this checkout's
code with its .venv: edits take effect without rebuilding.
"""
from __future__ import annotations

import os
import runpy
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
# py2app sets sys.frozen even in alias mode; ALFRED would then look for config/ and data/ in the
# bundle instead of this checkout, start with defaults (blue theme, no frost, setup dialog)
sys.__dict__.pop("frozen", None)
# A Dock launch has no LANG: Python then reads every tool's output as ASCII and fails on the
# first "—" in a web page. Child processes inherit it from here.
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


sys.argv = [str(ROOT / "main.py")] + sys.argv[1:]
runpy.run_path(str(ROOT / "main.py"), run_name="__main__")
