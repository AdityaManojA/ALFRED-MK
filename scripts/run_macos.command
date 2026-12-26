#!/bin/bash
# Alfred Mark XI: macOS launcher. Double-click in Finder, or from Terminal:
#   scripts/run_macos.command            set up once (.venv), then start Alfred
#   scripts/run_macos.command --setup    (re)install the Python packages only
# macOS's own /usr/bin/python3 is too old; this needs Python 3.12 from python.org or Homebrew.
set -e

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
PY="$ROOT/.venv/bin/python"

find_python() {
    for c in python3.12 \
             /Library/Frameworks/Python.framework/Versions/3.12/bin/python3 \
             /opt/homebrew/bin/python3.12 /usr/local/bin/python3.12; do
        if command -v "$c" >/dev/null 2>&1; then command -v "$c"; return 0; fi
    done
    return 1
}

if [ "$1" = "--setup" ] || [ ! -f "$ROOT/.venv/.alfred-installed" ]; then
    BASE="$(find_python)" || {
        echo "Python 3.12 is not installed."
        echo "Get it from https://www.python.org/downloads/macos/ or: brew install python@3.12"
        exit 1
    }
    "$BASE" scripts/install.py
    if [ "$1" = "--setup" ]; then exit 0; fi
fi

# python.org's Python trusts no certificates until its "Install Certificates" step;
# without this every HTTPS download fails with CERTIFICATE_VERIFY_FAILED.
CA="$("$PY" -c 'import certifi; print(certifi.where())' 2>/dev/null || true)"
if [ -n "$CA" ]; then export SSL_CERT_FILE="$CA" REQUESTS_CA_BUNDLE="$CA"; fi

# A Dock launch has no LANG: program output would be decoded as ASCII.
export LANG=en_US.UTF-8
# Math thread pools sleep when idle instead of spinning.
export KMP_BLOCKTIME=0 OMP_WAIT_POLICY=PASSIVE

exec "$PY" -m alfred "$@"
