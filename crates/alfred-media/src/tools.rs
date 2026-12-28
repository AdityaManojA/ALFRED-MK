//! hud_video, youtube_video, netflix_pilot, streaming_pilot.
use std::sync::LazyLock;

use alfred_core::net::Req;
use alfred_core::services::{Ask, llm_failed};
use alfred_core::store::atomic_write;
use alfred_core::tool::{boolean, string};
use alfred_core::{Args, Core, Registry, Res, Tool, ToolCtx, bail};
use regex::Regex;

use crate::transcript;

pub(crate) fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "hud_video",
            "The in-app video player. Use when the user wants a video played in the app or on screen \
             ('play the keynote in the app'), and for its transport once a video is loaded: pause, \
             resume, replay, 'jump to 2:35', 'how much is left', 'close the video'. Bare 'play X' or \
             'play music' is spotify_control.",
            hud_video,
        )
        .param(
            "action",
            string(
                "play | pause | resume | replay | seek | query_time | stop | mute | unmute | louder | quieter",
            ),
        )
        .param("target", string("For play: a search query, a URL or a file path."))
        .param(
            "timestamp",
            string("Start time for play or position for seek: '2:35', '70', 'forward 30 seconds', 'back 10'."),
        )
        .param("locus_confirmed", boolean("True when the user asked for in-app playback."))
        .required(&["action"])
        .repeat(5)
        .platforms(&["macos"]), // the only system with a player, see player.rs
    );
    reg.add(
        Tool::new(
            "youtube_video",
            if cfg!(target_os = "macos") {
                "YouTube in the browser. play opens the first result for a query (or a link); summarize \
                 reads a video's transcript and gives the key points; get_info names a video's title and \
                 channel. For a video inside the app window use hud_video."
            } else {
                "YouTube in the browser. play opens the first result for a query (or a link); summarize \
                 reads a video's transcript and gives the key points; get_info names a video's title and \
                 channel."
            },
            youtube_video,
        )
        .param("action", string("play | summarize | get_info | trending (default: play)"))
        .param("query", string("What to search for."))
        .param("save", boolean("summarize only: also save the summary as a text file on the desktop."))
        .param("region", string("Country code for trending."))
        .param("url", string("A video link, for summarize or get_info."))
        .non_blocking()
        .timeout(90.0),
    );
    reg.add(
        Tool::new(
            "netflix_pilot",
            "Opens Netflix pages in the browser: 'open Netflix', 'search Netflix for X', 'play X on \
             Netflix' (opens the search for it), 'browse horror on Netflix'. It opens pages only: it \
             cannot press play or pick a profile.",
            netflix_pilot,
        )
        .param("action", string("open | search | play | browse | select_profile"))
        .param(
            "query",
            string(
                "Search words, or a genre for browse: action, anime, comedy, documentary, drama, \
                 horror, sci-fi, thriller.",
            ),
        )
        .param("title", string("The film or series for play."))
        .param("profile", string("Profile name."))
        .required(&["action"]),
    );
    reg.add(
        Tool::new(
            "streaming_pilot",
            "Opens Netflix or Crunchyroll pages in the browser: open the site, search, or open the \
             search for a title to play. It opens pages only: pause, resume, next episode, skip intro \
             and profiles are answered with a sentence saying so.",
            streaming_pilot,
        )
        .param("provider", string("netflix | crunchyroll"))
        .param(
            "action",
            string(
                "open | search | play | select_profile | skip_intro | pause | resume | next_episode | \
                 forget_surface",
            ),
        )
        .param("query", string("Search words."))
        .param("title", string("Film, anime or series title."))
        .param("profile", string("Profile name."))
        .param("surface", string("Browser to use, e.g. 'chrome' or 'safari'. Leave out for the default."))
        .param("audio_pref", string("sub | dub (Crunchyroll)."))
        .required(&["provider", "action"]),
    );
}

// ---- time phrases ----
const DEFAULT_SKIP_S: f64 = 10.0;

struct Patterns {
    part: Regex,
    colon: Regex,
    number: Regex,
    back: Regex,
    ahead: Regex,
    start: Regex,
    video_id: Regex,
    hit: Regex,
}
/// None only if a pattern does not compile, which the tests rule out.
static RE: LazyLock<Option<Patterns>> = LazyLock::new(|| {
    let re = |p: &str| Regex::new(p).ok();
    Some(Patterns {
        part: re(
            r"(\d+(?:\.\d+)?|\b(?:a|an|one|two|three|four|five|ten|fifteen|twenty|thirty|forty|fifty)\b)\s*([a-z]+)",
        )?,
        colon: re(r"(\d{1,3}):(\d{2})(?::(\d{2}))?")?,
        number: re(r"\d+(?:\.\d+)?")?,
        back: re(r"\b(back|backwards?|rewind)\b")?,
        ahead: re(r"\b(forward|ahead|skip|advance)\b")?,
        start: re(r"\b(start|beginning)\b")?,
        video_id: re(r"(?:[?&]v=|youtu\.be/|/shorts/|/embed/|/v/)([A-Za-z0-9_-]{11})")?,
        hit: re(r#""videoId":"([A-Za-z0-9_-]{11})""#)?,
    })
});

fn amount(word: &str) -> f64 {
    match word {
        "a" | "an" | "one" => 1.0,
        "two" => 2.0,
        "three" => 3.0,
        "four" => 4.0,
        "five" => 5.0,
        "ten" => 10.0,
        "fifteen" => 15.0,
        "twenty" => 20.0,
        "thirty" => 30.0,
        "forty" => 40.0,
        "fifty" => 50.0,
        digits => digits.parse().unwrap_or(0.0),
    }
}
fn unit(word: &str) -> Option<f64> {
    match word {
        "h" | "hr" | "hrs" | "hour" | "hours" => Some(3600.0),
        "m" | "min" | "mins" | "minute" | "minutes" => Some(60.0),
        "s" | "sec" | "secs" | "second" | "seconds" => Some(1.0),
        _ => None,
    }
}
/// The sum of "2 minutes 35 seconds"; None without any such part.
fn parts(re: &Regex, t: &str) -> Option<f64> {
    let (mut at, mut sum) = (0, None);
    while let Some(c) = re.captures_at(t, at) {
        let (Some(n), Some(u)) = (c.get(1), c.get(2)) else { break };
        if let Some(secs) = unit(u.as_str()) {
            sum = Some(sum.unwrap_or(0.0) + amount(n.as_str()) * secs);
            at = u.end();
        } else {
            at = n.end(); // "a ten minute": the word after "a" is itself a number
        }
    }
    sum
}

/// (seconds, relative) from "2:35", "1:02:03", "70", "2 minutes 35 seconds", "1h2m", "the start",
/// "forward 30 seconds", "back a minute", "-15". None when there is no time.
// shortcut: spelled-out clock times ("two thirty five") are not read; the model sends digits.
fn parse_time(text: &str) -> Option<(f64, bool)> {
    let re = RE.as_ref()?;
    let t = text.trim().to_lowercase();
    if t.is_empty() {
        return None;
    }
    let back = t.starts_with('-') || re.back.is_match(&t);
    let relative = back || t.starts_with('+') || re.ahead.is_match(&t);
    let secs = if let Some(c) = re.colon.captures(&t) {
        let n = |i: usize| c.get(i).map(|m| amount(m.as_str()));
        let (a, b) = (n(1)?, n(2)?);
        n(3).map_or(a * 60.0 + b, |s| a * 3600.0 + b * 60.0 + s)
    } else if let Some(sum) = parts(&re.part, &t) {
        sum
    } else if let Some(n) = re.number.find(&t) {
        amount(n.as_str())
    } else if re.start.is_match(&t) {
        return Some((0.0, false));
    } else if relative {
        DEFAULT_SKIP_S
    } else {
        return None;
    };
    Some((if back { -secs } else { secs }, relative))
}

// ---- hud_video ----
const HUD_ACTIONS: [&str; 14] = [
    "play",
    "pause",
    "resume",
    "replay",
    "seek",
    "query_time",
    "stop",
    "mute",
    "unmute",
    "louder",
    "quieter",
    "toggle",
    "seek_rel",
    "fullscreen",
];

fn hud_video(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let video = ctx.services.video.need()?;
    let mut action = args.choice("action", &HUD_ACTIONS, "")?;
    let (target, stamp) = (args.str("target"), args.str("timestamp"));
    if action == "play" && !target.is_empty() {
        let start = parse_time(&stamp).filter(|(_, relative)| !relative).map_or(0.0, |(s, _)| s);
        return video.play(&target, start, &ctx.cancel);
    }
    if action == "play" {
        // "play" with nothing new to play means the loaded video
        action = if stamp.is_empty() { "resume" } else { "seek" }.into();
    }
    if action == "seek" || action == "seek_rel" {
        let Some((secs, relative)) = parse_time(if stamp.is_empty() { &target } else { &stamp }) else {
            bail!("What time should I jump to? Say it like 2:35.");
        };
        let relative = relative || action == "seek_rel";
        return video.command(if relative { "seek_rel" } else { "seek" }, secs);
    }
    video.command(&action, 0.0)
}

// ---- youtube_video ----
const BROWSER_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like \
                          Gecko) Chrome/120.0.0.0 Safari/537.36";
const VIDEOS_ONLY: &str = "EgIQAQ==";
const TRANSCRIPT_CAP: usize = 80_000;
const SUMMARY_PROMPT: &str = "Summarise this video transcript in the language of the transcript: one sentence of \
                              overview, then three to five key points as plain sentences. No markdown, no lists, \
                              under 120 words.\n\nTRANSCRIPT:\n";

fn watch(id: &str) -> String {
    format!("https://www.youtube.com/watch?v={id}")
}
fn plus(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes()).collect()
}

/// Id of the first search hit that is not a Short.
fn first_result(core: &Core, query: &str) -> Res<Option<String>> {
    let page = core.net.text(
        &Req::get("https://www.youtube.com/results")
            .query("search_query", query)
            .query("sp", VIDEOS_ONLY)
            .header("User-Agent", BROWSER_UA)
            .header("Accept-Language", "en"),
    )?;
    let Some(re) = RE.as_ref() else { return Ok(None) };
    let mut ids = re.hit.captures_iter(&page).filter_map(|c| c.get(1)).map(|m| m.as_str());
    Ok(ids.find(|id| !page.contains(&format!("/shorts/{id}"))).map(str::to_owned))
}

fn find_video(core: &Core, url: &str, query: &str) -> Res<String> {
    let linked = RE.as_ref().and_then(|re| re.video_id.captures(url)).and_then(|c| c.get(1));
    let found = match linked {
        Some(id) => Some(id.as_str().to_owned()),
        None if query.is_empty() => None,
        None => first_result(core, query)?,
    };
    match found {
        Some(id) => Ok(id),
        None => bail!("Which video? Give me a YouTube link or a title."),
    }
}

fn youtube_video(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let action = args.choice("action", &["play", "summarize", "get_info", "trending"], "play")?;
    let (mut url, mut query) = (args.str("url"), args.str("query"));
    let lower = url.to_lowercase();
    if !url.is_empty() && !lower.starts_with("http://") && !lower.starts_with("https://") {
        let words = std::mem::take(&mut url);
        if query.is_empty() {
            query = words;
        }
    }
    match action.as_str() {
        "trending" => {
            Ok("YouTube has retired its trending page, so I cannot read it. I can search instead.".into())
        }
        "play" => play_in_browser(ctx, &url, &query),
        "get_info" => {
            let id = find_video(&ctx.core, &url, &query)?;
            let info = ctx.core.net.json(
                &Req::get("https://www.youtube.com/oembed").query("url", watch(&id)).query("format", "json"),
            )?;
            let text = |key: &str, default: &str| info[key].as_str().unwrap_or(default).to_owned();
            Ok(format!("{}, by {}.", text("title", "Untitled"), text("author_name", "its channel")))
        }
        _ => {
            let id = find_video(&ctx.core, &url, &query)?;
            summarize(ctx, &id, args.bool("save", false))
        }
    }
}

fn play_in_browser(ctx: &ToolCtx, url: &str, query: &str) -> Res<String> {
    if !url.is_empty() {
        ctx.platform.open_url(url, "")?;
        return Ok("Opening that video in the browser.".into());
    }
    if query.is_empty() {
        bail!("What should I play on YouTube?");
    }
    if let Ok(Some(id)) = first_result(&ctx.core, query) {
        ctx.platform.open_url(&watch(&id), "")?;
        return Ok(format!("Opening the first YouTube result for {query} in the browser."));
    }
    let page = format!("https://www.youtube.com/results?search_query={}", plus(query));
    ctx.platform.open_url(&page, "")?;
    Ok(format!("I opened the YouTube search for {query}. Pick a video there."))
}

fn summarize(ctx: &ToolCtx, id: &str, save: bool) -> Res<String> {
    let text = transcript::read(&ctx.core, &watch(id))?;
    if text.is_empty() {
        bail!("That video has no transcript I can read.");
    }
    let mut prompt = SUMMARY_PROMPT.to_owned();
    prompt.extend(text.chars().take(TRANSCRIPT_CAP));
    let llm = ctx.services.llm.need()?;
    let reply = llm.text(&Ask::smart(prompt).timeout(60.0)).unwrap_or_default();
    let summary = reply.trim();
    if summary.is_empty() {
        return Err(llm_failed(&*llm, "I could not summarise that video right now."));
    }
    ctx.show("Video summary", summary);
    if !save {
        return Ok(summary.into());
    }
    let name = format!("youtube_summary_{}.txt", ctx.core.clock.now().format("%Y%m%d_%H%M%S"));
    let path = ctx.core.guard.check_write(&format!("desktop/{name}"))?;
    atomic_write(&path, format!("{summary}\n").as_bytes())?;
    Ok(format!("{summary} Saved on the desktop as {name}."))
}

// ---- netflix_pilot, streaming_pilot ----
/// (name, home page, search address)
fn site(provider: &str) -> (&'static str, &'static str, &'static str) {
    match provider {
        "crunchyroll" => {
            ("Crunchyroll", "https://www.crunchyroll.com", "https://www.crunchyroll.com/search?q=")
        }
        _ => ("Netflix", "https://www.netflix.com", "https://www.netflix.com/search?q="),
    }
}

fn pilot_action(args: &Args, allowed: &[&str]) -> Res<String> {
    let raw = args.str("action").to_lowercase().replace([' ', '-'], "_");
    let action = match raw.as_str() {
        "launch" | "start" => "open",
        "find" => "search",
        "stream" | "watch" => "play",
        "genre" | "category" => "browse",
        "profile" | "choose_profile" => "select_profile",
        "forget_browser" => "forget_surface",
        other => other,
    };
    if !allowed.contains(&action) {
        bail!("Unknown action '{raw}'. Use one of: {}.", allowed.join(", "));
    }
    Ok(action.into())
}

/// The Netflix page of a spoken genre name.
fn genre_url(genre: &str) -> Option<String> {
    let id = match genre.to_lowercase().trim().replace("science fiction", "sci-fi").as_str() {
        "action" => 1365,
        "anime" => 7424,
        "comedy" | "comedies" => 6548,
        "documentary" | "documentaries" => 6839,
        "drama" | "dramas" => 5763,
        "horror" => 8711,
        "sci-fi" | "sci fi" | "scifi" => 1492,
        "thriller" => 8933,
        _ => return None,
    };
    Some(format!("https://www.netflix.com/browse/genre/{id}"))
}

/// Everything a streaming site allows without touching its page: open the right address.
fn pilot(ctx: &ToolCtx, provider: &str, action: &str, text: &str, browser: &str) -> Res<String> {
    let (name, home, search) = site(provider);
    Ok(match action {
        "open" => {
            ctx.platform.open_url(home, browser)?;
            format!("Opened {name} in the browser.")
        }
        "search" | "play" | "browse" => {
            if text.is_empty() {
                bail!("What should I look for on {name}?");
            }
            ctx.platform.open_url(&format!("{search}{}", plus(text)), browser)?;
            if action == "play" {
                format!(
                    "I opened the {name} search for {text}. I cannot start a title myself, so choose it there."
                )
            } else {
                format!("Opened the {name} search for {text}.")
            }
        }
        "select_profile" => format!("I cannot choose a {name} profile. Pick it on screen."),
        "forget_surface" => {
            format!("No browser choice is saved for {name}. Name the browser when you ask.")
        }
        _ => format!("I cannot control playback on {name}. Use the player's own controls."),
    })
}

fn either(a: String, b: String) -> String {
    if a.is_empty() { b } else { a }
}

fn netflix_pilot(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let action = pilot_action(args, &["open", "search", "play", "browse", "select_profile"])?;
    let (query, title, genre) = (args.str("query"), args.str("title"), args.str("genre"));
    if action == "browse" {
        let wanted = either(query.clone(), either(genre.clone(), title.clone()));
        if let Some(url) = genre_url(&wanted) {
            ctx.platform.open_url(&url, "")?;
            return Ok(format!("Opened the {wanted} titles on Netflix."));
        }
    }
    let text = if action == "play" { either(title, query) } else { either(query, title) };
    pilot(ctx, "netflix", &action, &either(text, genre), "")
}

fn streaming_pilot(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let provider = args.choice("provider", &["netflix", "crunchyroll"], "")?;
    let allowed = [
        "open",
        "search",
        "play",
        "select_profile",
        "forget_surface",
        "pause",
        "resume",
        "stop",
        "next_episode",
        "skip_intro",
    ];
    let action = pilot_action(args, &allowed)?;
    let mut browser = args.str("surface");
    if ["app", "native", "default", "browser"].contains(&browser.to_lowercase().as_str()) {
        browser.clear();
    }
    let mut text = either(args.str("title"), args.str("query"));
    let pref = args.str("audio_pref").to_lowercase();
    if !text.is_empty() && matches!(pref.as_str(), "sub" | "dub") {
        text = format!("{text} {pref}");
    }
    pilot(ctx, &provider, &action, &text, &browser)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::bus::{Event, EventKind, Playback};
    use alfred_core::services::{Video, VideoStatus};
    use alfred_core::testkit::TestBed;
    use alfred_core::tool::Cancel;
    use alfred_core::{AlfredError, json};
    use parking_lot::Mutex;
    use std::sync::Arc;

    const PAGE: &str = r#""videoId":"SHORTxxxxx1" "url":"/shorts/SHORTxxxxx1" "videoId":"abcdefghijk" "videoId":"abcdefghijk" "videoId":"zzzzzzzzzzz""#;
    const LINK: &str = "https://youtu.be/abcdefghijk";

    #[derive(Default)]
    struct FakeVideo(Mutex<Vec<(String, f64)>>);
    impl Video for FakeVideo {
        fn play(&self, target: &str, start_s: f64, _: &Cancel) -> Res<String> {
            self.0.lock().push((format!("play {target}"), start_s));
            Ok(format!("Starting {target}."))
        }
        fn command(&self, action: &str, value: f64) -> Res<String> {
            self.0.lock().push((action.into(), value));
            Ok(format!("{action} ok."))
        }
        fn status(&self) -> VideoStatus {
            VideoStatus {
                state: Playback::Stopped,
                title: String::new(),
                position_s: 0.0,
                duration_s: 0.0,
                volume: 0,
            }
        }
    }
    fn captions(bed: &TestBed, words: &str) {
        let info = json!({"subtitles": {"en": [{"ext": "json3", "url": "https://captions.test/1"}]}});
        bed.proc.on(&["yt-dlp"], &info.to_string());
        bed.net.on_json("captions.test", json!({"events": [{"segs": [{"utf8": words}]}]}));
    }
    fn no_browser(bed: &TestBed) {
        *bed.platform.fail.lock() = Some(AlfredError::user("I could not open the browser."));
    }

    #[test]
    fn time_phrases() {
        for (text, want) in [
            ("2:35", Some((155.0, false))),
            ("1:02:03", Some((3723.0, false))),
            ("70", Some((70.0, false))),
            ("at 2 minutes 35 seconds", Some((155.0, false))),
            ("1h2m3s", Some((3723.0, false))),
            ("90 seconds", Some((90.0, false))),
            ("the start", Some((0.0, false))),
            ("back to the beginning", Some((0.0, false))),
            ("forward 30 seconds", Some((30.0, true))),
            ("back a minute", Some((-60.0, true))),
            ("back a ten minutes", Some((-600.0, true))),
            ("rewind", Some((-10.0, true))),
            ("skip ahead", Some((10.0, true))),
            ("-15", Some((-15.0, true))),
            ("+20", Some((20.0, true))),
            ("", None),
            ("the good part", None),
        ] {
            assert_eq!(parse_time(text), want, "{text}");
        }
    }

    #[test]
    fn hud_video_routes_to_the_service() {
        if !cfg!(target_os = "macos") {
            return; // the registry refuses it
        }
        let bed = TestBed::with(register);
        let call = |args| bed.call("hud_video", args);
        assert_eq!(call(json!({"action": "pause"})), "Video is not available right now.");
        let v = Arc::new(FakeVideo::default());
        bed.services.video.set(v.clone());
        let args =
            json!({"action": "play", "target": "dune trailer", "timestamp": "2:35", "locus_confirmed": true});
        assert_eq!(call(args), "Starting dune trailer.");
        call(json!({"action": "play", "target": "top 10 goals"}));
        call(json!({"action": "play"}));
        call(json!({"action": "play", "timestamp": "1:00"}));
        call(json!({"action": "seek", "timestamp": "forward 30 seconds"}));
        call(json!({"action": "seek", "target": "jump to 70"}));
        call(json!({"action": "seek_rel", "timestamp": "15"}));
        call(json!({"action": "Query Time"}));
        let want = [
            ("play dune trailer", 155.0),
            ("play top 10 goals", 0.0),
            ("resume", 0.0),
            ("seek", 60.0),
            ("seek_rel", 30.0),
            ("seek", 70.0),
            ("seek_rel", 15.0),
            ("query_time", 0.0),
        ];
        assert_eq!(*v.0.lock(), want.map(|(a, n)| (a.to_owned(), n)));
        assert_eq!(call(json!({"action": "seek"})), "What time should I jump to? Say it like 2:35.");
        assert!(call(json!({"action": "explode"})).contains("Unknown action"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn hud_video_resolver_failure_is_spoken() {
        let bed = TestBed::with(register);
        bed.services.video.set(Arc::new(crate::video::VideoService::new(bed.core.clone())));
        bed.proc.on_result(&["yt-dlp"], 1, "", "ERROR: [generic] x: Unsupported URL");
        assert_eq!(
            bed.call("hud_video", json!({"action": "play", "target": "https://example.com/x"})),
            "I could not load that video: Unsupported URL."
        );
    }

    #[test]
    fn youtube_play_opens_the_first_hit_that_is_not_a_short() {
        let bed = TestBed::with(register);
        bed.net.on_text("youtube.com/results", PAGE);
        assert_eq!(
            bed.call("youtube_video", json!({"query": "lofi beats"})),
            "Opening the first YouTube result for lofi beats in the browser."
        );
        assert_eq!(bed.platform.called(), ["open_url https://www.youtube.com/watch?v=abcdefghijk"]);
        let query = bed.net.sent.lock()[0].query.clone();
        assert_eq!(
            query,
            [("search_query", "lofi beats"), ("sp", "EgIQAQ==")].map(|(k, v)| (k.into(), v.into()))
        );
    }

    #[test]
    fn youtube_play_falls_back_to_the_search_page() {
        let bed = TestBed::with(register);
        let call = |args| bed.call("youtube_video", args);
        bed.net.on_error("youtube.com/results", "I could not reach www.youtube.com.");
        assert_eq!(
            call(json!({"action": "play", "query": "a & b"})),
            "I opened the YouTube search for a & b. Pick a video there."
        );
        assert_eq!(bed.platform.called(), ["open_url https://www.youtube.com/results?search_query=a+%26+b"]);
        assert_eq!(call(json!({"action": "play"})), "What should I play on YouTube?");
        assert_eq!(call(json!({"url": LINK})), "Opening that video in the browser.");
        no_browser(&bed);
        assert_eq!(call(json!({"url": LINK})), "I could not open the browser.");
    }

    #[test]
    fn youtube_summarize_caps_the_transcript() {
        let bed = TestBed::with(register);
        captions(&bed, &"word ".repeat(50_000));
        bed.llm.reply("It is about words.");
        let args = json!({"action": "summarize", "url": "https://www.youtube.com/watch?v=abcdefghijk"});
        assert_eq!(bed.call("youtube_video", args), "It is about words.");
        assert_eq!(
            bed.proc.argvs()[0].last().map(String::as_str),
            Some("https://www.youtube.com/watch?v=abcdefghijk")
        );
        assert_eq!(bed.llm.asked.lock()[0].len(), SUMMARY_PROMPT.len() + 80_000);
        let shown = Event::ShowContent { title: "Video summary".into(), text: "It is about words.".into() };
        assert_eq!(bed.seen(EventKind::ShowContent), [shown]);
    }

    #[test]
    fn youtube_summarize_by_query_saves_and_fails_in_sentences() {
        let bed = TestBed::with(register);
        let call = |args| bed.call("youtube_video", args);
        bed.net.on_text("youtube.com/results", PAGE);
        captions(&bed, "hello there");
        bed.llm.reply("A greeting.");
        let name = "youtube_summary_20260310_090000.txt";
        assert_eq!(
            call(json!({"action": "summarize", "query": "greeting", "save": true})),
            format!("A greeting. Saved on the desktop as {name}.")
        );
        let saved = std::fs::read_to_string(bed.dir.join("home/Desktop").join(name)).unwrap();
        assert_eq!(saved, "A greeting.\n");
        let again = json!({"action": "summarize", "url": LINK});
        assert_eq!(call(again.clone()), "I could not summarise that video right now.");
        assert_eq!(call(json!({"action": "summarize"})), "Which video? Give me a YouTube link or a title.");
        captions(&bed, " ");
        assert_eq!(call(again), "That video has no transcript I can read.");
    }

    #[test]
    fn youtube_info_and_trending() {
        let bed = TestBed::with(register);
        let info = json!({"action": "get_info", "url": LINK});
        bed.net.on_json("youtube.com/oembed", json!({"title": "Dune", "author_name": "WB"}));
        assert_eq!(bed.call("youtube_video", info.clone()), "Dune, by WB.");
        assert_eq!(bed.net.sent.lock()[0].query[0].1, "https://www.youtube.com/watch?v=abcdefghijk");
        assert!(bed.call("youtube_video", json!({"action": "trending", "region": "US"})).contains("retired"));
        bed.net.on_bytes("youtube.com/oembed", 404, b"");
        assert!(bed.call("youtube_video", info).contains("youtube.com"));
    }

    #[test]
    fn netflix_addresses() {
        let bed = TestBed::with(register);
        let call = |args| bed.call("netflix_pilot", args);
        assert_eq!(call(json!({"action": "open"})), "Opened Netflix in the browser.");
        assert_eq!(
            call(json!({"action": "find", "query": "the crown"})),
            "Opened the Netflix search for the crown."
        );
        let play = call(json!({"action": "play", "title": "Inception", "query": "ignored"}));
        assert!(play.contains("cannot start a title"));
        assert_eq!(
            call(json!({"action": "browse", "query": "Sci Fi"})),
            "Opened the Sci Fi titles on Netflix."
        );
        call(json!({"action": "browse", "query": "westerns"}));
        assert_eq!(
            bed.platform.called(),
            [
                "open_url https://www.netflix.com",
                "open_url https://www.netflix.com/search?q=the+crown",
                "open_url https://www.netflix.com/search?q=Inception",
                "open_url https://www.netflix.com/browse/genre/1492",
                "open_url https://www.netflix.com/search?q=westerns",
            ]
        );
        assert!(genre_url("Horror").unwrap().ends_with("/8711") && genre_url("polka").is_none());
    }

    #[test]
    fn netflix_refusals_open_nothing() {
        let bed = TestBed::with(register);
        let call = |args| bed.call("netflix_pilot", args);
        assert_eq!(
            call(json!({"action": "select_profile", "profile": "Kids"})),
            "I cannot choose a Netflix profile. Pick it on screen."
        );
        assert_eq!(call(json!({"action": "search"})), "What should I look for on Netflix?");
        assert!(call(json!({"action": "dance"})).contains("Unknown action 'dance'"));
        assert!(bed.platform.called().is_empty());
        no_browser(&bed);
        assert_eq!(call(json!({"action": "open"})), "I could not open the browser.");
    }

    #[test]
    fn streaming_pilot_addresses_and_honest_transport() {
        let bed = TestBed::with(register);
        let call = |provider: &str, action: &str| {
            bed.call("streaming_pilot", json!({"provider": provider, "action": action, "surface": "app"}))
        };
        let search = json!({"provider": "Crunchyroll", "action": "search", "query": "one piece",
                            "surface": "chrome", "audio_pref": "dub"});
        assert_eq!(bed.call("streaming_pilot", search), "Opened the Crunchyroll search for one piece dub.");
        assert_eq!(call("netflix", "open"), "Opened Netflix in the browser.");
        let opened = [
            "open_url https://www.crunchyroll.com/search?q=one+piece+dub chrome",
            "open_url https://www.netflix.com",
        ];
        assert_eq!(bed.platform.called(), opened);
        for action in ["pause", "resume", "stop", "next_episode", "skip_intro"] {
            assert_eq!(
                call("netflix", action),
                "I cannot control playback on Netflix. Use the player's own controls."
            );
        }
        assert!(call("crunchyroll", "select_profile").contains("profile"));
        assert!(call("netflix", "forget_browser").contains("No browser choice"));
        assert!(call("hulu", "open").contains("Unknown provider"));
        assert_eq!(bed.platform.called(), opened);
    }
}
