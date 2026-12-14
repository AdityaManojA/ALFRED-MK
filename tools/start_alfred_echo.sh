#!/usr/bin/env bash
# Start ALFRED and the Echo bridge on macOS or Linux, stopping old copies first.
# The Windows version is start_alfred_echo.ps1.
#
#   tools/start_alfred_echo.sh [--echo 192.168.1.50] [--follow-up 7]
#   tools/start_alfred_echo.sh --install     # also start both at every sign-in
#   tools/start_alfred_echo.sh --uninstall   # stop starting them at sign-in
set -euo pipefail

ECHO_IP="${ALFRED_ECHO:-192.168.68.58}"
FOLLOW_UP=7
ACTION=start
while [ $# -gt 0 ]; do
    case "$1" in
        --echo) ECHO_IP="$2"; shift 2 ;;
        --follow-up) FOLLOW_UP="$2"; shift 2 ;;
        --install) ACTION=install; shift ;;
        --uninstall) ACTION=uninstall; shift ;;
        -h|--help) sed -n 2,7p "$0"; exit 0 ;;
        *) echo "Unknown option: $1" >&2; exit 2 ;;
    esac
done

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SELF="$ROOT/tools/start_alfred_echo.sh"
# The repo's own venv first (run_macos.command makes .venv): macOS's /usr/bin/python3 is 3.9,
# too old for ALFRED (3.11 or 3.12 needed)
if [ -z "${ALFRED_PYTHON:-}" ]; then
    for c in "$ROOT/.venv/bin/python" "$ROOT/venv/bin/python"; do
        [ -x "$c" ] && { ALFRED_PYTHON="$c"; break; }
    done
fi
PY="${ALFRED_PYTHON:-$(command -v python3.12 || command -v python3.11 || command -v python3 || command -v python)}"
if [ "$ACTION" != uninstall ] && ! "$PY" -c 'import sys; sys.exit(sys.version_info < (3, 10))' 2>/dev/null; then
    echo "ALFRED needs Python 3.11 or 3.12; $PY is $("$PY" -V 2>&1). Run ./run_macos.command once to set it up." >&2
    exit 1
fi
LABEL="com.alfred.mark-x"
PLIST="$HOME/Library/LaunchAgents/$LABEL.plist"
DESKTOP="${XDG_CONFIG_HOME:-$HOME/.config}/autostart/alfred-mark-x.desktop"

if [ "$ACTION" = install ]; then
    if [ "$(uname)" = Darwin ]; then
        mkdir -p "$(dirname "$PLIST")"
        cat > "$PLIST" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>$LABEL</string>
  <key>ProgramArguments</key><array>
    <string>/bin/bash</string><string>$SELF</string>
    <string>--echo</string><string>$ECHO_IP</string>
    <string>--follow-up</string><string>$FOLLOW_UP</string>
  </array>
  <key>EnvironmentVariables</key><dict><key>ALFRED_PYTHON</key><string>$PY</string></dict>
  <key>RunAtLoad</key><true/>
  <key>StandardErrorPath</key><string>$ROOT/logs/launcher.log</string>
</dict></plist>
EOF
        launchctl unload "$PLIST" 2>/dev/null || true
        launchctl load "$PLIST"
        echo "ALFRED and the Echo bridge will start at every sign-in ($PLIST)."
    else
        mkdir -p "$(dirname "$DESKTOP")"
        cat > "$DESKTOP" <<EOF
[Desktop Entry]
Type=Application
Name=ALFRED with Echo
Exec=env ALFRED_PYTHON=$PY /bin/bash "$SELF" --echo $ECHO_IP --follow-up $FOLLOW_UP
X-GNOME-Autostart-Delay=30
EOF
        echo "ALFRED and the Echo bridge will start at every sign-in ($DESKTOP)."
    fi
    exec /bin/bash "$SELF" --echo "$ECHO_IP" --follow-up "$FOLLOW_UP"
fi
if [ "$ACTION" = uninstall ]; then
    [ -f "$PLIST" ] && { launchctl unload "$PLIST" 2>/dev/null || true; rm -f "$PLIST"; }
    rm -f "$DESKTOP"
    echo "ALFRED no longer starts at sign-in."
    exit 0
fi

mkdir -p "$ROOT/logs"
pkill -f "echo_bridge\.py" 2>/dev/null || true
pkill -f "$ROOT/main\.py|python[0-9.]* main\.py" 2>/dev/null || true
sleep 2

# One math thread each: OpenBLAS/OpenMP otherwise reserve buffers per core that neither uses
export OPENBLAS_NUM_THREADS=1 OMP_NUM_THREADS=1 MKL_NUM_THREADS=1
export CT2_USE_MKL=0          # Whisper without MKL's ~720 MB reserve
export PYTHONUNBUFFERED=1
# python.org's Python has no CA certificates of its own: use certifi's
CA="$("$PY" -c 'import certifi; print(certifi.where())' 2>/dev/null || true)"
[ -n "$CA" ] && export SSL_CERT_FILE="$CA" REQUESTS_CA_BUNDLE="$CA"

cd "$ROOT"
nohup "$PY" "$ROOT/main.py" > logs/alfred.out.log 2> logs/alfred.err.log < /dev/null &
sleep 20                      # the bridge connects to ALFRED's dashboard
nohup "$PY" -u tools/echo_bridge.py --echo "$ECHO_IP" --wake alfred --follow-up "$FOLLOW_UP" --cut-in \
    > logs/echo_bridge.out.log 2> logs/echo_bridge.err.log < /dev/null &
echo "ALFRED and the Echo bridge started. Logs: $ROOT/logs"
