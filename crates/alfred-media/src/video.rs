//! The Video service and yt-dlp.
use std::path::Path;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

use alfred_core::bus::{Event, EventKind, Playback, Subscription, VideoCmd};
use alfred_core::proc::Cmd;
use alfred_core::services::{Video, VideoStatus};
use alfred_core::store::JsonExt;
use alfred_core::tool::Cancel;
use alfred_core::{Core, Res, Value, bail, user};
use parking_lot::Mutex;
use regex::Regex;

/// AVPlayer takes one address: a muxed HLS playlist, a muxed mp4, or (last) an HLS master that
/// joins its own picture and sound. "?" lets a site through that does not name its codecs.
const FORMAT: &str = "best[protocol^=m3u8][vcodec^=?avc1][acodec^=?mp4a][height<=?1080]/\
                      best[ext=mp4][protocol~='^https?$'][vcodec^=?avc1][acodec^=?mp4a]/\
                      bestvideo[protocol^=m3u8]+bestaudio[protocol^=m3u8]";
const RESOLVE_S: f64 = 45.0;
const DEFAULT_VOLUME: u8 = 75;
const VOLUME_STEP: f64 = 10.0;
pub(crate) const NO_YTDLP: &str = "The video resolver yt-dlp is not installed.";
const NO_STREAM: &str = "I could not find a playable stream for that video.";

/// 75 -> "1:15", 3723 -> "1:02:03".
pub(crate) fn clock_text(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// The user's own yt-dlp settings must not change what comes back, a playlist address means its
/// first video (all of them would outlast the limit), and YouTube needs a JavaScript runtime.
const OPTIONS: [&str; 10] = [
    "-J",
    "--ignore-config",
    "--no-playlist",
    "--playlist-items",
    "1",
    "--no-warnings",
    "--socket-timeout",
    "15",
    "--js-runtimes", // besides deno, which is always on
    "node",
];

/// yt-dlp's JSON for one address. Blocks. Err holds a whole sentence.
pub(crate) fn ytdlp(core: &Core, options: &[&str], address: &str) -> Res<Value> {
    let program = core.proc.which("yt-dlp").ok_or_else(|| user!("{NO_YTDLP}"))?;
    let argv = [program.as_str()].into_iter().chain(OPTIONS).chain(options.iter().copied());
    let argv = argv.chain(["--", address]);
    let done = core.proc.run(&Cmd::new(argv).timeout(RESOLVE_S));
    match done.code {
        0 => serde_json::from_slice(&done.out)
            .map_err(|_| user!("I could not load that video: the resolver's answer was unreadable.")),
        124 => bail!("I could not load that video: it took too long."),
        127 => bail!("{NO_YTDLP}"),
        _ if done.err.contains("Requested format is not available") => bail!("{NO_STREAM}"),
        _ => bail!("I could not load that video: {}.", reason(&done.err)),
    }
}

fn reason(err: &str) -> String {
    static PREFIX: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"^(ERROR:\s*)?(\[[^\]]+\]\s*\S+:\s*)?").ok());
    let lines: Vec<&str> = err.trim().lines().collect();
    let line = lines.iter().rev().find(|l| l.starts_with("ERROR")).or(lines.last()).copied().unwrap_or("");
    let text = PREFIX.as_ref().map_or(line.into(), |re| re.replace(line, ""));
    let text: String = text.trim().chars().take(160).collect();
    match text.trim_end_matches('.') {
        "" => "unknown error".into(),
        t => t.into(),
    }
}

type Headers = Vec<(String, String)>;

fn playable(format: &Value) -> bool {
    !format.s("url").is_empty()
        && !format.s("protocol").contains("dash") // its address is a list of pieces
        && format.s("vcodec").starts_with("avc1")
        && format.s("acodec").starts_with("mp4a")
}

fn stream(info: &Value) -> Res<(String, Headers)> {
    let nothing: &[Value] = &[];
    let all = |key: &str| info[key].as_array().map_or(nothing, Vec::as_slice);
    let split = all("requested_formats").first();
    let (url, source) = if !info.s("url").is_empty() {
        (info.s("url"), info)
    } else if let Some(f) = all("formats").iter().rev().find(|f| playable(f)) {
        (f.s("url"), f)
    } else if let Some(f) = split.filter(|f| !f.s("manifest_url").is_empty()) {
        (f.s("manifest_url"), f)
    } else {
        bail!("{NO_STREAM}");
    };
    let mut headers: Headers = source["http_headers"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
        .collect();
    headers.sort();
    Ok((url.to_owned(), headers))
}

struct Seen {
    state: Playback,
    title: String,
    position_s: f64,
    duration_s: f64,
    at: f64,
}

/// play() blocks on the tool thread; the surface does the playing.
pub(crate) struct VideoService {
    core: Arc<Core>,
    newest: AtomicU64,
    volume: AtomicU8,
    seen: Arc<Mutex<Seen>>,
    _sub: Subscription,
}

impl VideoService {
    pub(crate) fn new(core: Arc<Core>) -> Self {
        let nothing = Seen {
            state: Playback::Stopped,
            title: String::new(),
            position_s: 0.0,
            duration_s: 0.0,
            at: 0.0,
        };
        let seen = Arc::new(Mutex::new(nothing));
        let (log, clock) = (seen.clone(), core.clock.clone());
        let sub = core.bus.subscribe(
            &[EventKind::VideoState],
            Arc::new(move |e| {
                if let Event::VideoState { state, title, position_s, duration_s } = e {
                    *log.lock() = Seen {
                        state: *state,
                        title: title.clone(),
                        position_s: *position_s,
                        duration_s: *duration_s,
                        at: clock.mono(),
                    };
                }
            }),
        );
        Self { core, newest: AtomicU64::new(0), volume: AtomicU8::new(DEFAULT_VOLUME), seen, _sub: sub }
    }

    fn resolve(&self, target: &str) -> Res<(String, String, Headers)> {
        let remote = target.contains("://");
        if !remote && (target.starts_with('~') || Path::new(target).is_absolute()) {
            let path = self.core.guard.resolve(target);
            if path.is_file() {
                let path = self.core.guard.check_read(target)?;
                let url =
                    url::Url::from_file_path(&path).map_err(|()| user!("I could not open that file."))?;
                let title = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                return Ok((url.into(), title, vec![]));
            }
        }
        // The prefix is written out: "dune: part two" would otherwise be read as an address.
        // shortcut: the first hit may be a Short; filter by duration if that annoys.
        let address = if remote { target.to_owned() } else { format!("ytsearch1:{target}") };
        let mut info = ytdlp(&self.core, &["-f", FORMAT], &address)?;
        if let Some(entries) = info.get_mut("entries") {
            info = entries.arr().iter_mut().find(|e| e.is_object()).map(Value::take).unwrap_or_default();
        }
        if info.as_object().is_none_or(|i| i.is_empty()) {
            bail!("I found no video for {target}.");
        }
        let (url, headers) = stream(&info)?;
        let title = if info.s("title").is_empty() { target } else { info.s("title") };
        Ok((url, title.to_owned(), headers))
    }

    fn send(&self, cmd: VideoCmd) {
        self.core.bus.publish(Event::VideoCommand { cmd });
    }
}

impl Video for VideoService {
    fn play(&self, target: &str, start_s: f64, cancel: &Cancel) -> Res<String> {
        let target = target.trim();
        if target.is_empty() {
            bail!("What should I play?");
        }
        if !self.core.bus.has_subscribers(EventKind::VideoRequested) {
            bail!("The video player is not available right now.");
        }
        let mine = self.newest.fetch_add(1, Ordering::SeqCst) + 1;
        let (url, title, headers) = self.resolve(target)?;
        if cancel.is_set() {
            return Ok(format!("{title} was cancelled."));
        }
        if mine != self.newest.load(Ordering::SeqCst) {
            return Ok(format!("A newer video request replaced {title}."));
        }
        let said = format!("Starting {title}.");
        self.core.bus.publish(Event::VideoRequested { url, title, start_s: start_s.max(0.0), headers });
        Ok(said)
    }

    fn command(&self, action: &str, value: f64) -> Res<String> {
        let mut action = action.trim().to_lowercase();
        // Even with nothing loaded: a play that is still resolving must not start.
        if action == "stop" {
            self.newest.fetch_add(1, Ordering::SeqCst);
        }
        let now = self.status();
        // After the end the player stays loaded (title kept); after a close the title is empty.
        if now.state == Playback::Error || (now.state == Playback::Stopped && now.title.is_empty()) {
            return Ok("No video is loaded.".into());
        }
        if action == "toggle" {
            action = if now.state == Playback::Playing { "pause" } else { "resume" }.into();
        }
        let volume = self.volume.load(Ordering::Relaxed);
        Ok(match action.as_str() {
            "query_time" => {
                let (at, total) = (now.position_s, now.duration_s);
                if total <= 0.0 {
                    return Ok(format!("At {}.", clock_text(at)));
                }
                let left = clock_text(total - at);
                format!("At {} of {}, {left} left.", clock_text(at), clock_text(total))
            }
            "pause" => {
                self.send(VideoCmd::Pause);
                "Pausing the video.".into()
            }
            "resume" => {
                self.send(VideoCmd::Resume);
                "Resuming the video.".into()
            }
            "stop" => {
                self.send(VideoCmd::Stop);
                "Closing the video.".into()
            }
            "fullscreen" => {
                self.send(VideoCmd::Fullscreen);
                "Switching full screen.".into()
            }
            "replay" => {
                self.send(VideoCmd::Seek(0.0));
                self.send(VideoCmd::Resume);
                "Restarting the video.".into()
            }
            "seek" => {
                self.send(VideoCmd::Seek(value.max(0.0)));
                format!("Jumping to {}.", clock_text(value))
            }
            "seek_rel" => {
                self.send(VideoCmd::SeekRel(value));
                let way = if value < 0.0 { "back" } else { "ahead" };
                format!("Skipping {way} {}.", clock_text(value.abs()))
            }
            "mute" => {
                self.send(VideoCmd::Volume(0));
                "Video muted.".into()
            }
            "volume" | "louder" | "quieter" | "unmute" => {
                let wanted = match action.as_str() {
                    "louder" => f64::from(volume) + VOLUME_STEP,
                    "quieter" => f64::from(volume) - VOLUME_STEP,
                    "unmute" => f64::from(volume),
                    _ => value,
                };
                let wanted = wanted.clamp(0.0, 100.0) as u8;
                self.volume.store(wanted, Ordering::Relaxed);
                self.send(VideoCmd::Volume(wanted));
                format!("Video volume {wanted} percent.")
            }
            _ => bail!("I do not know the video command '{action}'."),
        })
    }

    fn status(&self) -> VideoStatus {
        let now = self.core.clock.mono();
        let seen = self.seen.lock();
        let mut position = seen.position_s;
        if seen.state == Playback::Playing {
            // The surface reports changes only; the clock fills the gap.
            position += now - seen.at;
            if seen.duration_s > 0.0 {
                position = position.min(seen.duration_s);
            }
        }
        VideoStatus {
            state: seen.state,
            title: seen.title.clone(),
            position_s: position.max(0.0),
            duration_s: seen.duration_s,
            volume: self.volume.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::boot::Core;
    use alfred_core::json;
    use alfred_core::proc::{Proc, ProcResult};
    use alfred_core::testkit::TestBed;
    use std::sync::{OnceLock, Weak};

    fn info() -> Value {
        json!({"title": "Keynote", "url": "https://cdn.example/k.mp4", "http_headers": {"Referer": "r", "Accept": "*"}})
    }
    fn make(answer: &Value) -> (TestBed, VideoService) {
        let bed = TestBed::new();
        bed.proc.on(&["yt-dlp"], &answer.to_string());
        let svc = VideoService::new(bed.core.clone());
        (bed, svc)
    }
    fn say(r: Res<String>) -> String {
        r.unwrap_err().say
    }
    /// The bed's core with other parts, for what the fakes cannot do.
    fn core_with(bed: &TestBed, proc: Arc<dyn Proc>, bus: alfred_core::Bus) -> Arc<Core> {
        let c = &bed.core;
        Arc::new(Core {
            paths: c.paths.clone(),
            config: c.config.clone(),
            store: c.store.clone(),
            bus,
            net: c.net.clone(),
            proc,
            clock: c.clock.clone(),
            timers: c.timers.clone(),
            workers: c.workers.clone(),
            cache: alfred_core::cache::Cache::new(c.clock.clone()),
            meter: c.meter.clone(),
            guard: alfred_core::guard::Guard::new(c.paths.clone()),
            tunables: Default::default(),
            ask_box: Default::default(),
        })
    }

    #[test]
    fn play_says_starting_and_publishes_the_stream() {
        let (bed, svc) = make(&json!({"entries": [null, info()]}));
        assert_eq!(svc.play("dune: part two", 30.0, &Cancel::default()).unwrap(), "Starting Keynote.");
        let want = Event::VideoRequested {
            url: "https://cdn.example/k.mp4".into(),
            title: "Keynote".into(),
            start_s: 30.0,
            headers: vec![("Accept".into(), "*".into()), ("Referer".into(), "r".into())],
        };
        assert_eq!(bed.seen(EventKind::VideoRequested), [want]);
        let cmd = bed.proc.ran.lock()[0].clone();
        assert_eq!(cmd.timeout_s, 45.0);
        assert_eq!(cmd.argv[1..11], OPTIONS);
        assert_eq!(cmd.argv[11..], ["-f", FORMAT, "--", "ytsearch1:dune: part two"]);
        svc.play("https://example.com/v", 0.0, &Cancel::default()).unwrap();
        assert_eq!(bed.proc.argvs()[1][14], "https://example.com/v");
    }

    /// While "old" resolves, "new" is asked for and finishes.
    struct Overtaken(OnceLock<Weak<VideoService>>);
    impl Proc for Overtaken {
        fn run(&self, cmd: &Cmd) -> ProcResult {
            let name = cmd.argv.last().unwrap().trim_start_matches("ytsearch1:").to_owned();
            if name == "old" {
                let svc = self.0.get().and_then(Weak::upgrade).unwrap();
                assert_eq!(svc.play("new", 0.0, &Cancel::default()).unwrap(), "Starting new.");
            }
            let out = json!({"title": name, "url": "https://cdn.example/x"}).to_string();
            ProcResult { code: 0, out: out.into(), err: String::new() }
        }
        fn spawn(&self, _: &Cmd) -> u32 {
            0
        }
        fn which(&self, name: &str) -> Option<String> {
            Some(name.into())
        }
        fn launches(&self) -> u64 {
            0
        }
    }

    #[test]
    fn a_newer_play_drops_the_older_resolve() {
        let bed = TestBed::new();
        let proc = Arc::new(Overtaken(OnceLock::new()));
        let svc = Arc::new(VideoService::new(core_with(&bed, proc.clone(), bed.core.bus.clone())));
        proc.0.set(Arc::downgrade(&svc)).unwrap();
        assert_eq!(svc.play("old", 0.0, &Cancel::default()).unwrap(), "A newer video request replaced old.");
        let sent = bed.seen(EventKind::VideoRequested);
        assert!(matches!(&sent[..], [Event::VideoRequested { title, .. }] if title == "new"));
    }

    /// What the user does while yt-dlp is still working.
    struct Meanwhile(Box<dyn Fn() + Send + Sync>);
    impl Proc for Meanwhile {
        fn run(&self, _: &Cmd) -> ProcResult {
            (self.0)();
            ProcResult { code: 0, out: info().to_string().into(), err: String::new() }
        }
        fn spawn(&self, _: &Cmd) -> u32 {
            0
        }
        fn which(&self, name: &str) -> Option<String> {
            Some(name.into())
        }
        fn launches(&self) -> u64 {
            0
        }
    }

    #[test]
    fn stop_while_resolving_starts_nothing() {
        let bed = TestBed::new();
        let slot: Arc<OnceLock<Weak<VideoService>>> = Arc::default();
        let held = slot.clone();
        let proc = Arc::new(Meanwhile(Box::new(move || {
            let svc = held.get().and_then(Weak::upgrade).unwrap();
            assert_eq!(svc.command(" Stop ", 0.0).unwrap(), "No video is loaded.");
        })));
        let svc = Arc::new(VideoService::new(core_with(&bed, proc, bed.core.bus.clone())));
        slot.set(Arc::downgrade(&svc)).unwrap();
        svc.play("dune", 0.0, &Cancel::default()).unwrap();
        assert!(bed.seen(EventKind::VideoRequested).is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_cancelled_hud_video_call_starts_nothing() {
        let bed = TestBed::with(crate::register);
        let ctx = bed.ctx();
        let cancel = ctx.cancel.clone();
        let proc = Arc::new(Meanwhile(Box::new(move || cancel.set())));
        let svc = VideoService::new(core_with(&bed, proc, bed.core.bus.clone()));
        bed.services.video.set(Arc::new(svc));
        let args = json!({"action": "play", "target": "dune"});
        assert_eq!(bed.registry.call("hud_video", args, &ctx, 4_000).text, "Keynote was cancelled.");
        assert!(bed.seen(EventKind::VideoRequested).is_empty());
    }

    #[test]
    fn resolver_failure_is_a_sentence_and_nothing_is_published() {
        let (bed, svc) = make(&json!({"entries": []}));
        assert_eq!(say(svc.play("nothing", 0.0, &Cancel::default())), "I found no video for nothing.");
        bed.proc.on(&["yt-dlp"], "null");
        assert_eq!(say(svc.play("nothing", 0.0, &Cancel::default())), "I found no video for nothing.");
        bed.proc.on(&["yt-dlp"], "<html>");
        assert!(say(svc.play("x", 0.0, &Cancel::default())).contains("unreadable"));
        bed.proc.on_result(&["yt-dlp"], 1, "", "WARNING: x\nERROR: [youtube] abc123: Video unavailable.\n");
        assert_eq!(
            say(svc.play("gone", 0.0, &Cancel::default())),
            "I could not load that video: Video unavailable."
        );
        bed.proc.on_result(&["yt-dlp"], 1, "", "");
        assert_eq!(
            say(svc.play("gone", 0.0, &Cancel::default())),
            "I could not load that video: unknown error."
        );
        let webm = "ERROR: [youtube] abc: Requested format is not available. Use --list-formats for a list";
        bed.proc.on_result(&["yt-dlp"], 1, "", webm);
        assert_eq!(say(svc.play("webm", 0.0, &Cancel::default())), NO_STREAM);
        bed.proc.on_result(&["yt-dlp"], 124, "", "timeout");
        assert_eq!(
            say(svc.play("slow", 0.0, &Cancel::default())),
            "I could not load that video: it took too long."
        );
        bed.proc.missing.lock().push("yt-dlp".into());
        assert_eq!(say(svc.play("x", 0.0, &Cancel::default())), NO_YTDLP);
        assert!(bed.seen(EventKind::VideoRequested).is_empty());
    }

    #[test]
    fn split_streams_fall_back_to_a_muxed_format_or_the_master_playlist() {
        let picture = json!({"url": "https://v", "vcodec": "avc1.64", "acodec": "none"});
        let webm = json!({"url": "https://w", "vcodec": "vp9", "acodec": "opus"});
        let both = json!({"url": "https://both", "vcodec": "avc1", "acodec": "mp4a"});
        let url = |i: Value| stream(&i).map(|s| s.0);
        assert_eq!(url(json!({"formats": [picture, both, webm]})).unwrap(), "https://both");
        let master = json!({"url": "https://v", "manifest_url": "https://master"});
        assert_eq!(
            url(json!({"requested_formats": [master], "formats": [picture]})).unwrap(),
            "https://master"
        );
        let dash =
            json!({"url": "https://d", "protocol": "http_dash_segments", "vcodec": "avc1", "acodec": "mp4a"});
        assert!(url(json!({"formats": [dash]})).is_err());
        assert!(url(json!({"formats": [picture, webm]})).unwrap_err().say.contains("playable stream"));
    }

    #[test]
    fn no_player_and_no_target() {
        let (bed, svc) = make(&info());
        assert_eq!(say(svc.play("  ", 0.0, &Cancel::default())), "What should I play?");
        let alone = VideoService::new(core_with(&bed, bed.proc.clone(), Default::default()));
        assert_eq!(
            say(alone.play("x", 0.0, &Cancel::default())),
            "The video player is not available right now."
        );
    }

    #[test]
    fn local_file_plays_without_the_resolver() {
        let bed = TestBed::new();
        let clip = bed.dir.join("home/my clip.mp4");
        std::fs::write(&clip, b"x").unwrap();
        let svc = VideoService::new(bed.core.clone());
        assert_eq!(svc.play(clip.to_str().unwrap(), 0.0, &Cancel::default()).unwrap(), "Starting my clip.");
        let sent = bed.seen(EventKind::VideoRequested);
        assert!(matches!(&sent[..], [Event::VideoRequested { url, .. }]
            if url.starts_with("file:///") && url.ends_with("/my%20clip.mp4")));
        assert!(bed.proc.argvs().is_empty());
    }

    #[test]
    fn commands_and_status() {
        let (bed, svc) = make(&info());
        let cmd = |a: &str, v: f64| svc.command(a, v).unwrap();
        let state = |state, title: &str, at: f64, total: f64| {
            bed.core.bus.publish(Event::VideoState {
                state,
                title: title.into(),
                position_s: at,
                duration_s: total,
            })
        };
        assert_eq!(cmd("pause", 0.0), "No video is loaded.");
        assert!(bed.seen(EventKind::VideoCommand).is_empty());
        state(Playback::Playing, "Keynote", 10.0, 100.0);
        bed.time.advance(5.0);
        assert_eq!(svc.status().position_s, 15.0);
        assert_eq!(cmd("query_time", 0.0), "At 0:15 of 1:40, 1:25 left.");
        assert_eq!(cmd("pause", 0.0), "Pausing the video.");
        assert_eq!(cmd("toggle", 0.0), "Pausing the video."); // still reported as playing
        assert_eq!(cmd("seek", 155.0), "Jumping to 2:35.");
        assert_eq!(cmd("seek_rel", -30.0), "Skipping back 0:30.");
        assert_eq!(cmd("louder", 0.0), "Video volume 85 percent.");
        assert_eq!(cmd("mute", 0.0), "Video muted.");
        assert_eq!(cmd("unmute", 0.0), "Video volume 85 percent.");
        assert_eq!(cmd("replay", 0.0), "Restarting the video.");
        let sent: Vec<VideoCmd> = bed
            .seen(EventKind::VideoCommand)
            .into_iter()
            .filter_map(|e| if let Event::VideoCommand { cmd } = e { Some(cmd) } else { None })
            .collect();
        use VideoCmd::*;
        let want =
            [Pause, Pause, Seek(155.0), SeekRel(-30.0), Volume(85), Volume(0), Volume(85), Seek(0.0), Resume];
        assert_eq!(sent, want);
        state(Playback::Paused, "Keynote", 20.0, 100.0);
        bed.time.advance(60.0);
        let want = VideoStatus {
            state: Playback::Paused,
            title: "Keynote".into(),
            position_s: 20.0,
            duration_s: 100.0,
            volume: 85,
        };
        assert_eq!(svc.status(), want);
        assert_eq!(cmd("toggle", 0.0), "Resuming the video.");
        assert!(svc.command("dance", 0.0).is_err());
        state(Playback::Stopped, "", 0.0, 0.0); // the view was closed
        assert_eq!(cmd("resume", 0.0), "No video is loaded.");
        assert_eq!(clock_text(3723.0), "1:02:03");
    }
}
