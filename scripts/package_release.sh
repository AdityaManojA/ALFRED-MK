#!/bin/bash
# Builds one release archive into dist/. The release workflow runs it on each system.
# Usage: scripts/package_release.sh macos-arm64|macos-x86_64|linux-x86_64|windows-x86_64
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
NAME="${1:-}"
cd "$ROOT"

case "$NAME" in
  macos-arm64) export CARGO_BUILD_TARGET=aarch64-apple-darwin ;;
  macos-x86_64)
    # As in Info.plist. For the old default of this target the linker wants a Swift library that is nowhere.
    export CARGO_BUILD_TARGET=x86_64-apple-darwin MACOSX_DEPLOYMENT_TARGET=13.4
    ;;
  linux-x86_64 | windows-x86_64) ;;
  *)
    echo "Usage: scripts/package_release.sh macos-arm64|macos-x86_64|linux-x86_64|windows-x86_64" >&2
    exit 1
    ;;
esac

mkdir -p dist
if [[ "$NAME" == macos-* ]]; then
  ALFRED_RELEASE=1 scripts/make_macos_app.sh dist
  if otool -L dist/Alfred.app/Contents/MacOS/Alfred | grep '@rpath'; then
    echo "The program needs a library that is not on every Mac." >&2
    exit 1
  fi
  COPYFILE_DISABLE=1 tar -czf "dist/alfred-$NAME.tar.gz" -C dist Alfred.app
  exit 0
fi

cargo build --release --locked -p alfred
STAGE=dist/alfred
rm -rf "$STAGE"
mkdir -p "$STAGE/models" "$STAGE/config" "$STAGE/spec"
EXE=alfred
[[ "$NAME" != windows-* ]] || EXE=alfred.exe
cp "${CARGO_TARGET_DIR:-target}/release/$EXE" "$STAGE/$EXE"
# As in make_macos_app.sh.
for model in alfred.onnx speaker_verifier.onnx melspectrogram.onnx embedding_model.onnx; do
  cp "models/$model" "$STAGE/models/$model"
done
cp -R assets Icons LICENSE "$STAGE/"
cp spec/prompt.txt "$STAGE/spec/prompt.txt"
cp config/protocols.yaml config/*.png config/*.ico "$STAGE/config/"
if [[ "$NAME" == windows-* ]]; then
  # The Visual C++ runtime, which a new PC does not have. Windows looks beside the program first.
  redist="${VCToolsRedistDir:-}"
  redist="${redist//\\//}"
  shopt -s nullglob
  crt=("${redist:-/nowhere}"/x64/Microsoft.VC*.CRT)
  [[ ${#crt[@]} -gt 0 ]] || crt=(
    "C:/Program Files/Microsoft Visual Studio"/*/*/VC/Redist/MSVC/*/x64/Microsoft.VC*.CRT
    "C:/Program Files (x86)/Microsoft Visual Studio"/*/*/VC/Redist/MSVC/*/x64/Microsoft.VC*.CRT
  )
  # The highest version: an older runtime than the compiler's is not enough.
  newest="$(printf '%s\n' "${crt[@]}" | sed 's|.*/MSVC/\(.*\)|\1\t&|' | sort -V | tail -1 | cut -f2)"
  [[ -z "$newest" ]] || cp "$newest"/*.dll "$STAGE/"
  for dll in vcruntime140 vcruntime140_1 msvcp140; do
    if [[ ! -f "$STAGE/$dll.dll" ]]; then
      echo "$dll.dll of the Visual C++ runtime was not found." >&2
      exit 1
    fi
  done
  (cd dist && powershell.exe -NoProfile -Command "Compress-Archive -Force -Path alfred -DestinationPath alfred-$NAME.zip")
else
  # install.sh puts it into the application menu, with config/alfred.png as its icon.
  cp packaging/linux/alfred.desktop "$STAGE/"
  tar -czf "dist/alfred-$NAME.tar.gz" -C dist alfred
fi
