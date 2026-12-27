#!/bin/bash
# Builds Alfred from this checkout: Alfred.app on macOS, a release binary elsewhere.
# Usage: scripts/install.sh [folder]     (folder applies on macOS; default ~/Applications)
# Installs nothing itself: Rust comes from https://rustup.rs.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"

if ! command -v cargo >/dev/null 2>&1; then
  echo "Rust (cargo) was not found. Install it from https://rustup.rs, then run this again." >&2
  exit 1
fi

if [[ "$(uname -s)" == "Darwin" ]]; then
  [[ $# -gt 0 ]] || set -- "$HOME/Applications"
  exec "$ROOT/scripts/make_macos_app.sh" "$@"
fi

# The folder and options belong to the macOS app; do not start a long build over a typo.
if [[ $# -gt 0 ]]; then
  echo "Arguments apply to macOS only. Run scripts/install.sh without any." >&2
  exit 1
fi

cd "$ROOT"
cargo build --release -p alfred
echo "Built the alfred binary in the cargo target folder (target/release/alfred unless CARGO_TARGET_DIR is set)."
echo "Run it from the checkout with: cargo run --release -p alfred"
