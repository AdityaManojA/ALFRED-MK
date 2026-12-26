//! Ducking against the fake platform: saved state, idempotence, stale and damaged files.
use std::sync::Arc;

use alfred_core::audio::Ducker;
use alfred_core::testkit::{TestBed, rt};
use alfred_core::{AlfredError, Lifecycle, Value, json};

struct Rig {
    bed: TestBed,
    ducker: Arc<dyn Ducker>,
    lifecycles: Vec<Arc<dyn Lifecycle>>,
}
fn rig(players: &[(&str, u8)]) -> Rig {
    let mut bed = TestBed::new();
    let lifecycles = bed.install(rt(), alfred_audio::install).unwrap();
    let ducker = bed.services.ducker.need().unwrap();
    let rig = Rig { bed, ducker, lifecycles };
    rig.players(players);
    rig
}
impl Rig {
    fn players(&self, players: &[(&str, u8)]) {
        *self.bed.platform.players.lock() = players.iter().map(|(a, v)| (a.to_string(), *v)).collect();
    }
    fn write(&self, text: &str) {
        let path = self.bed.core.paths.data_file("duck_state.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    fn state(&self) -> Option<Value> {
        let text = std::fs::read(self.bed.core.paths.data_file("duck_state.json")).ok()?;
        Some(serde_json::from_slice(&text).unwrap())
    }
    fn calls(&self) -> Vec<String> {
        self.bed.platform.called()
    }
}

#[test]
fn nothing_happens_without_a_player() {
    let r = rig(&[]);
    r.ducker.duck();
    r.ducker.restore();
    assert_eq!((r.calls(), r.state()), (vec![], None));
}

#[test]
fn nothing_happens_when_switched_off_but_restore_still_works() {
    let r = rig(&[("Spotify", 80)]);
    r.bed.core.config.set("suppress_other_media", json!(false)).unwrap();
    r.ducker.duck();
    assert_eq!((r.calls(), r.state()), (vec![], None));
    r.write(r#"{"Spotify": 90}"#);
    r.ducker.restore();
    assert_eq!((r.calls(), r.state()), (vec!["set_media_volume Spotify 90".into()], None));
}

#[test]
fn lowers_once_and_saves_the_volumes() {
    let r = rig(&[("Spotify", 80), ("Music", 0)]);
    r.ducker.duck();
    r.ducker.duck();
    assert_eq!(r.calls(), ["set_media_volume Spotify 24"]);
    assert_eq!(r.state(), Some(json!({"Spotify": 80, "Music": 0})));
}

#[test]
fn lowers_nothing_when_the_volumes_cannot_be_saved() {
    let r = rig(&[("Spotify", 80)]);
    std::fs::create_dir_all(r.bed.core.paths.data_file("duck_state.json")).unwrap(); // in the way
    r.ducker.duck();
    assert_eq!(r.calls(), Vec::<String>::new());
}

#[test]
fn restore_is_idempotent_and_ducking_works_again() {
    let r = rig(&[("Spotify", 80)]);
    r.ducker.duck();
    r.ducker.restore();
    r.ducker.restore();
    assert_eq!(r.calls(), ["set_media_volume Spotify 24", "set_media_volume Spotify 80"]);
    assert_eq!(r.state(), None);
    r.ducker.duck();
    assert_eq!(r.state(), Some(json!({"Spotify": 80})));
}

#[test]
fn a_stale_file_is_restored_at_start() {
    let r = rig(&[("Spotify", 21)]); // Music has been quit: setting it would launch it
    r.write(r#"{"Spotify": 70.0, "Music": 55, "junk": "x"}"#);
    r.lifecycles[0].start();
    assert_eq!((r.calls(), r.state()), (vec!["set_media_volume Spotify 70".into()], None));
}

#[test]
fn quitting_while_ducked_puts_the_volumes_back() {
    let r = rig(&[("Spotify", 80)]);
    r.ducker.duck();
    r.lifecycles[0].stop();
    assert_eq!(r.calls(), ["set_media_volume Spotify 24", "set_media_volume Spotify 80"]);
    assert_eq!(r.state(), None);
}

#[test]
fn ducking_over_a_stale_file_keeps_the_true_original() {
    let r = rig(&[("Spotify", 21)]);
    r.write(r#"{"Spotify": 70}"#);
    r.ducker.duck();
    assert_eq!((r.calls(), r.state()), (vec![], Some(json!({"Spotify": 70}))));
    r.ducker.restore();
    assert_eq!(r.calls(), ["set_media_volume Spotify 70"]);
}

#[test]
fn a_platform_failure_is_swallowed() {
    let r = rig(&[("Spotify", 80)]);
    *r.bed.platform.fail.lock() = Some(AlfredError::unsupported());
    r.ducker.duck();
    r.ducker.restore();
    assert_eq!(r.state(), None);
}

#[test]
fn a_damaged_file_does_not_block_ducking() {
    let r = rig(&[("Spotify", 80), ("VLC", 12)]);
    r.write(r#"{"Spotify": NaN, "VLC": 40}"#);
    r.ducker.restore();
    assert_eq!((r.calls(), r.state()), (vec![], None));
    r.write(r#"{"Spotify": "loud", "VLC": 1e9}"#);
    r.ducker.duck();
    assert_eq!(r.state(), Some(json!({"Spotify": 80, "VLC": 100})));
    assert_eq!(r.calls(), ["set_media_volume Spotify 24"]);
}
