//! Local music: config/music_playlist.json, looping.
use std::path::Path;
use std::sync::Arc;

use alfred_core::bus::{Event, Level, MusicCmd};
use alfred_core::store::JsonExt;
use alfred_core::{Core, Value, json};

use crate::player::{Player, Players, Signal};

const DEFAULT_VOLUME: u8 = 10;

pub(crate) struct MusicPlayer {
    core: Arc<Core>,
    player: Option<Box<dyn Player>>,
    /// The file is read at the first command.
    loaded: bool,
    tracks: Vec<String>,
    index: usize,
    volume: u8,
    playing: bool,
    sent: Option<(bool, String, u8)>,
}

impl MusicPlayer {
    pub(crate) fn new(core: Arc<Core>) -> Self {
        Self {
            core,
            player: None,
            loaded: false,
            tracks: vec![],
            index: 0,
            volume: DEFAULT_VOLUME,
            playing: false,
            sent: None,
        }
    }

    fn load(&mut self) {
        let data = match self.core.store.load_file(&self.core.paths.playlist_file(), json!({})) {
            Ok(data) => data,
            Err(e) => {
                log::warn!("playlist not read: {e}"); // tried again at the next command
                return;
            }
        };
        self.loaded = true;
        if let Some(v) = data["base_volume"].as_f64() {
            self.volume = (v.clamp(0.0, 1.0) * 100.0).round() as u8;
        }
        let tracks = data["tracks"].as_array().into_iter().flatten().filter_map(Value::as_str);
        self.tracks = tracks.filter(|t| Path::new(t).is_file()).map(str::to_owned).collect();
        self.index = self.tracks.iter().position(|t| t == data.s("current_track")).unwrap_or(0);
    }

    /// Only current_track and base_volume change: tracks that are missing today stay.
    fn save(&self) {
        let current = self.player.is_some().then(|| self.tracks.get(self.index)).flatten();
        let saved = self.core.store.change_file(&self.core.paths.playlist_file(), json!({}), 2, "", |data| {
            let data = data.obj();
            data.entry("tracks").or_insert(json!([]));
            match current {
                Some(track) => _ = data.insert("current_track".into(), track.as_str().into()),
                None => _ = data.entry("current_track").or_insert("".into()),
            }
            data.insert("base_volume".into(), (f64::from(self.volume) / 100.0).into());
        });
        if let Err(e) = saved {
            log::warn!("playlist not saved: {e}");
        }
    }

    fn publish(&mut self) {
        let track = self.tracks.get(self.index).filter(|_| self.player.is_some());
        let track = track.and_then(|t| Path::new(t).file_stem()).unwrap_or_default();
        let state = (self.playing, track.to_string_lossy().into_owned(), self.volume);
        if self.sent.as_ref() != Some(&state) {
            self.sent = Some(state.clone());
            let (playing, track, volume) = state;
            self.core.bus.publish(Event::MusicState { playing, track, volume });
        }
    }

    fn start(&mut self, step: isize, players: &mut dyn Players) {
        if self.tracks.is_empty() {
            self.core.bus.toast("The playlist has no music files I can find.", Level::Warn);
            return;
        }
        if self.player.is_none() {
            self.player = players.make(false);
        }
        let Some(player) = &mut self.player else {
            self.core.bus.toast("Music playback is not available on this system.", Level::Warn);
            return;
        };
        self.index = (self.index as isize + step).rem_euclid(self.tracks.len() as isize) as usize;
        // An address that cannot be built loads as "" and is reported by the next poll.
        let url = url::Url::from_file_path(&self.tracks[self.index]).map(String::from).unwrap_or_default();
        player.load(&url, &[]);
        player.set_volume(self.volume);
        player.play();
        self.save();
    }

    pub(crate) fn stop(&mut self) {
        self.player = None;
        self.playing = false;
    }

    pub(crate) fn command(&mut self, cmd: MusicCmd, players: &mut dyn Players) {
        if !self.loaded {
            self.load();
        }
        match (cmd, &mut self.player) {
            (MusicCmd::Volume(v), player) => {
                self.volume = v.min(100);
                if let Some(p) = player {
                    p.set_volume(self.volume);
                }
                self.save();
            }
            (MusicCmd::Stop, _) => self.stop(),
            (MusicCmd::Pause, None) => {}
            (MusicCmd::Pause, Some(p)) => p.pause(),
            (MusicCmd::Toggle, Some(p)) if self.playing => p.pause(),
            (MusicCmd::Play | MusicCmd::Toggle, Some(p)) => p.play(),
            (MusicCmd::Play | MusicCmd::Toggle, None) => self.start(0, players),
            (MusicCmd::Next, _) => self.start(1, players),
            (MusicCmd::Prev, _) => self.start(-1, players),
        }
        self.publish();
    }

    /// True while it wants to be polled again.
    pub(crate) fn poll(&mut self, players: &mut dyn Players) -> bool {
        let Some(player) = &mut self.player else { return false };
        let signal = player.poll();
        match signal {
            Signal::Ended => self.start(1, players), // one track loops, several rotate
            Signal::Failed => {
                self.core.bus.toast("That music file could not be played.", Level::Error);
                self.stop();
            }
            Signal::Playing => self.playing = true,
            Signal::Paused => self.playing = false,
            Signal::Loading => {}
        }
        self.publish();
        self.player.is_some() && signal != Signal::Paused
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::fake::FakePlayers;
    use alfred_core::EventKind;
    use alfred_core::testkit::TestBed;

    /// Two real files and a lost one, saved with a BOM; the current track is the last one.
    fn playlist(bed: &TestBed) -> (String, String) {
        let file = |name: &str| {
            let path = bed.dir.join("home").join(name);
            std::fs::write(&path, b"x").unwrap();
            path.to_str().unwrap().to_owned()
        };
        let (a, b) = (file("One.mp3"), file("Two.mp3"));
        let data = json!({"current_track": b, "tracks": [a, "E:\\gone\\Lost.mp3", b], "base_volume": 0.4,
                          "note": "keep me"});
        let path = bed.core.paths.playlist_file();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("\u{feff}{data}")).unwrap();
        (a, b)
    }
    fn state(bed: &TestBed) -> (bool, String, u8) {
        match bed.seen(EventKind::MusicState).pop() {
            Some(Event::MusicState { playing, track, volume }) => (playing, track, volume),
            _ => panic!("no MusicState"),
        }
    }
    fn toast(bed: &TestBed) -> String {
        match bed.seen(EventKind::Toast).pop() {
            Some(Event::Toast { text, .. }) => text,
            _ => String::new(),
        }
    }

    #[test]
    fn follows_commands_and_round_trips_the_playlist() {
        let (bed, mut players) = (TestBed::new(), FakePlayers::default());
        let (a, b) = playlist(&bed);
        // /tmp/x is file:///tmp/x and \\?\C:\x is file:///C:/x
        let load = |path: &str| {
            let path = path.trim_start_matches(r"\\?\").replace('\\', "/");
            format!("load file:///{}", path.trim_start_matches('/'))
        };
        let file = bed.core.paths.playlist_file();
        let before = std::fs::read(&file).unwrap();
        let mut music = MusicPlayer::new(bed.core.clone());
        assert!(!music.poll(&mut players) && !music.loaded);
        music.command(MusicCmd::Pause, &mut players); // nothing playing
        assert_eq!((players.count(), std::fs::read(&file).unwrap()), (0, before));
        assert_eq!(state(&bed), (false, "".into(), 40));

        music.command(MusicCmd::Play, &mut players);
        assert!(!players.made.borrow()[0].borrow().video);
        assert_eq!(players.calls(0), [load(&b), "volume 40".into(), "play".into()]);
        assert!(music.poll(&mut players)); // loading
        players.signal(0, Signal::Playing);
        assert!(music.poll(&mut players));
        assert_eq!(state(&bed), (true, "Two".into(), 40));
        let count = bed.seen(EventKind::MusicState).len();
        music.poll(&mut players);
        assert_eq!(bed.seen(EventKind::MusicState).len(), count); // changes only
        music.command(MusicCmd::Toggle, &mut players);
        assert_eq!(players.last(0), "pause");
        players.signal(0, Signal::Paused);
        assert!(!music.poll(&mut players)); // idle: no more polling
        assert_eq!(state(&bed), (false, "Two".into(), 40));
        music.command(MusicCmd::Toggle, &mut players);
        assert_eq!(players.last(0), "play");
        players.signal(0, Signal::Playing);
        music.poll(&mut players);

        music.command(MusicCmd::Next, &mut players); // wraps past the missing file
        assert!(players.calls(0).contains(&load(&a)));
        assert_eq!(state(&bed), (true, "One".into(), 40));
        music.command(MusicCmd::Prev, &mut players);
        assert_eq!(players.calls(0).iter().rev().nth(2), Some(&load(&b)));
        players.signal(0, Signal::Ended); // the end of a track: the next one
        assert!(music.poll(&mut players));
        assert_eq!(players.calls(0).iter().rev().nth(2), Some(&load(&a)));
        music.command(MusicCmd::Volume(25), &mut players);
        assert_eq!(players.last(0), "volume 25");

        let saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        let want = json!({"current_track": a, "tracks": [a, "E:\\gone\\Lost.mp3", b], "base_volume": 0.25,
                          "note": "keep me"});
        assert_eq!(saved, want);

        music.command(MusicCmd::Stop, &mut players);
        assert_eq!(players.last(0), "release");
        assert_eq!(state(&bed), (false, "".into(), 25));
        music.command(MusicCmd::Play, &mut players);
        assert_eq!(players.count(), 2);
        players.signal(1, Signal::Failed);
        assert!(!music.poll(&mut players));
        assert_eq!(
            (toast(&bed).as_str(), players.last(1).as_str()),
            ("That music file could not be played.", "release")
        );
    }

    #[test]
    fn nothing_to_play() {
        let (bed, mut players) = (TestBed::new(), FakePlayers::default());
        let mut music = MusicPlayer::new(bed.core.clone());
        music.command(MusicCmd::Play, &mut players); // no playlist file at all
        assert!(players.count() == 0 && toast(&bed).contains("no music files"));
        assert_eq!(state(&bed), (false, "".into(), 10));
        assert!(!bed.core.paths.playlist_file().exists());
    }

    #[test]
    fn no_player_on_this_system() {
        let (bed, mut players) = (TestBed::new(), FakePlayers { broken: true, ..Default::default() });
        playlist(&bed);
        MusicPlayer::new(bed.core.clone()).command(MusicCmd::Play, &mut players);
        assert_eq!(toast(&bed), "Music playback is not available on this system.");
        assert_eq!(state(&bed), (false, "".into(), 40));
    }

    #[test]
    fn a_file_that_cannot_be_read_is_never_overwritten() {
        let (bed, mut players) = (TestBed::new(), FakePlayers::default());
        let path = bed.core.paths.playlist_file();
        std::fs::create_dir_all(&path).unwrap(); // a folder in its place: reading fails
        MusicPlayer::new(bed.core.clone()).command(MusicCmd::Volume(30), &mut players);
        assert!(path.is_dir());
        assert_eq!(state(&bed), (false, "".into(), 30));
    }
}
