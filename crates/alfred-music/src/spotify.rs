//! Web API client: search, Connect playback, token refresh. Every failure is a speakable error.
use std::sync::{Arc, LazyLock};

use alfred_core::net::{Body, Req, Resp};
use alfred_core::platform::Platform;
use alfred_core::text::{close_matches, squeeze};
use alfred_core::tool::{Cancel, plain};
use alfred_core::{AlfredError, Core, Map, Res, Value, bail, json};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use parking_lot::Mutex;
use regex::Regex;

use crate::envfile;

const API: &str = "https://api.spotify.com/v1";
pub(crate) const TOKEN_URL: &str = "https://accounts.spotify.com/api/token";
const KINDS: [&str; 4] = ["track", "album", "artist", "playlist"];
const EXPIRED: &str = "Spotify authorization expired. Reconnect Spotify in settings.";
const NOT_CONNECTED: &str = "Connect Spotify in settings to authorize playback control.";
const NO_DEVICE: &str = "No controllable Spotify Connect device is available. Start Spotify on a phone, \
                         browser, speaker, or computer, then try again.";

fn refused(status: u16) -> String {
    match status {
        401 => EXPIRED.into(),
        403 => "Spotify refused to do that.".into(), // it does not tell why: Premium, the device, or paused already
        404 => {
            "Spotify could not activate the selected Connect device. Start playback on it once, then retry."
                .into()
        }
        429 => "Spotify is rate limiting playback requests. Wait briefly and retry.".into(),
        s => format!("Spotify answered {s}."),
    }
}

/// The reply as JSON; Null for an empty or unreadable one.
pub(crate) fn body(reply: &Resp) -> Value {
    reply.json().unwrap_or(Value::Null)
}

fn regex(cell: &'static LazyLock<Option<Regex>>, text: &str, with: &str) -> String {
    cell.as_ref().map_or_else(|| text.to_owned(), |r| r.replace(text, with).into_owned())
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    pub name: String,
    pub artist: String,
    pub uri: String,
    pub kind: String,
}

fn row(item: &Value, kind: &str) -> Row {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let artist = if kind == "playlist" {
        text(&item["owner"]["display_name"])
    } else {
        let all = item["artists"].as_array().into_iter().flatten();
        all.filter_map(|a| a["name"].as_str()).collect::<Vec<_>>().join(", ")
    };
    Row { name: text(&item["name"]), artist, uri: text(&item["uri"]), kind: kind.into() }
}

/// The items of a paged reply that can be played.
fn playable(page: &Value) -> impl Iterator<Item = &Value> {
    page["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| i["uri"].as_str().is_some_and(|u| !u.is_empty()))
}

/// One client per process. Thread-safe.
pub struct Spotify {
    pub(crate) core: Arc<Core>,
    pub(crate) platform: Arc<dyn Platform>,
    /// (access token, expiry on the monotonic clock). Held across the refresh request on
    /// purpose: refresh tokens rotate, so two refreshes at once would lose one.
    token: Mutex<(String, f64)>,
}

/// Whether there is a client id, without which even the sign-in fails. The old store is not decrypted for it.
pub(crate) fn may_connect(core: &Core) -> bool {
    let old = || std::fs::read_to_string(core.paths.secrets_file()).unwrap_or_default();
    !core.config.str("spotify_client_id").is_empty() || old().contains("spotify.client_id=")
}

impl Spotify {
    pub fn new(core: Arc<Core>, platform: Arc<dyn Platform>) -> Self {
        Self { core, platform, token: Mutex::default() }
    }

    // ---- credentials and tokens -------------------------------------------
    /// (client id, client secret, refresh token): config first, legacy store second.
    pub(crate) fn creds(&self) -> (String, String, String) {
        let names = ["client_id", "client_secret", "refresh_token"];
        let mut found = names.map(|n| self.core.config.str(&format!("spotify_{n}")));
        if found.iter().any(String::is_empty) {
            let old = envfile::read(&self.core);
            for (value, name) in found.iter_mut().zip(names) {
                if value.is_empty() {
                    *value = old.get(&format!("spotify.{name}")).map_or("", |v| v.trim()).to_owned();
                }
            }
        }
        let [id, secret, refresh] = found;
        (id, secret, refresh)
    }

    /// Keeps a token reply: in memory, and in the config so log redaction knows it.
    fn store(&self, token: &mut (String, f64), data: &Value) -> Res<String> {
        let access = plain(&data["access_token"]);
        if access.is_empty() {
            bail!("Spotify sign-in answered 200. Try again shortly.");
        }
        let life = plain(&data["expires_in"]).parse().ok().filter(|s: &f64| *s > 0.0).unwrap_or(3600.0);
        *token = (access.clone(), self.core.clock.mono() + life);
        let mut saved = Map::new();
        saved.insert("spotify_access_token".into(), access.clone().into());
        let rotated = plain(&data["refresh_token"]); // PKCE refresh tokens rotate
        if !rotated.is_empty() {
            saved.insert("spotify_refresh_token".into(), rotated.into());
        }
        self.core.config.update(saved)?;
        Ok(access)
    }

    pub(crate) fn adopt(&self, data: &Value) -> Res<()> {
        self.store(&mut self.token.lock(), data).map(drop)
    }

    pub(crate) fn grant(&self, form: &[(&str, &str)], secret: &str) -> Res<Resp> {
        let mut req = form.iter().fold(Req::post(TOKEN_URL).timeout(8.0), |r, (k, v)| r.form(k, v));
        if !secret.is_empty() {
            let id = form.iter().find(|(k, _)| *k == "client_id").map_or("", |(_, v)| v);
            req = req.header("Authorization", format!("Basic {}", STANDARD.encode(format!("{id}:{secret}"))));
        }
        self.core.net.send(&req)
    }

    fn token(&self, force: bool) -> Res<String> {
        let mut token = self.token.lock();
        if !token.0.is_empty() && !force && self.core.clock.mono() < token.1 - 60.0 {
            return Ok(token.0.clone());
        }
        let (id, secret, refresh) = self.creds();
        if id.is_empty() || refresh.is_empty() {
            bail!("{NOT_CONNECTED}");
        }
        let form = [("grant_type", "refresh_token"), ("refresh_token", refresh.as_str()), ("client_id", &id)];
        let mut reply = self.grant(&form, &secret)?;
        if !secret.is_empty() && matches!(reply.status, 400 | 401) {
            // a token issued by the PKCE sign-in is refused when the secret is sent
            reply = self.grant(&form, "")?;
        }
        match reply.status {
            400 | 401 => {
                token.0.clear();
                bail!("{EXPIRED}")
            }
            200 => {}
            s => bail!("Spotify sign-in answered {s}. Try again shortly."),
        }
        log::info!("spotify token refreshed");
        self.store(&mut token, &body(&reply))
    }

    /// One API call; a 401 refreshes the token and retries once.
    fn call(&self, mut req: Req) -> Res<Resp> {
        // the HTTP client sends no length for a bodyless PUT or POST, which Spotify refuses (411)
        if req.body == Body::None && req.method != "GET" {
            req = req.header("Content-Length", 0);
        }
        let send = |force| -> Res<Resp> {
            let auth = format!("Bearer {}", self.token(force)?);
            self.core.net.send(&req.clone().header("Authorization", auth).timeout(6.0))
        };
        let mut reply = send(false)?;
        if reply.status == 401 {
            reply = send(true)?;
        }
        if reply.status >= 400 {
            return Err(AlfredError::user(refused(reply.status)));
        }
        Ok(reply)
    }

    fn get(&self, path: &str) -> Res<Value> {
        Ok(body(&self.call(Req::get(format!("{API}/{path}")))?))
    }

    // ---- search -------------------------------------------------------------
    /// Results in Spotify's own relevance order.
    pub fn search(&self, query: &str, kind: &str, limit: usize) -> Res<Vec<Row>> {
        static BY: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)\s+by\s+.*").ok());
        let query = squeeze(query);
        let kind = if KINDS.contains(&kind) { kind } else { "track" };
        if query.is_empty() {
            return Ok(vec![]);
        }
        let find = |q: &str| -> Res<Vec<Row>> {
            let req =
                Req::get(format!("{API}/search")).query("q", q).query("type", kind).query("limit", limit);
            let data = body(&self.call(req)?);
            Ok(playable(&data[format!("{kind}s")]).map(|i| row(i, kind)).collect())
        };
        let rows = find(&query)?;
        let head = regex(&BY, &query, "");
        if rows.is_empty() && !head.is_empty() && head != query {
            return find(&head); // speech-to-text hears "679 by 35" for an unknown artist
        }
        Ok(rows)
    }

    /// The user's own or followed playlist that best matches. Public search cannot see private
    /// playlists and ranks strangers' above the user's.
    pub fn my_playlist(&self, query: &str) -> Res<Option<Row>> {
        static FILLER: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\b(my|playlist|the)\b").ok());
        let lower = query.to_lowercase();
        let want =
            squeeze(&FILLER.as_ref().map_or_else(|| lower.as_str().into(), |r| r.replace_all(&lower, " ")));
        if want.is_empty() {
            return Ok(None);
        }
        let mine = match self.core.cache.get("spotify:playlists") {
            Some(hit) => hit,
            None => {
                let (mut all, mut url) = (vec![], format!("{API}/me/playlists?limit=50"));
                // "next" is a complete URL; the token only ever goes to the API
                while url.starts_with(API) && all.len() < 300 {
                    let data = body(&self.call(Req::get(url))?);
                    all.extend(playable(&data).cloned());
                    url = plain(&data["next"]);
                }
                let all = json!(all);
                self.core.cache.put("spotify:playlists", all.clone(), 600.0);
                all
            }
        };
        let names: Vec<(String, &Value)> =
            mine.as_array().into_iter().flatten().map(|p| (plain(&p["name"]).to_lowercase(), p)).collect();
        let exact = names.iter().rev().find(|(n, _)| *n == want);
        let part =
            || names.iter().find(|(n, _)| !n.is_empty() && (n.contains(&want) || want.contains(n.as_str())));
        let close = || {
            let all: Vec<&str> = names.iter().map(|(n, _)| n.as_str()).collect();
            let best = *close_matches(&want, &all, 1, 0.75).first()?;
            names.iter().rev().find(|(n, _)| n == best)
        };
        Ok(exact.or_else(part).or_else(close).map(|(_, p)| row(p, "playlist")))
    }

    // ---- devices ------------------------------------------------------------
    pub fn devices(&self) -> Res<Vec<Value>> {
        let data = self.get("me/player/devices")?;
        Ok(data["devices"].as_array().into_iter().flatten().filter(|d| d.is_object()).cloned().collect())
    }

    /// The given device, else the active one, else the first that may be controlled, else the
    /// desktop app once it has been woken.
    pub fn pick_device(&self, device_id: &str, cancel: &Cancel) -> Res<String> {
        if !device_id.is_empty() {
            return Ok(device_id.into());
        }
        let usable = || -> Res<Option<String>> {
            let mut free = self.devices()?;
            free.retain(|d| !plain(&d["id"]).is_empty() && d["is_restricted"] != true);
            let best = free.iter().find(|d| d["is_active"] == true).or(free.first());
            Ok(best.map(|d| plain(&d["id"])))
        };
        if let Some(id) = usable()? {
            return Ok(id);
        }
        if self.platform.open_app("Spotify").is_ok() {
            for _ in 0..10 {
                // the app needs a few seconds to register as a device
                if self.core.clock.wait(1.0, cancel) {
                    break;
                }
                if let Some(id) = usable()? {
                    return Ok(id);
                }
            }
        }
        bail!("{NO_DEVICE}")
    }

    // ---- playback -----------------------------------------------------------
    /// Starts a search result or a URI; with neither, resumes. Returns what started.
    pub fn play(&self, query: &str, uri: &str, kind: &str, device_id: &str, cancel: &Cancel) -> Res<Row> {
        static VERB: LazyLock<Option<Regex>> =
            LazyLock::new(|| Regex::new(r"(?i)^(play|start|put on)\s+").ok());
        let mut chosen = Row { uri: uri.into(), kind: kind.into(), ..Row::default() };
        if !query.is_empty() && uri.is_empty() {
            let mut clean = regex(&VERB, query.trim(), "");
            if clean.is_empty() {
                clean = query.into();
            }
            let own = if kind == "playlist" { self.my_playlist(&clean)? } else { None };
            chosen = match own {
                Some(row) => row,
                None => match self.search(&clean, kind, 5)?.into_iter().next() {
                    Some(row) => row,
                    None => bail!("No Spotify result found for '{query}'."),
                },
            };
        }
        let device = self.pick_device(device_id, cancel)?;
        let mut req = Req::new("PUT", format!("{API}/me/player/play")).query("device_id", device);
        if !chosen.uri.is_empty() {
            req = req.json(if chosen.uri.contains(":track:") {
                json!({"uris": [chosen.uri]})
            } else {
                json!({"context_uri": chosen.uri})
            });
        }
        self.call(req)?;
        Ok(chosen)
    }

    fn player(&self, method: &str, what: &str, param: Option<(&str, &str)>, device_id: &str) -> Res<()> {
        let mut req = Req::new(method, format!("{API}/me/player/{what}"));
        if let Some((k, v)) = param {
            req = req.query(k, v);
        }
        if !device_id.is_empty() {
            req = req.query("device_id", device_id);
        }
        self.call(req).map(drop)
    }

    /// pause | resume | next | prev on the active device.
    pub fn transport(&self, action: &str, device_id: &str) -> Res<()> {
        let (method, what) = match action {
            "pause" => ("PUT", "pause"),
            "resume" => ("PUT", "play"),
            "next" => ("POST", "next"),
            "prev" => ("POST", "previous"),
            _ => bail!("Unknown Spotify action '{action}'."),
        };
        self.player(method, what, None, device_id)
    }

    pub fn queue(&self, uri: &str, device_id: &str) -> Res<()> {
        self.player("POST", "queue", Some(("uri", uri)), device_id)
    }

    pub fn volume(&self, percent: i64, device_id: &str) -> Res<()> {
        let percent = percent.clamp(0, 100).to_string();
        self.player("PUT", "volume", Some(("volume_percent", &percent)), device_id)
    }

    pub fn shuffle(&self, on: bool, device_id: &str) -> Res<()> {
        self.player("PUT", "shuffle", Some(("state", if on { "true" } else { "false" })), device_id)
    }

    /// track | context | off.
    pub fn repeat(&self, mode: &str, device_id: &str) -> Res<()> {
        self.player("PUT", "repeat", Some(("state", mode)), device_id)
    }

    /// The loaded track and whether it is playing; None when nothing is loaded.
    pub fn now_playing(&self) -> Res<Option<(Row, bool)>> {
        let data = self.get("me/player")?;
        let item = row(&data["item"], "track");
        Ok((!item.name.is_empty()).then(|| (item, data["is_playing"] == true)))
    }
}

#[cfg(test)]
pub(crate) mod tests;
