use super::*;
use alfred_core::net::{Body, Net};
use alfred_core::testkit::TestBed;
use std::collections::VecDeque;

pub const ACCESS: &str = "made-up-access-token-0001";
pub const REFRESH: &str = "made-up-refresh-token-0001";

/// A bed with made-up credentials, a token reply, one active device and a working play call.
pub fn bed() -> (TestBed, Spotify) {
    let bed = TestBed::new();
    for (k, v) in
        [("client_id", "made-up-client-id"), ("client_secret", "made-up-shh"), ("refresh_token", REFRESH)]
    {
        bed.core.config.set(&format!("spotify_{k}"), v.into()).unwrap();
    }
    bed.net.on_json("accounts.spotify.com/api/token", json!({"access_token": ACCESS, "expires_in": 3600}));
    bed.net.on_json(
        "/me/player/devices",
        json!({"devices": [{"id": "dev1", "name": "Mac", "is_active": true}]}),
    );
    bed.net.on_bytes("/me/player/play", 204, b"");
    let sp = Spotify::new(bed.core.clone(), bed.platform.clone());
    (bed, sp)
}

fn sent(bed: &TestBed, part: &str) -> Vec<Req> {
    bed.net.sent.lock().iter().filter(|r| r.url.contains(part)).cloned().collect()
}
fn said<T: std::fmt::Debug>(r: Res<T>) -> String {
    r.unwrap_err().say
}
fn header<'a>(req: &'a Req, name: &str) -> Option<&'a str> {
    req.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}
fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

/// Answers scripted replies first (one use each), then the plain fake.
struct Steps(Arc<dyn Net>, Mutex<VecDeque<(&'static str, Resp)>>);
impl Net for Steps {
    fn send(&self, req: &Req) -> Res<Resp> {
        let real = self.0.send(req)?;
        let mut queue = self.1.lock();
        match queue.iter().position(|(part, _)| req.url.contains(part)) {
            Some(i) => Ok(queue.remove(i).map_or(real, |(_, r)| r)),
            None => Ok(real),
        }
    }
}
fn stepped(bed: &TestBed, first: Vec<(&'static str, u16, Value)>) -> Spotify {
    let queue = first
        .into_iter()
        .map(|(p, status, v)| (p, Resp { status, body: v.to_string().into_bytes(), headers: vec![] }))
        .collect();
    let old = &bed.core;
    let core = Core {
        net: Arc::new(Steps(bed.net.clone(), Mutex::new(queue))),
        paths: old.paths.clone(),
        config: old.config.clone(),
        store: old.store.clone(),
        bus: old.bus.clone(),
        proc: old.proc.clone(),
        clock: old.clock.clone(),
        timers: old.timers.clone(),
        workers: old.workers.clone(),
        cache: alfred_core::cache::Cache::new(old.clock.clone()),
        meter: old.meter.clone(),
        guard: alfred_core::guard::Guard::new(old.paths.clone()),
        tunables: Default::default(),
        ask_box: Default::default(),
    };
    Spotify::new(Arc::new(core), bed.platform.clone())
}

#[test]
fn not_connected_is_a_sentence_and_touches_no_network() {
    let bed = TestBed::new();
    let sp = Spotify::new(bed.core.clone(), bed.platform.clone());
    assert_eq!(said(sp.devices()), NOT_CONNECTED);
    assert!(bed.net.sent.lock().is_empty());
}

#[test]
fn token_is_cached_until_it_expires() {
    let (bed, sp) = bed();
    sp.devices().unwrap();
    sp.devices().unwrap();
    let grants = sent(&bed, "api/token");
    assert_eq!(grants.len(), 1);
    let want = pairs(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", REFRESH),
        ("client_id", "made-up-client-id"),
    ]);
    assert_eq!(grants[0].body, Body::Form(want));
    let basic = format!("Basic {}", STANDARD.encode("made-up-client-id:made-up-shh"));
    assert_eq!(header(&grants[0], "Authorization"), Some(basic.as_str()));
    let bearer = format!("Bearer {ACCESS}");
    assert_eq!(header(&sent(&bed, "devices")[0], "Authorization"), Some(bearer.as_str()));
    bed.time.advance(3600.0);
    sp.devices().unwrap();
    assert_eq!(sent(&bed, "api/token").len(), 2);
}

#[test]
fn a_401_refreshes_once_and_then_says_to_reconnect() {
    let (bed, _) = bed();
    let sp = stepped(&bed, vec![("/me/player/devices", 401, json!({}))]);
    assert_eq!(sp.devices().unwrap()[0]["id"], "dev1");
    assert_eq!((sent(&bed, "devices").len(), sent(&bed, "api/token").len()), (2, 2));
    bed.net.on_bytes("/me/player/devices", 401, b"");
    assert_eq!(said(sp.devices()), EXPIRED);
    assert_eq!(sent(&bed, "devices").len(), 4); // one retry, no loop
}

#[test]
fn each_status_has_its_sentence() {
    for (status, words) in [
        (403, "Spotify refused to do that."),
        (404, "could not activate"),
        (429, "rate limiting"),
        (500, "Spotify answered 500."),
    ] {
        let (bed, sp) = bed();
        bed.net.on_bytes("/me/player/play", status, b"");
        let text = said(sp.play("", "spotify:track:t1", "track", "", &Cancel::default()));
        assert!(text.contains(words), "{text}");
    }
}

#[test]
fn rotated_tokens_are_saved() {
    let (bed, sp) = bed();
    let rotated = "made-up-refresh-token-0002";
    bed.net
        .on_json("api/token", json!({"access_token": ACCESS, "expires_in": 3600, "refresh_token": rotated}));
    sp.devices().unwrap();
    assert_eq!(bed.core.config.str("spotify_access_token"), ACCESS);
    assert_eq!(bed.core.config.str("spotify_refresh_token"), rotated);
}

#[test]
fn a_refused_refresh_retries_without_the_secret_then_reports() {
    let (bed, sp) = bed();
    bed.net.on_bytes("api/token", 400, br#"{"error": "invalid_grant"}"#);
    assert_eq!(said(sp.devices()), EXPIRED);
    let grants = sent(&bed, "api/token");
    assert_eq!(grants.len(), 2);
    assert!(header(&grants[0], "Authorization").is_some() && grants[1].headers.is_empty());
}

#[test]
fn search_keeps_spotify_order_and_retries_a_by_phrase() {
    let (bed, sp) = bed();
    let track = json!({"name": "Derezzed", "uri": "spotify:track:t1", "artists": [{"name": "Daft Punk"}]});
    let other = json!({"name": "Other", "uri": "spotify:track:t2", "artists": []});
    bed.net.on_json("/v1/search", json!({"tracks": {"items": [track, null, other]}}));
    let rows = sp.search("  derezzed ", "nonsense", 5).unwrap();
    let got: Vec<_> = rows.iter().map(|r| (r.name.as_str(), r.artist.as_str(), r.kind.as_str())).collect();
    assert_eq!(got, [("Derezzed", "Daft Punk", "track"), ("Other", "", "track")]);
    assert_eq!(sent(&bed, "search")[0].query, pairs(&[("q", "derezzed"), ("type", "track"), ("limit", "5")]));
    let sp = stepped(&bed, vec![("/v1/search", 200, json!({"tracks": {"items": []}}))]);
    assert_eq!(sp.search("679 by Sheryl Wu", "track", 5).unwrap()[0].uri, "spotify:track:t1");
    let asked: Vec<_> = sent(&bed, "search").iter().skip(1).map(|r| r.query[0].1.clone()).collect();
    assert_eq!(asked, ["679 by Sheryl Wu", "679"]);
}

#[test]
fn own_playlist_wins_over_public_search() {
    let (bed, sp) = bed();
    bed.net.on_json(
        "/me/playlists",
        json!({"items": [null, {"name": "Gym Mix", "uri": "spotify:playlist:mine", "owner": {"display_name": "Me"}}],
               "next": null}),
    );
    let got = sp.play("play my gym mix playlist", "", "playlist", "", &Cancel::default()).unwrap();
    assert_eq!(got.uri, "spotify:playlist:mine");
    assert!(sent(&bed, "/v1/search").is_empty());
    let put = &sent(&bed, "/me/player/play")[0];
    assert_eq!(put.body, Body::Json(json!({"context_uri": "spotify:playlist:mine"})));
    assert_eq!(put.query, pairs(&[("device_id", "dev1")]));
    assert_eq!(sp.my_playlist("gym mixx").unwrap().unwrap().uri, "spotify:playlist:mine");
    assert_eq!(sent(&bed, "/me/playlists").len(), 1); // the list is cached
}

#[test]
fn playlist_falls_back_to_public_search_and_no_result_is_a_sentence() {
    let (bed, sp) = bed();
    bed.net.on_json("/me/playlists", json!({"items": [], "next": null}));
    bed.net.on_json(
        "/v1/search",
        json!({"playlists": {"items": [{"name": "Lo-fi", "uri": "spotify:playlist:pub"}]}}),
    );
    let none = Cancel::default();
    assert_eq!(sp.play("lofi beats", "", "playlist", "", &none).unwrap().uri, "spotify:playlist:pub");
    bed.net.on_json("/v1/search", json!({"tracks": {"items": []}}));
    assert_eq!(said(sp.play("zzz", "", "track", "", &none)), "No Spotify result found for 'zzz'.");
    assert_eq!(sent(&bed, "/me/player/play").len(), 1);
}

#[test]
fn device_choice_is_active_then_first_unrestricted() {
    let d = |id: &str, active: bool, locked: bool| json!({"id": id, "is_active": active, "is_restricted": locked});
    for (rows, want) in [
        (vec![d("first", false, false), d("live", true, false)], "live"),
        (vec![d("locked", true, true), d("first", false, false), d("b", false, false)], "first"),
    ] {
        let (bed, sp) = bed();
        bed.net.on_json("/me/player/devices", json!({"devices": rows}));
        assert_eq!(sp.pick_device("", &Cancel::default()).unwrap(), want);
        assert_eq!(sp.pick_device("given", &Cancel::default()).unwrap(), "given");
        assert!(bed.platform.called().is_empty());
    }
}

#[test]
fn no_device_wakes_the_desktop_app() {
    let (bed, _) = bed();
    let empty = || ("/me/player/devices", 200, json!({"devices": []}));
    let sp = stepped(&bed, vec![empty(), empty()]);
    sp.play("", "spotify:track:t1", "track", "", &Cancel::default()).unwrap();
    assert_eq!(bed.platform.called(), ["open_app Spotify"]);
    let put = &sent(&bed, "/me/player/play")[0];
    assert_eq!(put.body, Body::Json(json!({"uris": ["spotify:track:t1"]})));
    assert_eq!(put.query, pairs(&[("device_id", "dev1")]));
}

#[test]
fn no_device_at_all_is_a_sentence() {
    let (bed, sp) = bed();
    bed.net.on_json("/me/player/devices", json!({"devices": [{"id": "x", "is_restricted": true}]}));
    assert_eq!(said(sp.pick_device("", &Cancel::default())), NO_DEVICE);
    assert_eq!(sent(&bed, "devices").len(), 11); // one look, ten polls, then stop
    *bed.platform.fail.lock() = Some(AlfredError::user("no"));
    assert_eq!(said(sp.pick_device("", &Cancel::default())), NO_DEVICE);
    assert_eq!(sent(&bed, "devices").len(), 12);
}

#[test]
fn transport_endpoints_and_now_playing() {
    let (bed, sp) = bed();
    bed.net.on_bytes("/me/player/", 204, b"");
    for action in ["pause", "resume", "next", "prev"] {
        sp.transport(action, "").unwrap();
    }
    sp.queue("spotify:track:t1", "").unwrap();
    sp.volume(140, "dev9").unwrap();
    sp.shuffle(true, "").unwrap();
    sp.repeat("track", "").unwrap();
    let got: Vec<_> = sent(&bed, "/me/player/")
        .iter()
        .map(|r| (r.method.clone(), r.url.rsplit('/').next().unwrap().to_owned(), r.query.clone()))
        .collect();
    let want = |m: &str, p: &str, q: &[(&str, &str)]| (m.to_owned(), p.to_owned(), pairs(q));
    assert_eq!(
        got,
        [
            want("PUT", "pause", &[]),
            want("PUT", "play", &[]),
            want("POST", "next", &[]),
            want("POST", "previous", &[]),
            want("POST", "queue", &[("uri", "spotify:track:t1")]),
            want("PUT", "volume", &[("volume_percent", "100"), ("device_id", "dev9")]),
            want("PUT", "shuffle", &[("state", "true")]),
            want("PUT", "repeat", &[("state", "track")]),
        ]
    );
    bed.net.on_bytes("/v1/me/player", 204, b"");
    assert_eq!(sp.now_playing().unwrap(), None);
    bed.net.on_json("/v1/me/player", json!({"is_playing": true, "item": {"name": "Derezzed"}}));
    let (row, playing) = sp.now_playing().unwrap().unwrap();
    assert_eq!((row.name.as_str(), playing), ("Derezzed", true));
}

/// The head of what the real HTTP client puts on the wire for `req`, over loopback.
fn on_the_wire(req: Req) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/x", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let (mut got, mut buf) = (Vec::new(), [0; 1024]);
        while !got.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = s.read(&mut buf).unwrap();
            assert!(n > 0);
            got.extend_from_slice(&buf[..n]);
        }
        s.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n").unwrap();
        String::from_utf8_lossy(&got).to_lowercase()
    });
    alfred_core::net::RealNet::new().send(&Req { url, ..req }).unwrap();
    server.join().unwrap()
}

#[test]
fn a_bodyless_command_states_its_length() {
    // Spotify answers 411 to a PUT or POST without Content-Length
    let (bed, sp) = bed();
    bed.net.on_bytes("/me/player/next", 204, b"");
    sp.transport("next", "").unwrap();
    sp.play("", "", "track", "", &Cancel::default()).unwrap();
    for part in ["player/next", "player/play"] {
        let wire = on_the_wire(sent(&bed, part)[0].clone());
        assert_eq!(wire.matches("content-length: 0\r\n").count(), 1, "{wire}");
    }
}

#[test]
fn an_unreadable_token_reply_keeps_the_saved_token() {
    let (bed, sp) = bed();
    bed.core.config.set("spotify_access_token", "made-up-old".into()).unwrap();
    bed.net.on_bytes("api/token", 200, b"<html>captive portal</html>");
    assert_eq!(said(sp.devices()), "Spotify sign-in answered 200. Try again shortly.");
    assert_eq!(bed.core.config.str("spotify_access_token"), "made-up-old");
    assert!(sent(&bed, "devices").is_empty());
}
