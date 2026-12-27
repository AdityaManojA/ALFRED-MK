//! spotify_control, audio_core.
use std::sync::{Arc, LazyLock};

use alfred_core::tool::Scheduling;
use alfred_core::tool::{integer, plain, string};
use alfred_core::{Args, ErrorKind, Registry, Res, Tool, ToolCtx, ToolResult, bail};
use regex::Regex;

use crate::spotify::{Row, Spotify};

/// Hold app prompts back so nothing is said over the first bars.
const QUIET_S: f64 = 15.0;

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "spotify_control",
            "Controls Spotify through its Web API: play songs, albums, artists or playlists, pause, resume, \
             skip, queue, volume, shuffle, repeat, search, list devices, say what is playing. Requests to play \
             a song or music go here by default. Needs a Spotify device; when none is active it may open the \
             Spotify app on this computer.",
            spotify_control,
        )
        .param(
            "action",
            string(
                "play | pause | resume | next | prev | queue | set_volume | get_devices | shuffle | repeat | \
                 search | current_track | close | restore_tron (default: play)",
            ),
        )
        .param("query", string("Title and artist as you know them, corrected for mishearing. For music from a film, series or game: its title and 'main theme' or 'soundtrack' ('Titanic main theme'), never 'theme song'"))
        .param("search_type", string("track | album | artist | playlist (default: track)"))
        .param("uri", string("Spotify URI (e.g. spotify:track:..., spotify:album:..., spotify:playlist:...)"))
        .param("device_id", string("Optional target Spotify device ID"))
        .param("volume_percent", integer("Volume percentage 0 to 100"))
        .param("state", string("For shuffle: 'true'/'false'. For repeat: 'track'|'context'|'off'"))
        .scheduling(Scheduling::WhenIdle)
        .repeat(5),
    );
    reg.add(
        Tool::new(
            "audio_core",
            "Controls the app's own background music player (the ambient score, also called the audio core), \
             not Spotify. Only when the user names the background music, ambient music or audio core: pause, \
             resume, stop, skip, volume, or what it is playing. A bare 'mute' is computer_settings.",
            audio_core,
        )
        .param(
            "action",
            string("pause | resume | play | stop | set_volume | status | next | prev | restore_tron (default: pause)"),
        )
        .param("volume_percent", integer("Base volume percentage 0 to 100 (for set_volume action)"))
        .scheduling(Scheduling::WhenIdle)
        .repeat(5),
    );
}

fn action(args: &Args, default: &str) -> String {
    let raw = args.str_or("action", default);
    let raw = if raw.is_empty() { default.to_owned() } else { raw };
    raw.to_lowercase().replace([' ', '-'], "_")
}

fn quiet(text: impl Into<String>) -> ToolResult {
    ToolResult { text: text.into(), silent: true, quiet_s: QUIET_S, ..ToolResult::default() }
}

fn title(row: &Row) -> String {
    let (name, artist) = (&row.name, &row.artist);
    if !artist.is_empty() && artist.to_lowercase() != name.to_lowercase() {
        return format!("{name} by {artist}");
    }
    name.clone()
}

/// "é" -> 'e'. shortcut: Latin letters only; other scripts must be written alike, use the
/// unicode-normalization crate if that turns up
fn bare(c: char) -> char {
    const LETTERS: [(char, &str); 14] = [
        ('a', "àáâãäåāăą"),
        ('c', "çćč"),
        ('d', "ďđ"),
        ('e', "èéêëēėęě"),
        ('g', "ğ"),
        ('i', "ìíîïīįı"),
        ('l', "ł"),
        ('n', "ñńň"),
        ('o', "òóôõöøōő"),
        ('r', "ř"),
        ('s', "śşšș"),
        ('t', "ťțţ"),
        ('u', "ùúûüūůű"),
        ('y', "ýÿ"),
    ];
    LETTERS.iter().find(|(_, all)| all.contains(c)).map_or(c, |(plain, _)| *plain)
}

/// Whether every word asked for is in what was found.
fn holds(found: &str, asked: &str) -> bool {
    const SMALL: [&str; 20] = [
        "a", "an", "and", "by", "from", "in", "music", "of", "on", "some", "song", "the", "album", "albums",
        "play", "playlist", "songs", "track", "tracks", "artist",
    ];
    let words = |t: &str| -> Vec<String> {
        let low: String = t.to_lowercase().replace(['\'', '’'], "").chars().map(bare).collect();
        low.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect()
    };
    let found = words(found);
    words(asked).iter().all(|w| SMALL.contains(&w.as_str()) || found.contains(w))
}

/// The sign-in waits for the browser for up to two minutes: far too long for a tool call, so
/// it runs on a worker and the outcome is spoken later.
fn connect(sp: Arc<Spotify>, ctx: &ToolCtx) -> ToolResult {
    let later = ctx.clone();
    ctx.core.workers.spawn(
        "spotify-connect",
        Box::new(move || {
            let text = sp.connect().unwrap_or_else(|e| match e.kind {
                ErrorKind::Internal => {
                    log::error!("spotify sign-in failed: {e}");
                    "The Spotify sign-in failed.".into()
                }
                _ => e.say,
            });
            later.say(&text, "spotify_connect");
        }),
    );
    "The Spotify sign-in page is opening in the browser. Approve it there.".into()
}

fn spotify_control(args: &Args, ctx: &ToolCtx) -> Res<ToolResult> {
    static OWN_SCORE: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"\b(audio core|tron|background music)\b").ok());
    let said = action(args, "play");
    let act = match said.as_str() {
        "play" | "start" => "play",
        "pause" | "stop" => "pause",
        "resume" | "unpause" => "resume",
        "next" | "skip_next" | "skip" => "next",
        "prev" | "previous" | "skip_previous" => "prev",
        "queue" | "add_to_queue" => "queue",
        "set_volume" | "volume" => "volume",
        "get_devices" | "devices" | "list_devices" => "devices",
        "shuffle" | "set_shuffle" => "shuffle",
        "repeat" | "set_repeat" => "repeat",
        "search" | "find" => "search",
        "current_track" | "what_is_playing" | "now_playing" => "current",
        "close" | "exit" | "quit" | "kill" => "close",
        "restore_tron" | "tron_music" | "default_music" => "restore",
        "connect" | "authorize" | "login" => "connect",
        _ => bail!(
            "Unknown Spotify action '{said}'. Use one of: play, pause, resume, next, prev, queue, \
             set_volume, get_devices, shuffle, repeat, search, current_track, close."
        ),
    };
    let (query, uri, device) = (args.str("query"), args.str("uri"), args.str("device_id"));
    let mut kind = args.str("search_type").to_lowercase();
    if kind.is_empty() {
        kind = "track".into();
    }
    let core = OWN_SCORE.as_ref().is_some_and(|r| r.is_match(&query.to_lowercase()));
    if act == "restore" || (core && matches!(act, "pause" | "resume")) {
        // the legacy tool also steered the app's own score; that lives in audio_core now
        let verb = if act == "pause" { "pause" } else { "play" };
        return Ok(ctx.services.music.need()?.command(verb, 0.0)?.into());
    }
    if act == "close" {
        ctx.platform.quit_app("Spotify")?;
        return Ok("Spotify closed.".into());
    }
    let Ok(sp) = ctx.services.ext::<Spotify>() else { bail!("Spotify is not available right now.") };
    Ok(match act {
        "connect" => connect(sp, ctx),
        "play" => {
            let row = sp.play(&query, &uri, &kind, &device, &ctx.cancel)?;
            let found = title(&row);
            if found.is_empty() {
                quiet("Playing on Spotify.")
            } else if uri.is_empty() && !holds(&found, &query) {
                // he must be able to say so: not silent
                let text = format!("Asked for {query}; the closest was {found}, which is playing now.");
                ToolResult { silent: false, ..quiet(text) }
            } else {
                quiet(format!("Playing {found} on Spotify."))
            }
        }
        "pause" | "resume" | "next" | "prev" => {
            sp.transport(act, &device)?;
            quiet(match act {
                "pause" => "Spotify playback paused.",
                "resume" => "Resuming Spotify playback.",
                "next" => "Skipped to the next track.",
                _ => "Back to the previous track.",
            })
        }
        "queue" => {
            let mut row = Row { uri, ..Row::default() };
            if row.uri.is_empty() {
                if query.is_empty() {
                    bail!("Say which song to add to the queue.");
                }
                row = match sp.search(&query, "track", 1)?.into_iter().next() {
                    Some(row) => row,
                    None => bail!("No Spotify result found for '{query}'."),
                };
            }
            sp.queue(&row.uri, &device)?;
            let mut name = title(&row);
            if name.is_empty() {
                name = "the track".into();
            }
            quiet(format!("Added {name} to the Spotify queue."))
        }
        "volume" => {
            let percent = args.int("volume_percent", 50)?.clamp(0, 100);
            sp.volume(percent, &device)?;
            quiet(format!("Spotify volume set to {percent} percent."))
        }
        "shuffle" => {
            let on = args.bool("state", true);
            sp.shuffle(on, &device)?;
            quiet(format!("Spotify shuffle {}.", if on { "on" } else { "off" }))
        }
        "repeat" => {
            let mode = args.choice("state", &["track", "context", "off"], "off")?;
            sp.repeat(&mode, &device)?;
            quiet(format!("Spotify repeat set to {mode}."))
        }
        "search" => {
            let rows = sp.search(&query, &kind, 5)?;
            if rows.is_empty() {
                return Ok(format!("No Spotify results found for '{query}'.").into());
            }
            let list: Vec<_> =
                rows.iter().enumerate().map(|(i, r)| format!("{}. {}", i + 1, title(r))).collect();
            format!("Spotify results for '{query}': {}.", list.join("; ")).into()
        }
        "devices" => {
            let found = sp.devices()?;
            if found.is_empty() {
                return Ok("No Spotify devices found. Open Spotify on a device first.".into());
            }
            let list: Vec<_> = found
                .iter()
                .map(|d| {
                    let or = |k: &str, other: &str| {
                        Some(plain(&d[k])).filter(|v| !v.is_empty()).unwrap_or(other.into())
                    };
                    let active = if d["is_active"] == true { ", active" } else { "" };
                    format!("{} ({}{active})", or("name", "unnamed"), or("type", "device").to_lowercase())
                })
                .collect();
            format!("Spotify devices: {}.", list.join(", ")).into()
        }
        _ => match sp.now_playing()? {
            None => "Nothing is playing on Spotify.".into(),
            Some((row, playing)) => {
                format!("{}: {}.", if playing { "Playing now" } else { "Paused" }, title(&row)).into()
            }
        },
    })
}

fn audio_core(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let said = action(args, "pause");
    let act = match said.as_str() {
        "pause" | "stop" | "halt" | "turn_off" | "off" | "disable" => "pause",
        "resume" | "play" | "start" | "unpause" | "turn_on" | "on" | "enable" | "restore_tron"
        | "tron_music" | "default_score" => "play",
        "toggle" | "toggle_play" => "toggle",
        "set_volume" | "volume" => "volume",
        "next" | "skip_next" | "skip" => "next",
        "prev" | "previous" | "skip_prev" => "prev",
        "status" | "info" | "what_is_playing" => "status",
        "mute" => bail!(
            "Nothing was muted. For the user's microphone use computer_settings mute_mic, for all sound its \
             mute; for this music only, pause."
        ),
        _ => bail!(
            "Unknown background music action '{said}'. Use one of: pause, resume, toggle, set_volume, status, \
             next, prev."
        ),
    };
    let music = ctx.services.music.need()?;
    match act {
        "status" => {
            let now = music.status();
            let mut text = format!("Background music is {}", if now.playing { "playing" } else { "paused" });
            if !now.track.is_empty() {
                text += &format!(": {}", now.track);
            }
            Ok(format!("{text}, at {} percent volume.", now.volume))
        }
        "volume" => music.command("volume", args.int("volume_percent", 10)?.clamp(0, 100) as f64),
        _ => music.command(act, 0.0),
    }
}

#[cfg(test)]
mod tests;
