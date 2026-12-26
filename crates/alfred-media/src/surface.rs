//! The native view: VideoRequested / VideoCommand / MusicCommand in, VideoState / MusicState out.
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::mpsc::Receiver;

use alfred_core::bus::{Event, EventKind, Level, Playback, Subscription, VideoCmd};
use alfred_core::proc::Cmd;
use alfred_core::ui::{HostRect, MediaSurface};
use alfred_core::{Core, Res, bail, user};

use crate::player::{Player, Players, Signal};
use crate::playlist::MusicPlayer;

const VIDEO_POLL_S: f64 = 0.25;
/// Music has no position to show; only the end of a track matters.
const MUSIC_POLL_S: f64 = 1.0;
const DEFAULT_VOLUME: u8 = 75;

pub(crate) struct Surface {
    events: Option<(Receiver<Event>, Subscription)>,
    players: Box<dyn Players>,
    video: VideoView,
    music: MusicPlayer,
}

impl Surface {
    pub(crate) fn new(core: Arc<Core>, players: Box<dyn Players>) -> Self {
        let kinds = [EventKind::VideoRequested, EventKind::VideoCommand, EventKind::MusicCommand];
        Self {
            events: Some(core.bus.channel(&kinds)),
            players,
            video: VideoView::new(core.clone()),
            music: MusicPlayer::new(core),
        }
    }
}

impl MediaSurface for Surface {
    fn attach(&mut self, native_view: *mut c_void) {
        self.players.attach(native_view);
    }
    fn tick(&mut self) -> Option<f64> {
        let (events, _) = self.events.as_ref()?;
        let waiting: Vec<Event> = events.try_iter().collect();
        for event in waiting {
            match event {
                Event::VideoRequested { url, title, start_s, headers } => {
                    self.video.request(&url, title, start_s, &headers, &mut *self.players)
                }
                Event::VideoCommand { cmd } => self.video.command(cmd),
                Event::MusicCommand { cmd } => self.music.command(cmd, &mut *self.players),
                _ => {}
            }
        }
        let video = self.video.poll();
        let music = self.music.poll(&mut *self.players);
        if video { Some(VIDEO_POLL_S) } else { music.then_some(MUSIC_POLL_S) }
    }
    fn video(&self) -> Option<(String, Playback, f64, f64)> {
        let v = &self.video;
        v.player.as_ref().map(|p| (v.title.clone(), v.state, p.position(), p.duration()))
    }
    fn place(&mut self, rect: HostRect) {
        self.video.rect = rect;
        if let Some(p) = &mut self.video.player {
            p.place(rect);
        }
    }
    fn shutdown(&mut self) {
        self.events = None;
        self.video.player = None;
        self.music.stop();
    }
}

struct VideoView {
    core: Arc<Core>,
    /// Some while a video is loaded, also after its end.
    player: Option<Box<dyn Player>>,
    title: String,
    state: Playback,
    /// Where to begin; applied once, when it first plays.
    start_s: f64,
    volume: u8,
    rect: HostRect,
}

impl VideoView {
    fn new(core: Arc<Core>) -> Self {
        Self {
            core,
            player: None,
            title: String::new(),
            state: Playback::Stopped,
            start_s: 0.0,
            volume: DEFAULT_VOLUME,
            rect: HostRect::default(),
        }
    }

    fn request(
        &mut self,
        url: &str,
        title: String,
        start_s: f64,
        headers: &[(String, String)],
        players: &mut dyn Players,
    ) {
        let place = self.core.config.str("video_play_destination").to_lowercase();
        // A file on this Mac always plays here: opening it outside could run it.
        if !matches!(place.as_str(), "" | "app") && is_web(url) {
            return match open_outside(&self.core, url) {
                Ok(()) => self.close(Playback::Stopped),
                Err(e) => self.fail(&e.say),
            };
        }
        if self.player.is_none() {
            self.player = players.make(true);
            if let Some(p) = &mut self.player {
                p.place(self.rect);
            }
        }
        let Some(player) = &mut self.player else {
            return match open_outside(&self.core, url) {
                Ok(()) => {
                    let text = "The in-app player is not available, so I opened it in the browser.";
                    self.core.bus.toast(text, Level::Warn);
                    self.close(Playback::Stopped);
                }
                Err(_) => self.fail("Video playback is not available on this system."),
            };
        };
        player.load(url, headers);
        player.set_volume(self.volume);
        player.play();
        (self.title, self.start_s, self.state) = (title, start_s, Playback::Loading);
        self.publish();
    }

    fn command(&mut self, cmd: VideoCmd) {
        let Some(player) = &mut self.player else { return };
        match cmd {
            VideoCmd::Pause => player.pause(),
            VideoCmd::Resume => player.play(),
            VideoCmd::Stop => self.close(Playback::Stopped),
            VideoCmd::Seek(to) => self.seek(to),
            VideoCmd::SeekRel(by) => {
                let to = player.position() + by;
                self.seek(to);
            }
            VideoCmd::Volume(v) => {
                self.volume = v.min(100);
                player.set_volume(self.volume);
            }
            VideoCmd::Fullscreen => player.toggle_fullscreen(),
        }
    }

    fn seek(&mut self, to: f64) {
        let Some(player) = &mut self.player else { return };
        player.seek(within(&**player, to));
        self.start_s = 0.0; // the user's own choice beats a start time not reached yet
        self.publish(); // the position moved: tell the service
    }

    /// True while it wants to be polled again.
    fn poll(&mut self) -> bool {
        let Some(player) = &mut self.player else { return false };
        let state = match player.poll() {
            Signal::Failed => {
                self.fail("That video could not be played.");
                return false;
            }
            // After the end the player rests; that is not a pause the user made.
            Signal::Paused if self.state == Playback::Stopped => Playback::Stopped,
            Signal::Ended => Playback::Stopped,
            Signal::Paused => Playback::Paused,
            Signal::Loading => Playback::Loading,
            Signal::Playing => {
                if self.start_s > 0.0 {
                    let to = within(&**player, std::mem::take(&mut self.start_s));
                    player.seek(to);
                }
                Playback::Playing
            }
        };
        if state != self.state {
            self.state = state;
            self.publish();
        }
        matches!(state, Playback::Loading | Playback::Playing)
    }

    fn publish(&self) {
        let (position_s, duration_s) =
            self.player.as_ref().map_or((0.0, 0.0), |p| (p.position(), p.duration()));
        let title = self.title.clone();
        self.core.bus.publish(Event::VideoState { state: self.state, title, position_s, duration_s });
    }

    fn fail(&mut self, text: &str) {
        self.core.bus.toast(text, Level::Error);
        self.close(Playback::Error);
    }

    fn close(&mut self, state: Playback) {
        self.player = None;
        (self.title, self.state, self.start_s) = (String::new(), state, 0.0);
        self.publish();
    }
}

/// Never onto the very end: the player would stop there. Without a known end, a day is enough:
/// AVPlayer raises an exception, which ends the app, for a time it cannot represent.
fn within(player: &dyn Player, to: f64) -> f64 {
    let end = player.duration() - 0.5;
    to.min(if end > 0.0 { end } else { 86_400.0 }).max(0.0)
}

fn is_web(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

/// The surface has no Platform, so it starts the system's own opener. Does not wait.
fn open_outside(core: &Core, url: &str) -> Res<()> {
    if !is_web(url) {
        bail!("That video cannot be opened in the browser.");
    }
    let opener: &[&str] = match std::env::consts::OS {
        "macos" => &["/usr/bin/open"],
        "windows" => &["rundll32", "url.dll,FileProtocolHandler"],
        _ => &["xdg-open"],
    };
    match core.proc.spawn(&Cmd::new(opener.iter().chain(&[url]))) {
        0 => Err(user!("I could not open the browser.")),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::fake::FakePlayers;
    use alfred_core::bus::MusicCmd;
    use alfred_core::testkit::TestBed;

    const URL: &str = "https://cdn.example/k.mp4";

    fn make(broken: bool) -> (TestBed, FakePlayers, Surface) {
        let (bed, players) = (TestBed::new(), FakePlayers { broken, ..Default::default() });
        let surface = Surface::new(bed.core.clone(), Box::new(players.clone()));
        (bed, players, surface)
    }
    fn request(bed: &TestBed, url: &str, title: &str, start_s: f64) {
        let headers = vec![("Referer".into(), "r".into())];
        bed.core.bus.publish(Event::VideoRequested {
            url: url.into(),
            title: title.into(),
            start_s,
            headers,
        });
    }
    fn last(bed: &TestBed) -> (Playback, String, f64, f64) {
        match bed.seen(EventKind::VideoState).pop() {
            Some(Event::VideoState { state, title, position_s, duration_s }) => {
                (state, title, position_s, duration_s)
            }
            _ => panic!("no VideoState"),
        }
    }
    fn toast(bed: &TestBed) -> (String, Level) {
        match bed.seen(EventKind::Toast).pop() {
            Some(Event::Toast { text, level }) => (text, level),
            _ => panic!("no Toast"),
        }
    }

    #[test]
    fn video_plays_reports_and_releases() {
        use Playback::*;
        let (bed, players, mut s) = make(false);
        let send = |cmd| bed.core.bus.publish(Event::VideoCommand { cmd });
        send(VideoCmd::Pause); // nothing loaded: ignored
        assert_eq!((s.tick(), s.video(), players.count()), (None, None, 0));

        s.place(HostRect { x: 1.0, y: 2.0, w: 3.0, h: 4.0 });
        request(&bed, URL, "Keynote", 30.0);
        assert_eq!(s.tick(), Some(0.25));
        assert!(players.made.borrow()[0].borrow().video);
        assert_eq!(
            players.calls(0),
            ["place 1 2 3 4", &format!("load {URL} Referer=r"), "volume 75", "play"]
        );
        assert_eq!(last(&bed), (Loading, "Keynote".into(), 0.0, 100.0));

        players.signal(0, Signal::Playing); // the start time is applied once
        assert_eq!(s.tick(), Some(0.25));
        assert_eq!(players.last(0), "seek 30");
        assert_eq!(last(&bed), (Playing, "Keynote".into(), 30.0, 100.0));
        assert_eq!(s.video(), Some(("Keynote".into(), Playing, 30.0, 100.0)));
        let count = bed.seen(EventKind::VideoState).len();
        s.tick();
        assert_eq!((bed.seen(EventKind::VideoState).len(), players.last(0)), (count, "seek 30".into()));

        send(VideoCmd::Pause);
        players.signal(0, Signal::Paused);
        assert_eq!(s.tick(), None); // paused: no polling
        assert_eq!((players.last(0).as_str(), last(&bed).0), ("pause", Paused));
        send(VideoCmd::Seek(500.0)); // stops short of the end
        s.tick();
        assert_eq!((players.last(0).as_str(), last(&bed).2), ("seek 99.5", 99.5));
        send(VideoCmd::SeekRel(-9.5));
        s.tick();
        assert_eq!(players.last(0), "seek 90");
        send(VideoCmd::Volume(140));
        s.tick();
        assert_eq!(players.last(0), "volume 100");
        send(VideoCmd::Fullscreen);
        s.tick();
        assert_eq!(players.last(0), "fullscreen");
        send(VideoCmd::Resume);
        players.signal(0, Signal::Ended);
        assert_eq!(s.tick(), None);
        assert_eq!(
            (players.last(0).as_str(), last(&bed)),
            ("play", (Stopped, "Keynote".into(), 90.0, 100.0))
        );
        players.signal(0, Signal::Paused); // resting at the end is not a pause
        s.tick();
        assert_eq!(last(&bed).0, Stopped);

        send(VideoCmd::Stop);
        s.tick();
        assert_eq!((players.last(0).as_str(), s.video()), ("release", None));
        assert_eq!(last(&bed), (Stopped, "".into(), 0.0, 0.0));

        request(&bed, URL, "Second", 0.0);
        s.tick();
        assert_eq!((players.count(), players.calls(1)[2].as_str()), (2, "volume 100"));
        players.signal(1, Signal::Failed);
        assert_eq!(s.tick(), None);
        assert_eq!(toast(&bed), ("That video could not be played.".into(), Level::Error));
        assert_eq!((players.last(1).as_str(), last(&bed)), ("release", (Error, "".into(), 0.0, 0.0)));
        let errors = bed.seen(EventKind::Toast).len();
        s.tick();
        assert_eq!(bed.seen(EventKind::Toast).len(), errors); // reported once
    }

    #[test]
    fn a_time_past_the_end_or_out_of_range_is_cut() {
        let (bed, players, mut s) = make(false);
        request(&bed, URL, "Short", 300.0);
        s.tick();
        players.signal(0, Signal::Playing);
        s.tick();
        assert_eq!(players.last(0), "seek 99.5"); // the start time too
        players.made.borrow()[0].borrow_mut().total = 0.0; // live, or not known yet
        bed.core.bus.publish(Event::VideoCommand { cmd: VideoCmd::Seek(f64::INFINITY) });
        s.tick();
        assert_eq!(players.last(0), "seek 86400");
    }

    #[test]
    fn a_second_request_reuses_the_player_and_names_the_new_title() {
        let (bed, players, mut s) = make(false);
        request(&bed, URL, "One", 0.0);
        request(&bed, URL, "Two", 0.0);
        s.tick();
        assert_eq!((players.count(), last(&bed).1.as_str()), (1, "Two"));
    }

    #[test]
    fn without_a_player_the_browser_opens() {
        let (bed, _, mut s) = make(true);
        request(&bed, URL, "Keynote", 0.0);
        assert_eq!((s.tick(), s.video()), (None, None));
        assert_eq!(bed.proc.spawned.lock()[0].argv.last().map(String::as_str), Some(URL));
        assert!(toast(&bed).0.contains("opened it in the browser"));
        assert_eq!(last(&bed).0, Playback::Stopped);
        request(&bed, "file:///tmp/clip.command", "Clip", 0.0); // never handed to the system
        s.tick();
        assert_eq!(bed.proc.spawned.lock().len(), 1);
        assert_eq!(toast(&bed), ("Video playback is not available on this system.".into(), Level::Error));
        assert_eq!(last(&bed).0, Playback::Error);
    }

    #[test]
    fn the_destination_setting_is_honoured() {
        let (bed, players, mut s) = make(false);
        bed.core.config.set("video_play_destination", "outside".into()).unwrap();
        request(&bed, URL, "Keynote", 0.0);
        s.tick();
        assert_eq!((players.count(), bed.proc.spawned.lock().len()), (0, 1));
        assert_eq!(last(&bed).0, Playback::Stopped);
        request(&bed, "file:///tmp/clip.mp4", "Clip", 0.0);
        s.tick();
        assert_eq!((players.count(), bed.proc.spawned.lock().len()), (1, 1));
    }

    #[test]
    fn music_shares_the_tick_and_shutdown_ends_everything() {
        let (bed, players, mut s) = make(false);
        let song = bed.dir.join("home/One.mp3");
        std::fs::write(&song, b"x").unwrap();
        let list = alfred_core::json!({"tracks": [song.to_str()]});
        alfred_core::store::atomic_write_json(&bed.core.paths.playlist_file(), &list, 2).unwrap();
        assert_eq!((s.tick(), players.count()), (None, 0)); // no playback at start
        bed.core.bus.publish(Event::MusicCommand { cmd: MusicCmd::Play });
        assert_eq!(s.tick(), Some(1.0));
        request(&bed, URL, "Keynote", 0.0);
        assert_eq!((s.tick(), players.count()), (Some(0.25), 2));
        s.shutdown();
        assert_eq!((players.last(0), players.last(1)), ("release".into(), "release".into()));
        bed.core.bus.publish(Event::MusicCommand { cmd: MusicCmd::Play });
        assert_eq!((s.tick(), players.count()), (None, 2));
    }
}
