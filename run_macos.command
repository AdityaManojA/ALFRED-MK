#!/bin/bash
# ==============================================================================
# ALFRED Mark X: macOS one-click launcher
# Double-click in Finder, or run from Terminal:
#
#   ./run_macos.command                  # set up once (.venv), then start ALFRED
#   ./run_macos.command --echo <echo-ip> # start ALFRED and the Echo bridge
#   ./run_macos.command --setup          # (re)install the Python packages only
#
# macOS's own /usr/bin/python3 is 3.9, too old. This uses Python 3.12 (or 3.11)
# from python.org or Homebrew, and keeps ALFRED's packages in .venv in this folder.
# ==============================================================================

set -e

DIR="$( cd "$( dirname "${BASH_SOURCE[0]}" )" && pwd )"
cd "$DIR"
VENV="$DIR/.venv"

echo "============================================================"
echo "ALFRED Mark X - macOS"
echo "============================================================"

find_python() {
    for c in python3.12 python3.11 \
             /Library/Frameworks/Python.framework/Versions/3.12/bin/python3 \
             /Library/Frameworks/Python.framework/Versions/3.11/bin/python3 \
             /opt/homebrew/bin/python3.12 /opt/homebrew/bin/python3.11 \
             /usr/local/bin/python3.12 /usr/local/bin/python3.11; do
        if command -v "$c" >/dev/null 2>&1; then command -v "$c"; return 0; fi
    done
    return 1
}

# python.org's Python trusts no certificates until its "Install Certificates" step: without
# this, every urllib download (wake word models, updates) fails with CERTIFICATE_VERIFY_FAILED
use_certifi() {
    local ca
    ca="$("$VENV/bin/python" -c 'import certifi; print(certifi.where())' 2>/dev/null)" || return 0
    [ -n "$ca" ] && export SSL_CERT_FILE="$ca" REQUESTS_CA_BUNDLE="$ca"
}

setup_venv() {
    if [ ! -x "$VENV/bin/python" ]; then
        BASE="$(find_python)" || {
            echo "Python 3.12 is not installed."
            echo "Install it from https://www.python.org/downloads/macos/ (or: brew install python@3.12),"
            echo "then run this again."
            exit 1
        }
        echo "• Creating .venv with $BASE ($("$BASE" -V))"
        "$BASE" -m venv "$VENV"
    fi
    echo "• Installing packages (first run takes a few minutes)"
    "$VENV/bin/python" -m pip install --upgrade pip wheel certifi >/dev/null
    "$VENV/bin/python" -m pip install -r requirements.txt
    use_certifi
    "$VENV/bin/python" -m playwright install chromium || echo "  (browser control: playwright chromium not installed)"
    echo "• Downloading the wake word models (the Echo bridge's 'Alfred' needs them)"
    "$VENV/bin/python" -c "from core.wake_word import ensure_models_downloaded as d; ok, m = d(logger=print); print('  ' + str(m))" \
        || echo "  (wake word models not downloaded; retry with --setup)"
    echo "• Building the native orb"
    "$VENV/bin/python" -c "from core.orb_ipc import build_native_orb_binary as b; print('  built' if b() else '  skipped (needs Xcode command line tools)')" \
        || true
    touch "$VENV/.alfred-installed"
}

if [ "$1" = "--setup" ] || [ ! -f "$VENV/.alfred-installed" ]; then
    setup_venv
    [ "$1" = "--setup" ] && { echo "Setup done."; exit 0; }
fi

use_certifi

# Apple Silicon: one math thread pool each, no busy-waiting
export PYTHONUNBUFFERED=1
export KMP_BLOCKTIME=0
export OMP_WAIT_POLICY=PASSIVE
export OMP_NUM_THREADS=4
export VECLIB_MAXIMUM_THREADS=4

echo "• Python:   $VENV/bin/python ($("$VENV/bin/python" -V))"
echo "• Platform: $(uname -m) macOS $(sw_vers -productVersion)"

if [ "$1" = "--echo" ]; then
    shift
    ALFRED_PYTHON="$VENV/bin/python" exec /bin/bash "$DIR/tools/start_alfred_echo.sh" --echo "$@"
fi

exec "$VENV/bin/python" main.py "$@"
