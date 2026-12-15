"""Teach the Echo the Wi-Fi networks this Mac knows, so it follows you between them.

Run it yourself, with the Echo plugged into this Mac by a USB data cable, or while the Mac and\nthe Echo share a network the Echo already knows:

    .venv/bin/python tools/echo_add_wifi.py                 # every network the Mac has saved
    .venv/bin/python tools/echo_add_wifi.py "Aditya’s iphone" Hytz1
    .venv/bin/python tools/echo_add_wifi.py --dry-run       # list what it would add, touch nothing

Passwords come from the Mac's Keychain (macOS asks you to allow each one; "Always Allow" asks
once). They are never printed, and the Echo gets only the WPA key derived from each, not the
password. Networks the Echo already knows are left as they are. Needs adb on the Echo (hassmic
page) and adb on this Mac (~/Library/Android/sdk/platform-tools, or on PATH).
"""
from __future__ import annotations

import argparse
import hashlib
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CONF = "/data/misc/wifi/wpa_supplicant.conf"


def adb_path() -> str:
    for p in (os.environ.get("ALFRED_ADB"), shutil.which("adb"),
              str(Path.home() / "Library/Android/sdk/platform-tools/adb")):
        if p and Path(p).exists():
            return p
    sys.exit("adb not found: install Android platform-tools to ~/Library/Android/sdk/platform-tools")


def saved_networks() -> list[str]:
    out = subprocess.run(["networksetup", "-listpreferredwirelessnetworks", "en0"],
                         capture_output=True, text=True).stdout
    return [line.strip() for line in out.splitlines()[1:] if line.strip()]


def keychain_password(ssid: str) -> str | None:
    """The network's password, or None for an open network or one the Keychain will not give."""
    r = subprocess.run(["security", "find-generic-password", "-D", "AirPort network password",
                        "-a", ssid, "-w"], capture_output=True, text=True)
    return r.stdout.rstrip("\n") if r.returncode == 0 else None


def network_block(ssid: str, password: str | None) -> str:
    """A wpa_supplicant network block. SSID and key in hex: no quoting trouble with ’ or ",
    and the password itself never leaves the Mac."""
    lines = [f"\tssid={ssid.encode().hex()}"]
    if password:
        psk = hashlib.pbkdf2_hmac("sha1", password.encode(), ssid.encode(), 4096, 32).hex()
        lines += [f"\tpsk={psk}", "\tkey_mgmt=WPA-PSK"]
    else:
        lines.append("\tkey_mgmt=NONE")
    return "network={\n" + "\n".join(lines) + "\n}\n"


def known_on_echo(conf: str) -> set[str]:
    """SSIDs in the Echo's wpa_supplicant.conf, quoted or hex."""
    known = set()
    for line in conf.splitlines():
        line = line.strip()
        if line.startswith("ssid="):
            v = line[5:]
            if v.startswith('"') and v.endswith('"'):
                known.add(v[1:-1])
            else:
                try:
                    known.add(bytes.fromhex(v).decode())
                except ValueError:
                    pass
    return known


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("ssids", nargs="*", help="networks to add (default: all the Mac has saved)")
    ap.add_argument("--echo", help="the Echo's address (default: the last one ALFRED used)")
    ap.add_argument("--dry-run", action="store_true")
    args = ap.parse_args()

    ssids = args.ssids or saved_networks()
    if args.dry_run:
        print("Would add:", *ssids, sep="\n  ")
        return

    adb = adb_path()
    usb = [l.split()[0] for l in subprocess.run([adb, "devices"], capture_output=True, text=True)
           .stdout.splitlines()[1:] if l.endswith("\tdevice") and ":" not in l.split()[0]]
    if usb and not args.echo:               # plugged into this Mac: no shared Wi-Fi needed
        target = usb[0]
    else:
        echo = args.echo or (ROOT / "data" / "echo_address.txt").read_text().strip()
        target = f"{echo}:5555"
        subprocess.run([adb, "connect", target], check=True)

    def sh(cmd: str) -> str:
        r = subprocess.run([adb, "-s", target, "shell", cmd], capture_output=True, text=True)
        return r.stdout
    is_root = sh("id").startswith("uid=0")

    def root(cmd: str) -> str:
        return sh(cmd if is_root else f"su -c '{cmd}'")
    conf = root(f"cat {CONF}")
    if "network={" not in conf and "ctrl_interface" not in conf:
        sys.exit(f"Could not read the Echo's Wi-Fi list ({CONF}): adb has no root here?")
    known = known_on_echo(conf)

    blocks, added, skipped = [], [], []
    for ssid in ssids:
        if ssid in known:
            continue
        pw = keychain_password(ssid)
        if pw is None:
            skipped.append(ssid)            # not allowed, or not in the Keychain: never guess open
            continue
        blocks.append(network_block(ssid, pw))
        added.append(ssid)
    if not blocks:
        print("Nothing new to add.", *(["Skipped (no password from the Keychain):", *skipped] if skipped else []),
              sep="\n  ")
        return

    with tempfile.NamedTemporaryFile("w", delete=False, suffix=".conf") as f:   # mode 600
        f.write("\n" + "".join(blocks))
    try:
        subprocess.run([adb, "-s", target, "push", f.name, "/data/local/tmp/alfred_wifi.conf"],
                       check=True, capture_output=True)
    finally:
        os.unlink(f.name)
    root(f"cat /data/local/tmp/alfred_wifi.conf >> {CONF}; rm /data/local/tmp/alfred_wifi.conf")
    print(f"Added {len(added)} network(s) to the Echo:", *added, sep="\n  ")
    if skipped:
        print("Skipped (no password from the Keychain):", *skipped, sep="\n  ")
    print("The Echo uses them from its next restart, or when it loses this network.")


if __name__ == "__main__":
    main()
