#!/bin/bash
# Builds Alfred.app: the release binary with its models, assets, icon and a signature.
# Usage: scripts/make_macos_app.sh [--dry-run] [folder]     (default folder: dist in the checkout)
set -euo pipefail

APP_NAME="Alfred"
BUNDLE_ID="com.alfred.mark-xii"
LEGACY_BUNDLE_ID="com.alfred.mark-xi"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"

usage() {
  cat <<'EOF'
Usage: scripts/make_macos_app.sh [--dry-run] [folder]

Builds the release binary (cargo build --release -p alfred) and writes Alfred.app into
folder, default dist/ in the checkout. An existing Alfred.app is replaced only when it is one of
ours (bundle id com.alfred.mark-xii or com.alfred.mark-xi); anything else is refused.

  --dry-run   print the steps and the destination; build and write nothing
  -h, --help  show this help

Signing: codesign uses the identity in ALFRED_SIGN_ID, else "Alfred Local Signing" when the
keychain has it, with the hardened runtime and the audio, camera and Apple Events
entitlements. Without either, ad hoc signing (-). macOS ties privacy permissions to the
signature, so every ad hoc build loses them.
EOF
}

fail() {
  echo "$*" >&2
  exit 1
}

DRY_RUN=0
FOLDER=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    -h | --help) usage; exit 0 ;;
    --dry-run) DRY_RUN=1 ;;
    -*) usage >&2; fail "Unknown option: $1" ;;
    *)
      [[ -z "$FOLDER" ]] || fail "Give one folder only."
      FOLDER="$1"
      ;;
  esac
  shift
done

[[ "$(uname -s)" == "Darwin" ]] || fail "This script builds a macOS app. On this system run scripts/install.sh instead."

FOLDER="${FOLDER:-$ROOT/dist}"
case "$FOLDER" in
  "~" | "~/"*) FOLDER="$HOME${FOLDER#"~"}" ;;
esac
DEST="$FOLDER/$APP_NAME.app"

VERSION="$(awk '/^\[workspace\.package\]/ { f = 1; next } /^\[/ { f = 0 } f && /^version[[:space:]]*=/ { sub(/^[^"]*"/, ""); sub(/".*$/, ""); print; exit }' "$ROOT/Cargo.toml")"
[[ "$VERSION" =~ ^[0-9]+(\.[0-9]+)*([-+][0-9A-Za-z.-]+)?$ ]] || fail "No valid version in $ROOT/Cargo.toml."

TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
case "$TARGET_DIR" in
  /*) ;;
  *) TARGET_DIR="$ROOT/$TARGET_DIR" ;;
esac

# Refuses to replace an app that is not ours. Read-only, so it is safe in a dry run.
check_replaceable() {
  [[ -e "$DEST" ]] || return 0
  local id
  id="$(plutil -extract CFBundleIdentifier raw -o - "$DEST/Contents/Info.plist" 2>/dev/null || true)"
  if [[ "$id" != "$BUNDLE_ID" && "$id" != "$LEGACY_BUNDLE_ID" ]]; then
    fail "Refusing to replace $DEST: it is not an Alfred app (bundle id: ${id:-unknown}). Choose another folder."
  fi
}

# A local self-signed identity, when the keychain has one, keeps the signature (and so the
# privacy permissions) the same across rebuilds.
LOCAL_ID="Alfred Local Signing"
if [[ -z "${ALFRED_SIGN_ID:-}${ALFRED_RELEASE:-}" ]] && security find-identity -p codesigning 2>/dev/null | grep -q "\"$LOCAL_ID\""; then
  ALFRED_SIGN_ID="$LOCAL_ID"
fi

warn_ad_hoc() {
  [[ -z "${ALFRED_SIGN_ID:-}" ]] || return 0
  cat >&2 <<EOF

WARNING: no signing identity, so this build is signed ad hoc. macOS will treat every rebuild as
a new app: Accessibility, Screen Recording and the other permissions are lost each time, while
System Settings may still show their switches on.
To keep them, create an identity once:
  1. Open Keychain Access. Menu Keychain Access > Certificate Assistant > Create a Certificate.
  2. Name: $LOCAL_ID   Identity Type: Self Signed Root   Certificate Type: Code Signing
  3. Run this script again. It finds the identity by that name.

EOF
}

# macOS keeps a permission for whatever the designated requirement names: the certificate is the
# same in every build, a code hash (cdhash) is not.
check_requirement() {
  local req
  req="$(codesign -d -r- "$1" 2>/dev/null)" || fail "codesign could not read the signature of $1."
  if [[ "$req" != *"certificate "* && "$req" != *"anchor apple"* ]] || [[ "$req" == *cdhash* ]]; then
    fail "The signature does not name the certificate, so permissions would be lost with every rebuild. Nothing was replaced. Requirement: $req"
  fi
}

if [[ "$DRY_RUN" -eq 1 ]]; then
  check_replaceable
  warn_ad_hoc
  cat <<EOF
Dry run: nothing is built or written.
  1. cargo build --release -p alfred   (in $ROOT; binary in $TARGET_DIR/release/alfred)
  2. stage $APP_NAME.app ($BUNDLE_ID, version $VERSION) in a temporary folder inside $FOLDER
  3. copy the binary to Contents/MacOS/$APP_NAME; ALFRED.icns, models (alfred.onnx,
     speaker_verifier.onnx, melspectrogram.onnx, embedding_model.onnx), assets/, Icons/,
     spec/prompt.txt, config/protocols.yaml and config/*.png, config/*.ico to Contents/Resources
  4. write data_root.txt ($ROOT) and Info.plist; plutil -lint
  5. codesign (ALFRED_SIGN_ID: ${ALFRED_SIGN_ID:-not set, ad hoc}); codesign --verify; with an identity,
     check that the signature names the certificate and not a code hash
  6. replace $DEST with the staged bundle
EOF
  exit 0
fi

command -v cargo >/dev/null 2>&1 || fail "cargo was not found. Install Rust from https://rustup.rs, then run this again."
check_replaceable
mkdir -p "$FOLDER"

(cd "$ROOT" && cargo build --release -p alfred)
BIN="$TARGET_DIR/${CARGO_BUILD_TARGET:+$CARGO_BUILD_TARGET/}release/alfred"
[[ -x "$BIN" ]] || fail "The release binary was not found at $BIN."

# The staging folder sits next to the destination, so the final move is a rename.
STAGE="$(mktemp -d "$FOLDER/.alfred-build.XXXXXX")"
trap 'rm -rf "$STAGE"' EXIT
APP="$STAGE/$APP_NAME.app"
CONTENTS="$APP/Contents"
RES="$CONTENTS/Resources"
mkdir -p "$CONTENTS/MacOS" "$RES/models" "$RES/config" "$RES/spec"

cp "$BIN" "$CONTENTS/MacOS/$APP_NAME"
cp "$ROOT/assets/macos/ALFRED.icns" "$RES/ALFRED.icns"
for model in alfred.onnx speaker_verifier.onnx melspectrogram.onnx embedding_model.onnx; do
  cp "$ROOT/models/$model" "$RES/models/$model"
done
cp -R "$ROOT/assets" "$RES/assets"
cp -R "$ROOT/Icons" "$RES/Icons"
cp "$ROOT/spec/prompt.txt" "$RES/spec/prompt.txt"
cp "$ROOT/config/protocols.yaml" "$RES/config/protocols.yaml"
for image in "$ROOT"/config/*.png "$ROOT"/config/*.ico; do
  cp "$image" "$RES/config/"
done
# The data folder: where the user's keys, memory and playlist are read and written.
# A release for other computers has none: it uses ~/.alfred/data.
[[ -n "${ALFRED_RELEASE:-}" ]] || printf '%s\n' "$ROOT" > "$RES/data_root.txt"

cat > "$CONTENTS/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>$APP_NAME</string>
  <key>CFBundleDisplayName</key><string>$APP_NAME</string>
  <key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
  <key>CFBundleExecutable</key><string>$APP_NAME</string>
  <key>CFBundleIconFile</key><string>ALFRED</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.productivity</string>
  <key>LSUIElement</key><false/>
  <key>LSMinimumSystemVersion</key><string>13.4</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>Alfred listens to you through the microphone.</string>
  <key>NSCameraUsageDescription</key><string>Alfred looks through the camera when you ask it to.</string>
  <key>NSLocalNetworkUsageDescription</key><string>Alfred talks to your phone and to devices on your network when you pair them.</string>
  <key>NSAppleEventsUsageDescription</key><string>Alfred controls other apps, such as your browser and music player, when you ask.</string>
  <key>NSScreenCaptureUsageDescription</key><string>Alfred looks at your screen when you ask what is on it.</string>
</dict>
</plist>
PLIST
plutil -lint "$CONTENTS/Info.plist"

# Copied files can carry Finder attributes, which codesign rejects.
xattr -cr "$APP"

if [[ -n "${ALFRED_SIGN_ID:-}" ]]; then
  ENTITLEMENTS="$STAGE/entitlements.plist"
  cat > "$ENTITLEMENTS" <<'ENTITLEMENTS_PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>com.apple.security.device.audio-input</key><true/>
  <key>com.apple.security.device.camera</key><true/>
  <key>com.apple.security.automation.apple-events</key><true/>
</dict>
</plist>
ENTITLEMENTS_PLIST
  codesign --force --options runtime --entitlements "$ENTITLEMENTS" --sign "$ALFRED_SIGN_ID" "$APP"
else
  codesign --force --sign - "$APP"
fi
codesign --verify --strict --verbose=2 "$APP"
[[ -z "${ALFRED_SIGN_ID:-}" ]] || check_requirement "$APP"

check_replaceable
rm -rf "$DEST"
mv "$APP" "$DEST"
echo "Built $DEST (version $VERSION)."
warn_ad_hoc
