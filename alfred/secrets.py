"""Read-only reader for the legacy encrypted secrets file (~/.alfred/secrets.env).

Mark XI keeps credentials in the config file; this exists only so Spotify keeps
working for a user whose credentials are still in the old store. Nothing here
writes: the legacy writer erased every line it could not decrypt.
"""
from __future__ import annotations

import base64
import hashlib
from pathlib import Path

from alfred import log, paths

KEYRING_SERVICE = "alfred-ai"
KEYRING_USERNAME = "alfred-master-key"
_SALT = b"ALFRED_MK_V_SECRETS_SALT_2026"
_ITERATIONS = 100_000


def _fingerprint() -> bytes:
    """The legacy machine seed. Field order and separator must never change."""
    import platform
    import socket
    import sys
    parts = [socket.gethostname(), platform.machine(), platform.node(),
             platform.processor(), str(Path.home())]
    if sys.platform == "win32":
        try:
            import winreg
            with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Cryptography", 0,
                                winreg.KEY_READ | winreg.KEY_WOW64_64KEY) as key:
                parts.append(str(winreg.QueryValueEx(key, "MachineGuid")[0]))
        except OSError:
            pass
    return hashlib.sha256("|".join(parts).encode("utf-8")).digest()


def _keyring_key() -> str:
    """The master key from the OS keychain, '' when keyring is missing or has none."""
    try:
        import keyring
        return keyring.get_password(KEYRING_SERVICE, KEYRING_USERNAME) or ""
    except Exception:      # no keyring package, no backend, locked keychain
        return ""


def _fernet_keys(seed: bytes) -> list[bytes]:
    derived = hashlib.pbkdf2_hmac("sha256", seed, _SALT, _ITERATIONS, 32)
    keys = [base64.urlsafe_b64encode(derived)]
    stored = _keyring_key()
    return [stored.encode("utf-8"), *keys] if stored else keys


def _decrypt(value: str, seed: bytes, box: list) -> str:
    """Plaintext, or '' when the value cannot be read. box caches the Fernet object."""
    if value.startswith("RAW:"):
        raw = base64.b64decode(value[4:])
        return bytes(b ^ seed[i % len(seed)] for i, b in enumerate(raw)).decode("utf-8")
    if not box:
        from cryptography.fernet import Fernet, MultiFernet
        ciphers = []
        for key in _fernet_keys(seed):
            try:
                ciphers.append(Fernet(key))
            except ValueError:      # a keychain entry that is not a Fernet key
                continue
        box.append(MultiFernet(ciphers))
    return box[0].decrypt(value.encode("utf-8")).decode("utf-8")


def read(path: Path | None = None) -> dict[str, str]:
    """Every secret that can be decrypted, by legacy name ('spotify.client_id').
    {} when the file is missing. Never raises, never writes, never logs a value."""
    path = path or paths.secrets_file()
    try:
        lines = path.read_text(encoding="utf-8").splitlines()
    except (OSError, UnicodeDecodeError):
        return {}
    out: dict[str, str] = {}
    seed: bytes | None = None
    box: list = []
    for line in lines:
        line = line.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        name, value = line.split("=", 1)
        value = value.strip().strip("'").strip('"')
        if not value:
            continue
        try:
            seed = seed or _fingerprint()
            plain = _decrypt(value, seed, box)
        except Exception:      # wrong key, damaged line, cryptography missing
            log.get(__name__).debug("secret %s could not be read", name.strip())
            continue
        if plain:
            out[name.strip()] = plain
    return out


def get(key: str, default: str = "") -> str:
    return read().get(key, default)
