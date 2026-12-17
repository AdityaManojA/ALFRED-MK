#!/usr/bin/env bash
# Build ALFRED.app (macOS) and put it in ~/Applications, to keep in the Dock.
#
#   tools/build_mac_app.sh
#
# py2app alias mode: the app runs this checkout's code with its .venv, so it shows in the Dock
# as one "ALFRED" tile with its own icon (not Python's), and code edits need no rebuild.
# Run ./run_macos.command --setup first. Rebuild only if this folder moves.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PY="$ROOT/.venv/bin/python"
[ -x "$PY" ] || { echo "No .venv: run ./run_macos.command --setup first." >&2; exit 1; }
"$PY" -m pip install -q "py2app>=0.28"
[ -f "$ROOT/assets/macos/ALFRED.icns" ] || "$PY" "$ROOT/tools/make_mac_icon.py" --icns

BUILD="$(mktemp -d)"
trap 'rm -rf "$BUILD"' EXIT
cat > "$BUILD/setup.py" <<EOF
from setuptools import setup
setup(
    app=["$ROOT/tools/mac_app_main.py"],
    name="ALFRED",
    options={"py2app": {
        "alias": True,
        "iconfile": "$ROOT/assets/macos/ALFRED.icns",
        "plist": {
            "CFBundleName": "ALFRED",
            "CFBundleDisplayName": "ALFRED",
            "CFBundleIdentifier": "com.alfred.mark-x",
            "LSApplicationCategoryType": "public.app-category.productivity",
            "NSMicrophoneUsageDescription": "ALFRED listens for your voice when the PC microphone is on.",
            # without it macOS kills the app the moment a tool opens the camera
            "NSCameraUsageDescription": "ALFRED looks through the camera when you ask him what he sees.",
            "NSLocalNetworkUsageDescription": "ALFRED talks to your Echo and your phone on the local network.",
            "NSAppleEventsUsageDescription": "ALFRED controls apps such as Music and Spotify for you.",
            "NSHighResolutionCapable": True,
        },
    }},
)
EOF
(cd "$BUILD" && "$PY" setup.py -q py2app --dist-dir "$BUILD/dist" >/dev/null)

mkdir -p "$HOME/Applications"
rm -rf "$HOME/Applications/ALFRED.app"
mv "$BUILD/dist/ALFRED.app" "$HOME/Applications/ALFRED.app"
touch "$HOME/Applications/ALFRED.app"          # Finder and the Dock pick up the new icon
echo "Built ~/Applications/ALFRED.app. Open it, then right-click its Dock icon > Options > Keep in Dock."
