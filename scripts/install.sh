#!/bin/bash
# Installs Alfred.
#
#   curl -fsSL https://github.com/AdityaManojA/ALFRED-MK/releases/latest/download/install.sh | bash
#       fetches the newest release for this computer, checks its SHA-256 and installs it:
#       ~/Applications/Alfred.app on macOS; ~/.local/share/alfred, ~/.local/bin/alfred and a menu
#       entry on Linux.
#   scripts/install.sh [folder]            in a checkout: builds from it (folder: macOS only)
#   scripts/install.sh --release [folder]  in a checkout: the newest release all the same
#
# ALFRED_RELEASE_URL=<address> takes the files from another place, for tests.
set -euo pipefail

fail() {
  echo "$*" >&2
  exit 1
}

build_from() {
  local root="$1"
  shift
  command -v cargo >/dev/null 2>&1 ||
    fail "Rust (cargo) was not found. Install it from https://rustup.rs, then run this again. Or install a release: scripts/install.sh --release"
  if [[ "$(uname -s)" == "Darwin" ]]; then
    [[ $# -gt 0 ]] || set -- "$HOME/Applications"
    exec "$root/scripts/make_macos_app.sh" "$@"
  fi
  # The folder and options belong to the macOS app; do not start a long build over a typo.
  [[ $# -eq 0 ]] || fail "Arguments apply to macOS only. Run scripts/install.sh without any."
  cd "$root"
  cargo build --release -p alfred
  echo "Built the alfred binary in the cargo target folder (target/release/alfred unless CARGO_TARGET_DIR is set)."
  echo "Run it from the checkout with: cargo run --release -p alfred"
  echo "This adds no entry to the application menu; scripts/install.sh --release does."
}

platform() {
  case "$(uname -s)" in
    Darwin)
      # A shell under Rosetta says x86_64 on Apple silicon too.
      if [[ "$(uname -m)" == arm64 || "$(sysctl -n hw.optional.arm64 2>/dev/null || true)" == 1 ]]; then
        echo macos-arm64
      else
        echo macos-x86_64
      fi
      ;;
    Linux)
      [[ "$(uname -m)" == x86_64 ]] || fail "There is no release for Linux on $(uname -m). Build from a checkout instead."
      echo linux-x86_64
      ;;
    *) fail "On Windows use install.ps1. On other systems build from a checkout." ;;
  esac
}

sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d ' ' -f 1
}

# Refuses to replace what is not Alfred.
check_replaceable() {
  local dest="$1" id
  [[ -e "$dest" ]] || return 0
  if [[ "$dest" == *.app ]]; then
    id="$(plutil -extract CFBundleIdentifier raw -o - "$dest/Contents/Info.plist" 2>/dev/null || true)"
    [[ "$id" == com.alfred.mark-xii || "$id" == com.alfred.mark-xi ]] && return 0
  else
    [[ -f "$dest/alfred" && -f "$dest/models/alfred.onnx" && ! -e "$dest/Cargo.toml" ]] && return 0
  fi
  fail "Refusing to replace $dest: it is not an installed Alfred. Choose another folder."
}

# An app built from a checkout keeps its data there. A release has no such note, so the place is remembered
# where Alfred looks first. A place remembered earlier counts only while it exists, as in Alfred (paths.rs).
keep_data_folder() {
  local old root now
  old="$1/Contents/Resources/data_root.txt"
  [[ -f "$old" ]] || return 0
  now="$(plutil -extract root raw -o - "$HOME/.alfred/root.json" 2>/dev/null || true)"
  [[ "$now" != "~"* ]] || now="$HOME/${now#\~}"
  [[ "$now" != /* || ! -d "$now" ]] || return 0
  root="$(head -n 1 "$old")"
  [[ -d "$root" ]] || return 0
  mkdir -p "$HOME/.alfred"
  printf '{"root": "%s"}\n' "$(printf '%s' "$root" | sed 's/[\\"]/\\&/g')" > "$HOME/.alfred/root.json"
  echo "Your settings and memory stay in $root."
}

# The menu entry on Linux. Its name is the app id of the window (crates/alfred-ui/src/lib.rs): on Wayland
# the task bar takes name and icon from it.
add_menu_entry() {
  local dest="$1" share="${XDG_DATA_HOME:-$HOME/.local/share}" start
  [[ -f "$dest/alfred.desktop" ]] || return 0 # a release from before 12.0.2
  mkdir -p "$share/applications" "$share/icons/hicolor/512x512/apps"
  cp "$dest/config/alfred.png" "$share/icons/hicolor/512x512/apps/alfred.png"
  # Escaped twice, as the format wants: for the quotes, then for the line.
  start="$(printf '%s' "$dest/alfred" | sed -e 's/["`$\]/\\&/g' -e 's/\\/\\\\/g' -e 's/%/%%/g')"
  {
    grep -v '^Exec=' "$dest/alfred.desktop"
    printf 'Exec="%s"\n' "$start"
  } > "$share/applications/alfred.desktop"
  echo "Added Alfred to the application menu."
}

install_release() {
  local base name file work want got dest protocols="=https"
  base="${ALFRED_RELEASE_URL:-https://github.com/AdityaManojA/ALFRED-MK/releases/latest/download}"
  [[ -z "${ALFRED_RELEASE_URL:-}" ]] || protocols="=https,http,file"
  name="$(platform)"
  file="alfred-$name.tar.gz"
  [[ $# -le 1 ]] || fail "Give one folder only."
  if [[ "$name" == macos-* ]]; then
    dest="${1:-$HOME/Applications}/Alfred.app"
  else
    dest="${1:-$HOME/.local/share}/alfred"
  fi
  check_replaceable "$dest"
  mkdir -p "$(dirname "$dest")"
  # The start link on Linux needs the whole path.
  dest="$(CDPATH='' cd "$(dirname "$dest")" && pwd -P)/$(basename "$dest")"
  # Beside the destination, so that the last step is a rename. Not local: the trap runs outside.
  stage="$(mktemp -d "$(dirname "$dest")/.alfred-install.XXXXXX")"
  trap 'rm -rf "$stage"' EXIT

  echo "Fetching $file ..."
  curl -fsSL --proto "$protocols" -o "$stage/SHA256SUMS" "$base/SHA256SUMS" ||
    fail "The newest release could not be fetched. Is there one? See ${base%/latest/download}"
  curl -fSL --progress-bar --proto "$protocols" -o "$stage/$file" "$base/$file" || fail "$file could not be fetched."
  want="$(awk -v f="$file" '$2 == f || $2 == "*" f { print $1; exit }' "$stage/SHA256SUMS")"
  got="$(sha256 "$stage/$file")"
  [[ "$want" =~ ^[0-9a-f]{64}$ ]] || fail "The release has no SHA-256 for $file. Nothing was installed."
  [[ "$want" == "$got" ]] || fail "The SHA-256 of $file is wrong: the download is damaged or changed. Nothing was installed."

  work="$stage/$(basename "$dest")"
  tar -xzf "$stage/$file" -C "$stage"
  [[ -d "$work" ]] || fail "$file does not hold $(basename "$dest"). Nothing was installed."
  if [[ "$name" == macos-* ]]; then
    codesign --verify --strict "$work" || fail "The signature of the app is broken. Nothing was installed."
    keep_data_folder "$dest"
  else
    # Settings and memory stay out of the folder that the next install replaces.
    mkdir -p "$HOME/.alfred/data"
    printf '%s\n' "$HOME/.alfred/data" > "$work/data_root.txt"
  fi
  [[ ! -e "$dest" ]] || mv "$dest" "$stage/old"
  if ! mv "$work" "$dest"; then
    [[ ! -e "$stage/old" ]] || mv "$stage/old" "$dest"
    fail "$dest could not be written. Nothing was changed."
  fi
  echo "Installed $dest"
  if [[ "$name" == macos-* ]]; then
    echo "Open it from Finder. A release is not signed with a certificate, so macOS asks for the permissions"
    echo "again after each update."
  else
    add_menu_entry "$dest"
    mkdir -p "$HOME/.local/bin"
    if [[ -e "$HOME/.local/bin/alfred" && ! -L "$HOME/.local/bin/alfred" ]]; then
      echo "$HOME/.local/bin/alfred is something else and was left alone. Start $dest/alfred"
    else
      ln -sfn "$dest/alfred" "$HOME/.local/bin/alfred"
      echo "Start it with: ~/.local/bin/alfred"
    fi
    if pgrep -u "$(id -u)" -x alfred >/dev/null 2>&1; then
      echo "The old Alfred is still running. Choose Quit in his tray menu, then start him again."
    fi
  fi
}

# Called on the last line: a download that was cut off runs nothing.
main() {
  local here="" from="${BASH_SOURCE[0]:-}"
  [[ ! -f "$from" ]] || here="$(cd "$(dirname "$from")/.." && pwd -P)"
  if [[ "${1:-}" == "--release" ]]; then
    shift
  elif [[ -n "$here" && -f "$here/crates/alfred/Cargo.toml" ]]; then
    build_from "$here" "$@"
    return
  fi
  case "${1:-}" in
    -*) fail "Unknown option: $1" ;;
  esac
  install_release "$@"
}
main "$@"
