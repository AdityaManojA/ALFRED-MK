# actions/spotify_control.py
"""
Spotify AI Agent & Playback Control for ALFRED.

Provides Spotify Web API integration:
- Lazy initialization of Spotify client
- Connection pooling with requests.Session
- Smart caching of auth tokens, devices, and profile data
- Verified Web API playback without launching local applications implicitly
- Synchronizes with ALFRED's bottom-left Tactical Audio Player & background music engine
"""

from __future__ import annotations

import base64
import json

from memory.config_manager import atomic_write
import logging
import os
import re
import subprocess
import sys
import threading
import time
import webbrowser
from pathlib import Path
from typing import Any, Dict, List, Optional
from urllib.parse import quote_plus

try:
    import requests
    from requests.adapters import HTTPAdapter
    from urllib3.util import Retry
    _REQUESTS_AVAILABLE = True
except ImportError:
    _REQUESTS_AVAILABLE = False

try:
    import pyautogui
    _PYAUTOGUI = True
except ImportError:
    _PYAUTOGUI = False


logger = logging.getLogger("spotify_control")

def _get_base_dir() -> Path:
    """Returns the app root: the executable's folder when frozen, otherwise the repo root."""
    if getattr(sys, "frozen", False):
        return Path(sys.executable).parent
    return Path(__file__).resolve().parent.parent

BASE_DIR = _get_base_dir()
API_CONFIG_PATH = BASE_DIR / "config" / "api_keys.json"


def _is_placeholder(val: Any) -> bool:
    """Detect test or empty placeholder credentials (e.g. 'a'*32, 'your_client_id')."""
    if not val or not isinstance(val, str):
        return True
    v = val.strip().lower()
    if not v:
        return True
    if len(set(v)) <= 3 and len(v) >= 16:
        return True
    if v in ("your_client_id", "your_client_secret", "client_id_here", "todo", "none", "null", "placeholder"):
        return True
    return False

# Windows Virtual Key Codes and App Commands for media controls
VK_MEDIA_NEXT_TRACK = 0xB0
VK_MEDIA_PREV_TRACK = 0xB1
VK_MEDIA_PLAY_PAUSE = 0xB3

HWND_BROADCAST = 0xFFFF
WM_APPCOMMAND = 0x0319
APPCOMMAND_MEDIA_NEXTTRACK = 11
APPCOMMAND_MEDIA_PREVIOUSTRACK = 12
APPCOMMAND_MEDIA_STOP = 13
APPCOMMAND_MEDIA_PLAY_PAUSE = 14
APPCOMMAND_MEDIA_PLAY = 46
APPCOMMAND_MEDIA_PAUSE = 47


def _send_app_command(cmd_code: int) -> bool:
    """Sends a native Windows WM_APPCOMMAND message to explicitly Pause, Play, or Stop."""
    if sys.platform == "win32":
        try:
            import ctypes
            user32 = ctypes.windll.user32
            res = user32.PostMessageW(HWND_BROADCAST, WM_APPCOMMAND, 0, cmd_code << 16)
            return bool(res)
        except Exception as e:
            logger.debug(f"WM_APPCOMMAND failed: {e}")
    return False


def _send_media_key(vk_code: int):
    """Sends a native Windows media key event as a hardware-level fallback."""
    if sys.platform == "win32":
        try:
            import ctypes
            user32 = ctypes.windll.user32
            # Key down
            user32.keybd_event(vk_code, 0, 0, 0)
            time.sleep(0.05)
            # Key up
            user32.keybd_event(vk_code, 0, 2, 0)
            return True
        except Exception as e:
            logger.debug(f"Media key simulation failed: {e}")
    if _PYAUTOGUI:
        try:
            if vk_code == VK_MEDIA_PLAY_PAUSE:
                pyautogui.press('playpause')
            elif vk_code == VK_MEDIA_NEXT_TRACK:
                pyautogui.press('nexttrack')
            elif vk_code == VK_MEDIA_PREV_TRACK:
                pyautogui.press('prevtrack')
            return True
        except Exception:
            pass
    return False


class SpotifyClient:
    """
    High-performance Spotify client with connection pooling, token caching,
    device caching, and fallback playback mechanisms.
    """
    _instance: Optional[SpotifyClient] = None
    _lock = threading.Lock()

    def __init__(self):
        """Initialises token state and caches, loads credentials and builds the HTTP session."""
        self._session: Optional[requests.Session] = None
        self._client_id: str = ""
        self._client_secret: str = ""
        self._access_token: str = ""
        self._refresh_token: str = ""
        self._token_expires_at: float = 0.0

        # Caches
        self._devices_cache: Optional[List[Dict[str, Any]]] = None
        self._devices_cache_time: float = 0.0
        self._devices_ttl: float = 300.0  # 5 minutes

        self._active_device_id: Optional[str] = None
        self._current_track_info: Dict[str, Any] = {}
        self._last_playback_error: str = ""

        self._load_credentials()
        self._init_session()

    @classmethod
    def get_instance(cls) -> SpotifyClient:
        """Returns the process-wide SpotifyClient singleton, creating it thread-safely."""
        if cls._instance is None:
            with cls._lock:
                if cls._instance is None:
                    cls._instance = cls()
        return cls._instance

    def _init_session(self):
        """Creates a pooled requests session that retries on 429 and 5xx responses."""
        if not _REQUESTS_AVAILABLE:
            return
        self._session = requests.Session()
        retries = Retry(
            total=3,
            backoff_factor=0.3,
            status_forcelist=[429, 500, 502, 503, 504],
            raise_on_status=False
        )
        adapter = HTTPAdapter(pool_connections=10, pool_maxsize=20, max_retries=retries)
        self._session.mount("https://", adapter)
        self._session.mount("http://", adapter)

    def _load_credentials(self):
        """Loads Spotify credentials from SecretStore, config/api_keys.json, or environment."""
        # Priority 1: Encrypted SecretStore
        try:
            from core.secrets.store import get_secret_store
            store = get_secret_store()
            cid = (store.get("spotify.client_id") or "").strip()
            csec = (store.get("spotify.client_secret") or "").strip()
            rtoken = (store.get("spotify.refresh_token") or "").strip()
            atoken = (store.get("spotify.access_token") or "").strip()

            if not _is_placeholder(cid):
                self._client_id = cid
            else:
                try:
                    store.delete("spotify.client_id")
                except Exception:
                    pass

            if not _is_placeholder(csec):
                self._client_secret = csec
            else:
                try:
                    store.delete("spotify.client_secret")
                except Exception:
                    pass

            if rtoken and not _is_placeholder(rtoken):
                self._refresh_token = rtoken
            if atoken and not _is_placeholder(atoken):
                self._access_token = atoken
        except Exception as e:
            logger.debug(f"Error accessing SecretStore: {e}")

        # Priority 2: config/api_keys.json (Fill any missing or placeholder fields)
        if API_CONFIG_PATH.exists():
            try:
                with open(API_CONFIG_PATH, "r", encoding="utf-8") as f:
                    cfg = json.load(f)
                    cfg_cid = (cfg.get("spotify_client_id") or "").strip()
                    cfg_csec = (cfg.get("spotify_client_secret") or "").strip()
                    cfg_rtoken = (cfg.get("spotify_refresh_token") or "").strip()
                    cfg_atoken = (cfg.get("spotify_access_token") or "").strip()

                    if (not self._client_id or _is_placeholder(self._client_id)) and not _is_placeholder(cfg_cid):
                        self._client_id = cfg_cid
                    if (not self._client_secret or _is_placeholder(self._client_secret)) and not _is_placeholder(cfg_csec):
                        self._client_secret = cfg_csec
                    if not self._refresh_token and not _is_placeholder(cfg_rtoken):
                        self._refresh_token = cfg_rtoken
                    if not self._access_token and not _is_placeholder(cfg_atoken):
                        self._access_token = cfg_atoken
            except Exception as e:
                logger.warning(f"Error reading Spotify credentials from {API_CONFIG_PATH}: {e}")

        # Priority 3: Environment variable overrides
        env_cid = os.environ.get("SPOTIFY_CLIENT_ID", "").strip()
        if env_cid and not _is_placeholder(env_cid):
            self._client_id = env_cid
        env_csec = os.environ.get("SPOTIFY_CLIENT_SECRET", "").strip()
        if env_csec and not _is_placeholder(env_csec):
            self._client_secret = env_csec
        env_rtoken = os.environ.get("SPOTIFY_REFRESH_TOKEN", "").strip()
        if env_rtoken and not _is_placeholder(env_rtoken):
            self._refresh_token = env_rtoken
        env_atoken = os.environ.get("SPOTIFY_ACCESS_TOKEN", "").strip()
        if env_atoken and not _is_placeholder(env_atoken):
            self._access_token = env_atoken

        # Priority 4: Sync valid credentials back to SecretStore if missing or placeholder
        if self._client_id and self._client_secret and not _is_placeholder(self._client_id):
            try:
                from core.secrets.store import get_secret_store
                store = get_secret_store()
                if not store.has("spotify.client_id") or _is_placeholder(store.get("spotify.client_id") or ""):
                    store.set("spotify.client_id", self._client_id)
                if not store.has("spotify.client_secret") or _is_placeholder(store.get("spotify.client_secret") or ""):
                    store.set("spotify.client_secret", self._client_secret)
                if self._refresh_token and not store.has("spotify.refresh_token"):
                    store.set("spotify.refresh_token", self._refresh_token)
            except Exception:
                pass

    def _persist_tokens(self):
        """Persist fresh access and refresh tokens to config and encrypted store."""
        try:
            if API_CONFIG_PATH.exists():
                cfg = json.loads(API_CONFIG_PATH.read_text(encoding="utf-8"))
                if self._access_token:
                    cfg["spotify_access_token"] = self._access_token
                if self._refresh_token:
                    cfg["spotify_refresh_token"] = self._refresh_token
                atomic_write(API_CONFIG_PATH, json.dumps(cfg, indent=4))
        except Exception as e:
            logger.debug(f"Failed to persist tokens to {API_CONFIG_PATH}: {e}")

        try:
            from core.secrets.store import get_secret_store
            store = get_secret_store()
            if self._access_token:
                store.set("spotify.access_token", self._access_token)
            if self._refresh_token:
                store.set("spotify.refresh_token", self._refresh_token)
        except Exception as e:
            logger.debug(f"Failed to persist tokens to SecretStore: {e}")

    def get_token(self, force_refresh: bool = False) -> Optional[str]:
        """Returns a valid access token, refreshing if needed."""
        now = time.time()
        if not force_refresh and self._access_token and now < (self._token_expires_at - 60):
            return self._access_token

        # Attempt refresh using refresh_token if present
        if self._refresh_token and self._client_id and self._client_secret:
            token = self._refresh_with_refresh_token()
            if token:
                return token
            # Stale / overwritten credentials recovery
            self._load_credentials()
            if self._refresh_token and self._client_id and self._client_secret:
                token = self._refresh_with_refresh_token()
                if token:
                    return token

        # Attempt Client Credentials flow
        if self._client_id and self._client_secret:
            token = self._refresh_client_credentials()
            if token:
                return token

        return self._access_token or None

    def _refresh_client_credentials(self) -> Optional[str]:
        """Requests an app-only token via the client-credentials grant.
        Stores the token and its expiry; returns it, or None on failure.
        """
        if not self._session:
            return None
        try:
            auth_header = base64.b64encode(f"{self._client_id}:{self._client_secret}".encode()).decode()
            resp = self._session.post(
                "https://accounts.spotify.com/api/token",
                headers={
                    "Authorization": f"Basic {auth_header}",
                    "Content-Type": "application/x-www-form-urlencoded"
                },
                data={"grant_type": "client_credentials"},
                timeout=5
            )
            if resp.status_code == 200:
                data = resp.json()
                self._access_token = data.get("access_token", "")
                expires_in = data.get("expires_in", 3600)
                self._token_expires_at = time.time() + expires_in
                return self._access_token
            else:
                logger.debug(f"Spotify client credentials auth failed: {resp.status_code} {resp.text}")
        except Exception as e:
            logger.warning(f"Error requesting Spotify client credentials token: {e}")
        return None

    def _refresh_with_refresh_token(self) -> Optional[str]:
        """Exchanges the stored refresh token for a new user access token.
        Updates and persists the tokens; returns the access token, or None on failure.
        """
        if not self._session:
            return None
        try:
            auth_header = base64.b64encode(f"{self._client_id}:{self._client_secret}".encode()).decode()
            resp = self._session.post(
                "https://accounts.spotify.com/api/token",
                headers={
                    "Authorization": f"Basic {auth_header}",
                    "Content-Type": "application/x-www-form-urlencoded"
                },
                data={
                    "grant_type": "refresh_token",
                    "refresh_token": self._refresh_token
                },
                timeout=5
            )
            if resp.status_code == 200:
                data = resp.json()
                self._access_token = data.get("access_token", "")
                expires_in = data.get("expires_in", 3600)
                self._token_expires_at = time.time() + expires_in
                if "refresh_token" in data and data["refresh_token"]:
                    self._refresh_token = data["refresh_token"]
                self._persist_tokens()
                return self._access_token
        except Exception as e:
            logger.warning(f"Error refreshing Spotify token: {e}")
        return None

    def _auth_headers(self) -> Dict[str, str]:
        """Builds JSON request headers, adding a Bearer token when one is available."""
        token = self.get_token()
        if token:
            return {"Authorization": f"Bearer {token}", "Content-Type": "application/json"}
        return {"Content-Type": "application/json"}

    def has_user_authorization(self) -> bool:
        """Playback endpoints require a user OAuth token, not client credentials."""
        return bool(self._refresh_token)

    # ── Search ───────────────────────────────────────────────────────────────

    def search(self, query: str, search_type: str = "track", limit: int = 5) -> List[Dict[str, Any]]:
        """Search Spotify for tracks, albums, artists, or playlists."""
        clean_q = (query or "").strip().strip("\"'").strip()
        if not self._session or not clean_q:
            return []

        token = self.get_token()
        if not token:
            logger.info("No Spotify token available for API search.")
            return []

        valid_types = {"track", "album", "artist", "playlist"}
        stype = search_type.lower().strip()
        if stype not in valid_types:
            stype = "track"

        url = f"https://api.spotify.com/v1/search?q={quote_plus(clean_q)}&type={stype}&limit={limit}"
        try:
            resp = self._session.get(url, headers=self._auth_headers(), timeout=5)
            # Handle token expiry during runtime: refresh and retry once
            if resp.status_code == 401:
                token = self.get_token(force_refresh=True)
                if token:
                    resp = self._session.get(url, headers=self._auth_headers(), timeout=5)

            if resp.status_code == 200:
                data = resp.json()
                key = f"{stype}s"
                items = data.get(key, {}).get("items", [])

                # Fallback: if search by full phrase returned 0 results and contains " by "
                # (e.g. voice STT "679 by Sheryl Wu" or "679 by 35"), retry with track name
                if not items and " by " in clean_q.lower():
                    track_only = clean_q.lower().split(" by ")[0].strip()
                    if track_only and track_only != clean_q:
                        retry_url = f"https://api.spotify.com/v1/search?q={quote_plus(track_only)}&type={stype}&limit={limit}"
                        retry_resp = self._session.get(retry_url, headers=self._auth_headers(), timeout=5)
                        if retry_resp.status_code == 200:
                            items = retry_resp.json().get(key, {}).get("items", [])

                results = []
                for item in items:
                    if not item:            # playlist search returns null entries
                        continue
                    artists = ", ".join(a["name"] for a in item.get("artists", [])) if "artists" in item else ""
                    album_name = item.get("album", {}).get("name", "") if "album" in item else ""
                    popularity = item.get("popularity", 0)
                    results.append({
                        "name": item.get("name", ""),
                        "artist": artists or (item.get("name", "") if stype == "artist" else ""),
                        "album": album_name,
                        "uri": item.get("uri"),
                        "id": item.get("id"),
                        "preview_url": item.get("preview_url"),
                        "external_url": item.get("external_urls", {}).get("spotify", ""),
                        "type": stype,
                        "popularity": popularity
                    })
                return results
            else:
                logger.debug(f"Spotify search failed with status {resp.status_code}: {resp.text}")
        except Exception as e:
            logger.warning(f"Spotify search request error: {e}")
        return []

    # ── Playback Controls ───────────────────────────────────────────────────

    def my_playlist(self, query: str) -> Optional[Dict[str, Any]]:
        """The user's own (or followed) playlist best matching `query`, or None. Public search
        cannot see private playlists, and ranks other people's above the user's own."""
        import difflib
        want = re.sub(r"\b(my|playlist|the)\b", " ", (query or "").lower())
        want = " ".join(want.split())
        if not want or not self._session or not self.has_user_authorization() or not self.get_token():
            return None
        mine: List[Dict[str, Any]] = []
        url = "https://api.spotify.com/v1/me/playlists?limit=50"
        while url and len(mine) < 300:
            try:
                resp = self._session.get(url, headers=self._auth_headers(), timeout=5)
            except Exception:
                break
            if resp.status_code != 200:
                break
            data = resp.json()
            mine += [p for p in data.get("items", []) if p]
            url = data.get("next")
        names = {p.get("name", "").lower().strip(): p for p in mine}
        hit = names.get(want) or next((p for n, p in names.items() if want in n or (n and n in want)), None)
        if hit is None:
            close = difflib.get_close_matches(want, list(names), n=1, cutoff=0.75)
            hit = names[close[0]] if close else None
        if hit is None:
            return None
        return {"name": hit.get("name", ""), "artist": (hit.get("owner") or {}).get("display_name", ""),
                "uri": hit.get("uri"), "id": hit.get("id"), "type": "playlist", "popularity": 0}

    def _wake_desktop_app(self) -> Optional[str]:
        """No Connect device: open the Spotify app on this Mac (in the background) and wait for
        it to register. Returns its device id, or None."""
        if sys.platform != "darwin" or not Path("/Applications/Spotify.app").exists():
            return None
        subprocess.run(["open", "-g", "-a", "Spotify"], timeout=10)
        for _ in range(12):
            time.sleep(1)
            devs = self.get_devices(force_refresh=True)
            dev = next((d for d in devs if d.get("id") and not d.get("is_restricted")), None)
            if dev:
                return dev["id"]
        return None

    def play(
        self,
        query: Optional[str] = None,
        uri: Optional[str] = None,
        context_uri: Optional[str] = None,
        device_id: Optional[str] = None,
        search_type: str = "track"
    ) -> Dict[str, Any]:
        """
        Start playback through Spotify Connect without opening a local app.
        """
        track_info = {}
        target_uri = uri or context_uri

        # If a query is provided, find the best match
        if query and not target_uri:
            # Clean common command prefixes if passed in query
            clean_q = re.sub(r"^(play|start|put on)\s+", "", query.strip(), flags=re.IGNORECASE).strip()
            own = self.my_playlist(clean_q or query) if search_type == "playlist" else None
            # Get more results to choose from, then sort by popularity
            results = [own] if own else self.search(clean_q or query, search_type=search_type, limit=10)
            if results:
                # Sort by popularity (descending) and take the most popular
                results.sort(key=lambda x: x.get("popularity", 0), reverse=True)
                top = results[0]
                target_uri = top["uri"]
                track_info = top
            else:
                return {
                    "status": "error",
                    "error": f"No Spotify result found for '{query}'.",
                    "method": "api",
                }

        if not track_info and target_uri:
            track_info = {"name": target_uri, "artist": "", "uri": target_uri}

        result = {
            "status": "error",
            "track": track_info.get("name", query or "Track"),
            "artist": track_info.get("artist", ""),
            "uri": target_uri,
            "method": "api",
        }

        if not self.has_user_authorization():
            result["error"] = "Connect Spotify in settings to authorize playback control."
            return result

        token = self.get_token()
        if not token or not self._session:
            result["error"] = "Spotify authorization expired. Reconnect Spotify in settings."
            return result

        selected_device = device_id
        if not selected_device:
            devices = self.get_devices(force_refresh=True)
            active = next((d for d in devices if d.get("is_active") and not d.get("is_restricted")), None)
            available = active or next(
                (d for d in devices if d.get("id") and not d.get("is_restricted")), None
            )
            selected_device = available.get("id") if available else None
        if not selected_device:
            selected_device = self._wake_desktop_app()
        if not selected_device:
            result["error"] = (
                "No controllable Spotify Connect device is available. Start Spotify on a phone, "
                "browser, speaker, or computer, then try again."
            )
            return result

        self._active_device_id = selected_device
        url = f"https://api.spotify.com/v1/me/player/play?device_id={quote_plus(selected_device)}"
        payload: Dict[str, Any] = {}
        if target_uri:
            if ":track:" in target_uri:
                payload["uris"] = [target_uri]
            else:
                payload["context_uri"] = target_uri

        try:
            resp = self._session.put(
                url,
                headers=self._auth_headers(),
                data=json.dumps(payload) if payload else None,
                timeout=5,
            )
            if resp.status_code == 401:
                token = self.get_token(force_refresh=True)
                if token:
                    resp = self._session.put(
                        url,
                        headers=self._auth_headers(),
                        data=json.dumps(payload) if payload else None,
                        timeout=5,
                    )
            if resp.status_code in (200, 204):
                result["status"] = "playing"
                track_info["is_playing"] = True
                self._current_track_info = track_info
                self._last_playback_error = ""
                return result
            if resp.status_code == 401:
                message = "Spotify authorization expired. Reconnect Spotify in settings."
            elif resp.status_code == 403:
                message = "Spotify rejected playback. Premium is required and the device must allow remote control."
            elif resp.status_code == 404:
                message = "Spotify could not activate the selected Connect device. Start playback on it once, then retry."
            elif resp.status_code == 429:
                message = "Spotify is rate limiting playback requests. Wait briefly and retry."
            else:
                message = f"Spotify playback failed with HTTP {resp.status_code}."
            self._last_playback_error = message
            result.update(error=message, http_status=resp.status_code)
        except Exception as e:
            message = f"Spotify playback request failed: {e}"
            self._last_playback_error = message
            result["error"] = message
        return result

    def control_playback(self, action: str, device_id: Optional[str] = None) -> bool:
        """
        Controls playback: toggle, pause, resume, skip_next, skip_previous.
        Uses Spotify's Web API only, so failures cannot affect another media app.
        """
        act = action.lower().strip()
        if not self.has_user_authorization():
            self._last_playback_error = "Spotify not connected, sir"
            return False

        if act == "toggle":
            cur = self.get_current_playback()
            act = "pause" if cur.get("is_playing") else "resume"

        token = self.get_token()
        success = False

        if token and self._session:
            endpoint_map = {
                "pause": ("PUT", "https://api.spotify.com/v1/me/player/pause"),
                "resume": ("PUT", "https://api.spotify.com/v1/me/player/play"),
                "play": ("PUT", "https://api.spotify.com/v1/me/player/play"),
                "skip_next": ("POST", "https://api.spotify.com/v1/me/player/next"),
                "next": ("POST", "https://api.spotify.com/v1/me/player/next"),
                "skip_previous": ("POST", "https://api.spotify.com/v1/me/player/previous"),
                "prev": ("POST", "https://api.spotify.com/v1/me/player/previous"),
                "previous": ("POST", "https://api.spotify.com/v1/me/player/previous"),
            }

            if act in endpoint_map:
                method, url = endpoint_map[act]
                if device_id or self._active_device_id:
                    url += f"?device_id={device_id or self._active_device_id}"
                try:
                    resp = self._session.request(method, url, headers=self._auth_headers(), timeout=4)
                    if resp.status_code == 401:
                        token = self.get_token(force_refresh=True)
                        if token:
                            resp = self._session.request(method, url, headers=self._auth_headers(), timeout=4)
                    if resp.status_code in (200, 204):
                        success = True
                        self._last_playback_error = ""
                    else:
                        if resp.status_code == 404:
                            self._last_playback_error = "No active Spotify device found"
                        elif resp.status_code == 403:
                            self._last_playback_error = "Spotify Premium required for Web API playback"
                        elif resp.status_code == 401:
                            self._last_playback_error = "Spotify authorization expired"
                        else:
                            self._last_playback_error = f"Spotify API error: {resp.status_code}"
                except Exception as e:
                    self._last_playback_error = f"Spotify network error: {e}"
                    logger.debug(f"Web API control '{act}' error: {e}")

        return success

    def manage_queue(self, uri: str, action: str = "add", device_id: Optional[str] = None) -> bool:
        """Adds a track to the playback queue."""
        token = self.get_token()
        if not token or not self._session or not uri:
            return False

        if action.lower() == "add":
            url = f"https://api.spotify.com/v1/me/player/queue?uri={quote_plus(uri)}"
            if device_id or self._active_device_id:
                url += f"&device_id={device_id or self._active_device_id}"
            try:
                resp = self._session.post(url, headers=self._auth_headers(), timeout=4)
                if resp.status_code == 401:
                    token = self.get_token(force_refresh=True)
                    if token:
                        resp = self._session.post(url, headers=self._auth_headers(), timeout=4)
                return resp.status_code in (200, 204)
            except Exception as e:
                logger.warning(f"Error adding to Spotify queue: {e}")
        return False

    def set_volume(self, percent: int, device_id: Optional[str] = None) -> bool:
        """Sets Spotify volume percentage (0-100)."""
        pct = max(0, min(100, int(percent)))
        token = self.get_token()
        if token and self._session:
            url = f"https://api.spotify.com/v1/me/player/volume?volume_percent={pct}"
            if device_id or self._active_device_id:
                url += f"&device_id={device_id or self._active_device_id}"
            try:
                resp = self._session.put(url, headers=self._auth_headers(), timeout=4)
                if resp.status_code == 401:
                    token = self.get_token(force_refresh=True)
                    if token:
                        resp = self._session.put(url, headers=self._auth_headers(), timeout=4)
                if resp.status_code in (200, 204):
                    return True
            except Exception as e:
                logger.debug(f"Web API set_volume error: {e}")
        return False

    def get_devices(self, force_refresh: bool = False) -> List[Dict[str, Any]]:
        """Returns available Spotify devices with 5-minute TTL caching."""
        now = time.time()
        if (not force_refresh and self._devices_cache is not None
                and (now - self._devices_cache_time) < self._devices_ttl):
            return self._devices_cache

        if not self.has_user_authorization():
            return []
        token = self.get_token()
        if not token or not self._session:
            return []

        try:
            resp = self._session.get("https://api.spotify.com/v1/me/player/devices", headers=self._auth_headers(), timeout=4)
            if resp.status_code == 401:
                token = self.get_token(force_refresh=True)
                if token:
                    resp = self._session.get("https://api.spotify.com/v1/me/player/devices", headers=self._auth_headers(), timeout=4)
            if resp.status_code == 200:
                devs = resp.json().get("devices", [])
                self._devices_cache = devs
                self._devices_cache_time = now
                for d in devs:
                    if d.get("is_active"):
                        self._active_device_id = d.get("id")
                return devs
        except Exception as e:
            logger.debug(f"Error getting Spotify devices: {e}")
        return self._devices_cache or []

    def set_shuffle(self, state: bool, device_id: Optional[str] = None) -> bool:
        """Toggles or sets shuffle mode."""
        token = self.get_token()
        if not token or not self._session:
            return False
        url = f"https://api.spotify.com/v1/me/player/shuffle?state={'true' if state else 'false'}"
        if device_id or self._active_device_id:
            url += f"&device_id={device_id or self._active_device_id}"
        try:
            resp = self._session.put(url, headers=self._auth_headers(), timeout=4)
            return resp.status_code in (200, 204)
        except Exception:
            return False

    def set_repeat(self, state: str, device_id: Optional[str] = None) -> bool:
        """Sets repeat mode: 'track', 'context', or 'off'."""
        mode = state.lower().strip()
        if mode not in ("track", "context", "off"):
            mode = "off"
        token = self.get_token()
        if not token or not self._session:
            return False
        url = f"https://api.spotify.com/v1/me/player/repeat?state={mode}"
        if device_id or self._active_device_id:
            url += f"&device_id={device_id or self._active_device_id}"
        try:
            resp = self._session.put(url, headers=self._auth_headers(), timeout=4)
            return resp.status_code in (200, 204)
        except Exception:
            return False

    def get_current_playback(self) -> Dict[str, Any]:
        """Returns currently playing track information."""
        if not self.has_user_authorization():
            return {}
        token = self.get_token()
        if token and self._session:
            try:
                resp = self._session.get("https://api.spotify.com/v1/me/player", headers=self._auth_headers(), timeout=4)
                if resp.status_code == 200:
                    data = resp.json()
                    item = data.get("item", {})
                    if item:
                        artists = ", ".join(a["name"] for a in item.get("artists", []))
                        current = {
                            "is_playing": data.get("is_playing", False),
                            "name": item.get("name", ""),
                            "artist": artists,
                            "album": item.get("album", {}).get("name", ""),
                            "uri": item.get("uri", ""),
                            "progress_ms": data.get("progress_ms", 0),
                            "duration_ms": item.get("duration_ms", 0),
                        }
                        device = data.get("device") or {}
                        if device.get("id"):
                            self._active_device_id = device["id"]
                        self._current_track_info = current
                        return current
            except Exception:
                pass
        return {}


# ── Module-level convenience functions ────────────────────────────────────────

_QUIET_OK = ("Playing ", "Spotify playback paused", "Audio Core paused", "Resuming Spotify",
             "Audio Core resumed", "Skipped to next", "Returning to previous", "Added track",
             "Spotify volume set", "Spotify shuffle", "Spotify repeat")


def is_quiet_success(result: str) -> bool:
    """A Spotify command that worked, which ALFRED does without a spoken reply."""
    return result.startswith(_QUIET_OK)


def get_spotify_client() -> SpotifyClient:
    """Returns the shared SpotifyClient instance."""
    return SpotifyClient.get_instance()

def spotify_search(query: str, search_type: str = "track") -> List[Dict[str, Any]]:
    """Searches Spotify for items of the given type using the shared client."""
    return get_spotify_client().search(query, search_type=search_type)

def start_playback(
    query: Optional[str] = None,
    uri: Optional[str] = None,
    context_uri: Optional[str] = None,
    device_id: Optional[str] = None,
    player=None
) -> Dict[str, Any]:
    """Starts playback by query or URI and syncs the UI audio player when playing.
    Returns the client's playback result dict.
    """
    client = get_spotify_client()
    res = client.play(query=query, uri=uri, context_uri=context_uri, device_id=device_id)
    # Sync with ALFRED UI's Tactical Audio Player if available
    if res.get("status") == "playing" and player and hasattr(player, "set_spotify_playback"):
        track_name = res.get("track", query or "Track")
        artist = res.get("artist", "")
        track_uri = res.get("uri", "")
        player.set_spotify_playback(track_name, artist, track_uri)
    return res

def control_playback(action: str, device_id: Optional[str] = None, player=None) -> bool:
    """Applies a playback control action (such as pause, resume or toggle) via the shared client."""
    return get_spotify_client().control_playback(action, device_id=device_id)

def manage_queue(uri: str, action: str = "add", device_id: Optional[str] = None) -> bool:
    """Adds a URI to the playback queue via the shared client; returns True on success."""
    return get_spotify_client().manage_queue(uri, action=action, device_id=device_id)

def set_volume(percent: int, device_id: Optional[str] = None) -> bool:
    """Sets the playback volume percentage via the shared client."""
    return get_spotify_client().set_volume(percent, device_id=device_id)

def get_devices() -> List[Dict[str, Any]]:
    """Returns the user's available Spotify Connect devices."""
    return get_spotify_client().get_devices()

def set_shuffle(state: bool, device_id: Optional[str] = None) -> bool:
    """Turns shuffle on or off via the shared client."""
    return get_spotify_client().set_shuffle(state, device_id=device_id)

def set_repeat(state: str, device_id: Optional[str] = None) -> bool:
    """Sets the repeat mode via the shared client."""
    return get_spotify_client().set_repeat(state, device_id=device_id)


# ── Action Debounce & Call Deduplication ────────────────────────────────────
_call_lock = threading.Lock()
_last_action = ""
_last_query = ""
_last_call_time = 0.0
_CALL_DEBOUNCE_SEC = 1.5


def spotify_control(
    parameters: dict,
    response=None,
    player=None,
    session_memory=None,
    speak=None,
) -> str:
    """
    Main handler for the spotify_control action.
    """
    global _last_action, _last_query, _last_call_time

    params = parameters or {}
    action = params.get("action", "play").lower().strip()
    query = params.get("query", "").strip()
    uri = params.get("uri", "").strip()
    device_id = params.get("device_id")
    search_type = params.get("search_type", "track").strip()

    # Debounce duplicate calls within 1.5 seconds
    with _call_lock:
        now = time.time()
        if (action == _last_action and query == _last_query and (now - _last_call_time) < _CALL_DEBOUNCE_SEC):
            print(f"[Spotify] Coalescing duplicate action '{action}' (query='{query}')")
            return f"Spotify {action} request already executed, sir."
        _last_action = action
        _last_query = query
        _last_call_time = now

    if player and hasattr(player, "write_log"):
        player.write_log(f"[Spotify] Action: {action} query='{query}' uri='{uri}'")
    print(f"[Spotify] Action: {action} | Query: '{query}' | Params: {params}")

    client = get_spotify_client()

    try:
        if action in ("play", "start"):
            # Collision Guard 1: Netflix playback request
            if query and "netflix" in query.lower():
                from core.pilots.netflix.actions import get_netflix_actions
                clean_query = re.sub(r"\b(on|in)\s+netflix\b", "", query, flags=re.IGNORECASE).strip()
                return get_netflix_actions().play_netflix(clean_query or query)

            # Collision Guard 2: Video Trailer request
            if query and re.search(r"\b(trailer|teaser|clip)\b", query.lower()):
                from actions.hud_video import hud_video
                return hud_video(parameters={"action": "play", "target": query}, player=player, speak=speak)

            res = client.play(
                query=query if query else None,
                uri=uri if uri else None,
                device_id=device_id,
                search_type=search_type
            )
            track_title = res.get("track", query or "Spotify Track")
            artist = res.get("artist", "")
            track_uri = res.get("uri", uri)

            if res.get("status") != "playing":
                return res.get("error", "Spotify could not start playback.")

            # Update Tactical Audio Player deck on MainWindow
            if player:
                if hasattr(player, "set_spotify_playback"):
                    player.set_spotify_playback(track_title, artist, track_uri)
                elif hasattr(player, "_bg_music") and player._bg_music:
                    player._bg_music.set_spotify_playback(track_title, artist, track_uri)

            artist_phrase = f" by {artist}" if artist and artist.strip().lower() != track_title.strip().lower() else ""
            return f"Playing {track_title}{artist_phrase} on Spotify, sir."

        elif action in ("pause", "stop"):
            if "audio core" in query.lower() or "tron" in query.lower():
                if player:
                    if hasattr(player, "pause_audio_core"):
                        player.pause_audio_core()
                    elif hasattr(player, "_bg_music") and player._bg_music:
                        player._bg_music.pause()
                return "Audio Core paused, sir."

            if not client.control_playback("pause", device_id=device_id):
                return "Spotify could not pause playback. Check the active Connect device."
            if player and hasattr(player, "set_spotify_playback_state"):
                player.set_spotify_playback_state(False)
            return "Spotify playback paused, sir."

        elif action in ("resume", "unpause"):
            if "audio core" in query.lower() or "tron" in query.lower():
                if player:
                    if hasattr(player, "resume_audio_core"):
                        player.resume_audio_core()
                    elif hasattr(player, "_bg_music") and player._bg_music:
                        player._bg_music.play()
                return "Audio Core resumed, sir."

            if not client.control_playback("resume", device_id=device_id):
                return "Spotify could not resume playback. Check the active Connect device."
            if player and hasattr(player, "set_spotify_playback_state"):
                player.set_spotify_playback_state(True)
            return "Resuming Spotify playback, sir."

        elif action in ("skip_next", "next"):
            ok = client.control_playback("skip_next", device_id=device_id)
            return "Skipped to next track, sir." if ok else "Spotify could not skip tracks."

        elif action in ("skip_previous", "prev", "previous"):
            ok = client.control_playback("skip_previous", device_id=device_id)
            return "Returning to previous track, sir." if ok else "Spotify could not change tracks."

        elif action in ("close", "exit", "quit", "kill"):
            # Terminate Spotify desktop processes safely
            try:
                import psutil
                for proc in psutil.process_iter(['name']):
                    pname = (proc.info['name'] or '').lower()
                    if 'spotify' in pname:
                        try:
                            proc.terminate()
                        except Exception:
                            pass
            except Exception:
                if sys.platform == "win32":
                    subprocess.Popen(["taskkill", "/F", "/IM", "Spotify.exe", "/T"], shell=False)

            if player:
                if hasattr(player, "restore_tron_music"):
                    player.restore_tron_music()
                elif hasattr(player, "_bg_music") and player._bg_music:
                    player._bg_music.clear_spotify_and_restore_tron()

            return "Spotify has been closed and the default TRON background score restored, sir."

        elif action in ("queue", "add_to_queue"):
            if not uri and query:
                # Get more results to choose from, then sort by popularity
                results = client.search(query, search_type="track", limit=10)
                if results:
                    # Sort by popularity (descending) and take the most popular
                    results.sort(key=lambda x: x.get("popularity", 0), reverse=True)
                    uri = results[0]["uri"]
            if uri:
                ok = client.manage_queue(uri, action="add", device_id=device_id)
                return "Added track to Spotify queue, sir." if ok else "Could not add track to queue, sir."
            else:
                return "Please specify a song or URI to add to the queue, sir."

        elif action in ("set_volume", "volume"):
            vol = params.get("volume_percent", 50)
            client.set_volume(int(vol), device_id=device_id)
            return f"Spotify volume set to {vol}%, sir."

        elif action in ("get_devices", "devices", "list_devices"):
            devs = client.get_devices()
            if devs:
                dev_names = [f"{d['name']} ({d['type']})" + (" [ACTIVE]" if d.get('is_active') else "") for d in devs]
                return "Available Spotify devices: " + ", ".join(dev_names)
            else:
                return "No active Spotify devices found, sir. Please open Spotify on your device."

        elif action in ("shuffle", "set_shuffle"):
            state_val = str(params.get("state", "true")).lower() in ("true", "1", "yes", "on")
            client.set_shuffle(state_val, device_id=device_id)
            return f"Spotify shuffle mode {'enabled' if state_val else 'disabled'}, sir."

        elif action in ("repeat", "set_repeat"):
            repeat_val = str(params.get("state", "off")).lower()
            client.set_repeat(repeat_val, device_id=device_id)
            return f"Spotify repeat mode set to {repeat_val}, sir."

        elif action in ("search", "find"):
            results = client.search(query, search_type=search_type, limit=5)
            if not results:
                return f"No Spotify results found for '{query}', sir."
            else:
                lines = [f"Spotify search results for '{query}':"]
                for i, r in enumerate(results, 1):
                    popularity = r.get('popularity', 0)
                    lines.append(f"{i}. {r['name']} — {r['artist']} [Popularity: {popularity}/100] ({r['uri']})")
                return "\n".join(lines)

        elif action in ("current_track", "what_is_playing", "now_playing"):
            cur = client.get_current_playback()
            if cur and cur.get("name"):
                if player and hasattr(player, "set_spotify_playback"):
                    player.set_spotify_playback(
                        cur["name"], cur.get("artist", ""), cur.get("uri", ""),
                        cur.get("is_playing", False),
                    )
                return f"Currently playing: {cur['name']} by {cur.get('artist', 'Unknown')}."
            else:
                return "No Spotify track currently reported as playing, sir."

        elif action in ("restore_tron", "tron_music", "default_music"):
            if player:
                if hasattr(player, "restore_tron_music"):
                    player.restore_tron_music()
                elif hasattr(player, "_bg_music") and player._bg_music:
                    player._bg_music.clear_spotify_and_restore_tron()
            return "Restored default TRON Legacy background score, sir."

        else:
            return f"Unknown Spotify action: '{action}'. Available: play, pause, resume, next, prev, queue, set_volume, get_devices, shuffle, repeat, search, current_track, close, restore_tron."

    except Exception as e:
        logger.error(f"Error executing Spotify action '{action}': {e}", exc_info=True)
        return f"Spotify action '{action}' encountered an issue, sir: {e}"


# ── Tool declaration (auto-discovered by core/action_loader.py) ──────────────
TOOL = {
    "name": "spotify_control",
    "description": (
        "Controls Spotify Connect playback, search, and queue through the authenticated Web API. "
        "It never opens the Spotify desktop app automatically; playback requires an available Connect device. "
        "By default, requests to play songs or music target Spotify. "
        "Use for: playing songs/tracks/albums/playlists, pause, resume, skip next, skip previous, volume, queue management, "
        "closing Spotify, and restoring the default TRON Legacy background score."
    ),
    "scheduling": "WHEN_IDLE",
    "parameters": {
        "type": "OBJECT",
        "properties": {
            "action": {
                "type": "STRING",
                "description": (
                    "play | pause | resume | next | prev | queue | set_volume | "
                    "get_devices | shuffle | repeat | search | current_track | close | restore_tron (default: play)"
                )
            },
            "query": {
                "type": "STRING",
                "description": "Song name, artist, album, or playlist search query"
            },
            "search_type": {
                "type": "STRING",
                "description": "track | album | artist | playlist (default: track)"
            },
            "uri": {
                "type": "STRING",
                "description": "Spotify URI (e.g. spotify:track:..., spotify:album:..., spotify:playlist:...)"
            },
            "device_id": {
                "type": "STRING",
                "description": "Optional target Spotify device ID"
            },
            "volume_percent": {
                "type": "INTEGER",
                "description": "Volume percentage 0 to 100"
            },
            "state": {
                "type": "STRING",
                "description": "For shuffle: 'true'/'false'. For repeat: 'track'|'context'|'off'"
            }
        },
        "required": []
    },
    "handler": spotify_control,
}


# ── Interactive OAuth Authorization Flow ─────────────────────────────────────

import http.server
import urllib.parse


class _OAuthCallbackHandler(http.server.BaseHTTPRequestHandler):
    """Local HTTP handler that captures the Spotify OAuth authorization code or error."""
    auth_code: Optional[str] = None
    auth_error: Optional[str] = None

    def do_GET(self):
        """Handles the /callback redirect, storing the auth code or error and replying with HTML."""
        parsed = urllib.parse.urlparse(self.path)
        if parsed.path == "/callback":
            params = urllib.parse.parse_qs(parsed.query)
            if "code" in params:
                _OAuthCallbackHandler.auth_code = params["code"][0]
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.end_headers()
                html = (
                    "<html><body style='font-family:sans-serif;background:#0d1117;color:#58a6ff;text-align:center;padding:50px;'>"
                    "<h2>ALFRED Spotify Authorization Successful!</h2>"
                    "<p style='color:#c9d1d9;'>Your user authorization token has been captured. Direct Web API playback is now fully unlocked.</p>"
                    "<p style='color:#8b949e;'>You can close this tab and return to ALFRED.</p>"
                    "</body></html>"
                )
                self.wfile.write(html.encode("utf-8"))
            elif "error" in params:
                _OAuthCallbackHandler.auth_error = params["error"][0]
                self.send_response(400)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.end_headers()
                self.wfile.write(b"Authorization failed or was denied.")
        else:
            self.send_response(404)
            self.end_headers()

    def log_message(self, format, *args):
        """Suppresses the default HTTP request logging."""
        pass


def authorize_user(port: int = 8888) -> bool:
    """
    Launches browser for Spotify User Authorization (OAuth 2.0 PKCE / Authorization Code),
    listens on http://127.0.0.1:8888/callback, exchanges the code for a refresh token,
    and saves it to config/api_keys.json.
    """
    client = get_spotify_client()
    client_id = client._client_id
    client_secret = client._client_secret
    if not client_id or not client_secret:
        print("[Spotify] Missing spotify_client_id or spotify_client_secret in config/api_keys.json")
        return False

    redirect_uri = f"http://127.0.0.1:{port}/callback"
    scopes = [
        "user-modify-playback-state",
        "user-read-playback-state",
        "user-read-currently-playing",
        "streaming",
        "playlist-read-private",
        "app-remote-control"
    ]
    scope_str = quote_plus(" ".join(scopes))
    auth_url = (
        f"https://accounts.spotify.com/authorize?"
        f"client_id={client_id}&response_type=code&redirect_uri={quote_plus(redirect_uri)}&scope={scope_str}"
    )

    _OAuthCallbackHandler.auth_code = None
    _OAuthCallbackHandler.auth_error = None

    try:
        server = http.server.HTTPServer(("127.0.0.1", port), _OAuthCallbackHandler)
        server.timeout = 120
    except Exception as e:
        print(f"[Spotify] Could not bind local callback server on port {port}: {e}")
        return False

    print(f"[Spotify] Opening browser for Spotify User Authorization...")
    webbrowser.open(auth_url)

    while _OAuthCallbackHandler.auth_code is None and _OAuthCallbackHandler.auth_error is None:
        server.handle_request()

    server.server_close()

    code = _OAuthCallbackHandler.auth_code
    if not code:
        print(f"[Spotify] Authorization failed: {_OAuthCallbackHandler.auth_error}")
        return False

    # Exchange authorization code for user-scoped tokens
    auth_header = base64.b64encode(f"{client_id}:{client_secret}".encode()).decode()
    try:
        resp = requests.post(
            "https://accounts.spotify.com/api/token",
            headers={
                "Authorization": f"Basic {auth_header}",
                "Content-Type": "application/x-www-form-urlencoded"
            },
            data={
                "grant_type": "authorization_code",
                "code": code,
                "redirect_uri": redirect_uri
            },
            timeout=10
        )
        if resp.status_code == 200:
            data = resp.json()
            refresh_token = data.get("refresh_token")
            access_token = data.get("access_token")
            if refresh_token and API_CONFIG_PATH.exists():
                cfg = json.loads(API_CONFIG_PATH.read_text(encoding="utf-8"))
                cfg["spotify_refresh_token"] = refresh_token
                if access_token:
                    cfg["spotify_access_token"] = access_token
                atomic_write(API_CONFIG_PATH, json.dumps(cfg, indent=4))
                print("\n[Spotify] Authorization successful!")
                print("[Spotify] spotify_refresh_token has been saved to config/api_keys.json.")
                print("[Spotify] Direct Web API playback is now active!\n")
                client._refresh_token = refresh_token
                client._access_token = access_token or ""
                client._token_expires_at = time.time() + data.get("expires_in", 3600)
                return True
        else:
            print(f"[Spotify] Token exchange failed ({resp.status_code}): {resp.text}")
    except Exception as e:
        print(f"[Spotify] Error during token exchange: {e}")
    return False


if __name__ == "__main__":
    print("Initiating Spotify User Authorization...")
    authorize_user()
