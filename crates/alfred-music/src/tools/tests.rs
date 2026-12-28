use std::sync::Arc;

use alfred_core::bus::{Event, EventKind, MusicCmd};
use alfred_core::testkit::TestBed;
use alfred_core::{Value, json};
use parking_lot::Mutex;

use crate::MusicBridge;
use crate::spotify::tests::{ACCESS, REFRESH, bed};

/// The tools over a real client and the fake network.
fn tools() -> TestBed {
    let (mut bed, sp) = bed();
    super::register(&mut bed.registry);
    bed.services.put_ext(Arc::new(sp));
    let track = json!({"name": "Derezzed", "uri": "spotify:track:t1", "artists": [{"name": "Daft Punk"}]});
    bed.net.on_json("/v1/search", json!({"tracks": {"items": [track]}}));
    bed.net.on_bytes("/me/player/", 204, b"");
    bed.net.on_json(
        "/me/player/devices",
        json!({"devices": [{"id": "dev1", "name": "Mac", "type": "Computer", "is_active": true},
                            {"id": "p", "name": "Phone", "type": "Smartphone"}]}),
    );
    bed
}

/// A stand-in for the UI player on the other end of the bus; returns the commands it got.
fn player(bed: &TestBed) -> Arc<Mutex<Vec<MusicCmd>>> {
    bed.services.music.set(Arc::new(MusicBridge::new(bed.core.bus.clone())));
    let got: Arc<Mutex<Vec<MusicCmd>>> = Arc::default();
    let (seen, bus, state) = (got.clone(), bed.core.bus.clone(), Mutex::new((true, 30)));
    let react = move |e: &Event| {
        let Event::MusicCommand { cmd } = e else { return };
        seen.lock().push(*cmd);
        let (playing, volume) = {
            let mut s = state.lock();
            match cmd {
                MusicCmd::Play => s.0 = true,
                MusicCmd::Pause | MusicCmd::Stop => s.0 = false,
                MusicCmd::Toggle => s.0 = !s.0,
                MusicCmd::Volume(v) => s.1 = *v,
                _ => {}
            }
            *s
        };
        bus.publish(Event::MusicState { playing, track: "Score.mp3".into(), volume });
    };
    bed.core.bus.subscribe(&[EventKind::MusicCommand], Arc::new(react)).forever();
    bed.core.bus.publish(Event::MusicState { playing: true, track: "Score.mp3".into(), volume: 30 });
    got
}

#[test]
fn playback_actions_are_told_in_a_short_line() {
    let bed = tools();
    let cases: [(Value, &str); 12] = [
        (json!({"query": "derezzed"}), "Playing Derezzed by Daft Punk on Spotify."),
        (
            json!({"action": "Play", "uri": "spotify:album:a1", "search_type": "album", "device_id": "d"}),
            "Playing on Spotify.",
        ),
        (json!({"action": "pause"}), "Spotify playback paused."),
        (json!({"action": "stop"}), "Spotify playback paused."),
        (json!({"action": "unpause"}), "Resuming Spotify playback."),
        (json!({"action": "skip next"}), "Skipped to the next track."),
        (json!({"action": "previous"}), "Back to the previous track."),
        (
            json!({"action": "add_to_queue", "uri": "spotify:track:t9"}),
            "Added the track to the Spotify queue.",
        ),
        (json!({"action": "set_volume", "volume_percent": 250}), "Spotify volume set to 100 percent."),
        (json!({"action": "shuffle", "state": "false"}), "Spotify shuffle off."),
        (json!({"action": "set_shuffle"}), "Spotify shuffle on."),
        (json!({"action": "repeat", "state": "Track"}), "Spotify repeat set to track."),
    ];
    for (args, text) in cases {
        let out = bed.run("spotify_control", args);
        assert_eq!((out.text.as_str(), out.silent, out.quiet_s), (text, false, 15.0));
    }
}

#[test]
fn another_song_than_the_one_asked_for_is_told() {
    let bed = tools();
    let play = |query: &str| bed.run("spotify_control", json!({"query": query}));
    let out = play("theme song from Obsession");
    let want =
        "Asked for theme song from Obsession; the closest was Derezzed by Daft Punk, which is playing now.";
    assert_eq!((out.text.as_str(), out.silent, out.quiet_s), (want, false, 15.0));
    assert!(!play("the song Derezzed by DAFT punk").text.starts_with("Asked for"));
    assert!(play("Derezzed remix").text.starts_with("Asked for"));
    for (found, asked) in [
        ("Don't Stop Me Now by Queen", "dont stop me now"),
        ("Halo by Beyoncé", "Halo Beyonce"),
        ("Bohemian Rhapsody by Queen", "songs by Queen"),
        ("Discovery by Daft Punk", "Daft Punk Discovery album"),
        ("Jazz Classics", "jazz playlist"),
    ] {
        assert!(super::holds(found, asked), "{asked}");
    }
}

#[test]
fn queue_by_name_searches_first() {
    let bed = tools();
    assert_eq!(
        bed.call("spotify_control", json!({"action": "queue", "query": "derezzed"})),
        "Added Derezzed by Daft Punk to the Spotify queue."
    );
    assert_eq!(bed.net.sent.lock().last().unwrap().query[0].1, "spotify:track:t1");
    assert_eq!(
        bed.call("spotify_control", json!({"action": "queue"})),
        "Say which song to add to the queue."
    );
}

#[test]
fn answers_that_must_be_spoken_are_not_silent_and_hold_no_token() {
    let bed = tools();
    bed.net.on_json("/v1/me/player", json!({"is_playing": true, "item": {"name": "Derezzed"}}));
    bed.net.on_json(
        "/me/player/devices",
        json!({"devices": [{"name": "Mac", "type": "Computer", "is_active": true},
                                                            {"name": "Phone", "type": "Smartphone"}]}),
    );
    for (args, text) in [
        (
            json!({"action": "search", "query": "daft"}),
            "Spotify results for 'daft': 1. Derezzed by Daft Punk.",
        ),
        (json!({"action": "get_devices"}), "Spotify devices: Mac (computer, active), Phone (smartphone)."),
        (json!({"action": "now_playing"}), "Playing now: Derezzed."),
    ] {
        let out = bed.run("spotify_control", args);
        assert_eq!((out.text.as_str(), out.silent, out.quiet_s), (text, false, 0.0));
        assert!(!out.text.contains(ACCESS) && !out.text.contains(REFRESH));
    }
    bed.net.on_bytes("/v1/me/player", 204, b"");
    bed.net.on_json("/v1/search", json!({"tracks": {"items": []}}));
    assert_eq!(
        bed.call("spotify_control", json!({"action": "current_track"})),
        "Nothing is playing on Spotify."
    );
    assert_eq!(
        bed.call("spotify_control", json!({"action": "find", "query": "zz"})),
        "No Spotify results found for 'zz'."
    );
}

#[test]
fn a_failure_is_spoken_not_silent() {
    let bed = tools();
    bed.net.on_bytes("/me/player/play", 403, b"");
    let out = bed.run("spotify_control", json!({"query": "x"}));
    assert!(out.text.contains("Spotify refused") && !out.silent && out.quiet_s == 0.0);
}

#[test]
fn unknown_action_missing_service_and_close() {
    let bed = TestBed::with(super::register);
    assert!(
        bed.call("spotify_control", json!({"action": "dance"}))
            .starts_with("Unknown Spotify action 'dance'.")
    );
    assert_eq!(bed.call("spotify_control", json!({"query": "x"})), "Spotify is not available right now.");
    if cfg!(target_os = "macos") {
        assert_eq!(bed.call("audio_core", json!({})), "Music is not available right now.");
    }
    assert_eq!(bed.call("spotify_control", json!({"action": "quit"})), "Spotify closed.");
    assert_eq!(bed.platform.called(), ["quit_app Spotify"]);
}

#[test]
fn background_music_requests_are_passed_on() {
    let bed = tools();
    let got = player(&bed);
    let pause = json!({"action": "pause", "query": "the audio core"});
    if !cfg!(target_os = "macos") {
        assert_eq!(bed.call("spotify_control", pause), "I have no background music player on this system.");
        assert!(got.lock().is_empty());
        return;
    }
    assert_eq!(bed.call("spotify_control", pause), "Background music paused.");
    assert_eq!(bed.call("spotify_control", json!({"action": "restore_tron"})), "Background music resumed.");
    assert_eq!(*got.lock(), [MusicCmd::Pause, MusicCmd::Play]);
    // not a "tron" request
    let other = json!({"action": "pause", "query": "electronic"});
    assert_eq!(bed.call("spotify_control", other), "Spotify playback paused.");
    assert_eq!(got.lock().len(), 2);
}

#[test]
fn connect_reports_later() {
    let bed = tools();
    bed.core.config.set("spotify_redirect_uri", "https://example.com/x".into()).unwrap();
    assert!(bed.call("spotify_control", json!({"action": "connect"})).contains("sign-in page is opening"));
    let said = bed.session.said.lock()[0].clone();
    assert!(said.text.contains("must be on this computer"));
    assert_eq!(said.key, "spotify_connect");
}

#[cfg(target_os = "macos")]
#[test]
fn audio_core_synonyms_become_music_commands() {
    use MusicCmd::{Next, Pause, Play, Prev, Toggle};
    let bed = TestBed::with(super::register);
    let got = player(&bed);
    for (words, cmd) in [
        (&["pause", "stop", "halt", "turn off", "off", "disable"][..], Pause),
        (&["resume", "play", "start", "unpause", "turn_on", "on", "enable"], Play),
        (&["toggle", "toggle_play"], Toggle),
        (&["next", "skip_next", "skip"], Next),
        (&["prev", "previous", "skip-prev"], Prev),
        (&["restore_tron", "tron_music", "default_score"], Play),
    ] {
        for word in words {
            bed.call("audio_core", json!({"action": word}));
            assert_eq!(got.lock().pop(), Some(cmd), "{word}");
        }
    }
    let said = bed.call("audio_core", json!({"action": "mute"}));
    assert!(said.contains("mute_mic") && got.lock().is_empty(), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn audio_core_volume_toggle_and_status() {
    let bed = TestBed::with(super::register);
    let got = player(&bed);
    assert_eq!(
        bed.call("audio_core", json!({"action": "what is playing"})),
        "Background music is playing: Score.mp3, at 30 percent volume."
    );
    assert_eq!(bed.call("audio_core", json!({})), "Background music paused.");
    assert_eq!(bed.call("audio_core", json!({"action": "toggle"})), "Background music resumed.");
    assert_eq!(bed.call("audio_core", json!({"action": "toggle"})), "Background music paused.");
    for (args, percent) in [
        (json!({"action": "set_volume", "volume_percent": 20}), 20),
        (json!({"action": "volume", "volume_percent": 900}), 100),
        (json!({"action": "volume"}), 10),
    ] {
        assert_eq!(
            bed.call("audio_core", args),
            format!("Background music volume set to {percent} percent.")
        );
        assert_eq!(got.lock().last(), Some(&MusicCmd::Volume(percent)));
    }
    assert!(
        bed.call("audio_core", json!({"action": "explode"}))
            .starts_with("Unknown background music action 'explode'.")
    );
}
