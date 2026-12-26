"""Build Alfred.app, a small alias bundle that starts this checkout:

    python scripts/make_macos_app.py [folder]        (default: ~/Applications)

The bundle holds no code, only a launcher, the icon and an Info.plist. Edits to the
checkout need no rebuild; rebuild only when the folder moves. macOS reads the usage
descriptions from this Info.plist, so the permission prompts say Alfred, not Python."""
from __future__ import annotations

import plistlib
import shutil
import sys
from pathlib import Path

APP_NAME = "Alfred"
BUNDLE_ID = "com.alfred.mark-xi"
USAGE = {
    "NSMicrophoneUsageDescription": "Alfred listens to you through the microphone.",
    # Without this key macOS ends the app the moment a tool opens the camera.
    "NSCameraUsageDescription": "Alfred looks through the camera when you ask it to.",
    "NSLocalNetworkUsageDescription":
        "Alfred talks to your phone and to devices on your network when you pair them.",
    "NSAppleEventsUsageDescription":
        "Alfred controls other apps, such as your browser and music player, when you ask.",
}
LAUNCHER = """#!/bin/bash
# Output of a Dock launch goes nowhere; keep it so a failed start can be read.
mkdir -p "$HOME/.alfred/logs"
exec "{root}/scripts/run_macos.command" "$@" >>"$HOME/.alfred/logs/launch.log" 2>&1
"""


def info_plist(version: str) -> dict:
    return {"CFBundleName": APP_NAME, "CFBundleDisplayName": APP_NAME,
            "CFBundleIdentifier": BUNDLE_ID, "CFBundleExecutable": APP_NAME,
            "CFBundleIconFile": "ALFRED", "CFBundlePackageType": "APPL",
            "CFBundleShortVersionString": version, "CFBundleVersion": version,
            "LSApplicationCategoryType": "public.app-category.productivity",
            "NSHighResolutionCapable": True, **USAGE}


def build(out_dir: Path, root: Path, version: str) -> Path:
    """Write <out_dir>/Alfred.app pointing at the checkout in root; returns the bundle."""
    app = out_dir / f"{APP_NAME}.app"
    if app.exists():
        try:
            mine = plistlib.loads((app / "Contents" / "Info.plist").read_bytes())
        except Exception:
            mine = {}
        if mine.get("CFBundleIdentifier") != BUNDLE_ID:    # never delete someone else's app
            raise FileExistsError(f"{app} is a different app; choose another folder.")
        shutil.rmtree(app)
    contents = app / "Contents"
    (contents / "MacOS").mkdir(parents=True)
    (contents / "Resources").mkdir()
    (contents / "Info.plist").write_bytes(plistlib.dumps(info_plist(version)))
    launcher = contents / "MacOS" / APP_NAME
    launcher.write_text(LAUNCHER.format(root=root), encoding="utf-8", newline="\n")
    launcher.chmod(0o755)
    icon = root / "assets" / "macos" / "ALFRED.icns"
    if icon.is_file():
        shutil.copyfile(icon, contents / "Resources" / "ALFRED.icns")
    return app


def main(argv: list[str] | None = None) -> int:
    args = sys.argv[1:] if argv is None else argv
    if sys.platform != "darwin":
        print("This builds a macOS app; on this system start Alfred with: python -m alfred")
        return 1
    root = Path(__file__).resolve().parent.parent
    sys.path.insert(0, str(root))
    from alfred import __version__
    out_dir = Path(args[0]).expanduser() if args else Path.home() / "Applications"
    out_dir.mkdir(parents=True, exist_ok=True)
    try:
        print(f"Built {build(out_dir, root, __version__)}. Drag it to the Dock.")
    except FileExistsError as e:
        print(e)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
