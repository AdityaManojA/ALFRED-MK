//! Volume, mute, mic mute (CoreAudio) and player volumes.
use alfred_core::{Res, bail};
use objc2_core_audio::{
    kAudioDevicePropertyMute as MUTE, kAudioDevicePropertyVolumeScalar as VOLUME,
    kAudioHardwarePropertyDefaultInputDevice as DEFAULT_INPUT,
    kAudioHardwarePropertyDefaultOutputDevice as DEFAULT_OUTPUT, kAudioObjectPropertyScopeGlobal as GLOBAL,
    kAudioObjectPropertyScopeInput as INPUT, kAudioObjectPropertyScopeOutput as OUTPUT,
};

use crate::MacPlatform;

const SYSTEM: u32 = 1; // kAudioObjectSystemObject
/// kAudioHardwareServiceDeviceProperty_VirtualMainVolume: the slider in the menu bar, also for
/// devices that have a volume per channel only.
const MAIN_VOLUME: u32 = u32::from_be_bytes(*b"vmvc");

/// Only these two expose a scriptable volume: name, bundle id, and the scripts, which hold no
/// user text.
pub(crate) const PLAYERS: [(&str, &str, &str, &str); 2] = [
    (
        "Spotify",
        "com.spotify.client",
        r#"tell application "Spotify" to get sound volume"#,
        "on run argv\ntell application \"Spotify\" to set sound volume to (item 1 of argv as integer)\nend run",
    ),
    (
        "Music",
        "com.apple.Music",
        r#"tell application "Music" to get sound volume"#,
        "on run argv\ntell application \"Music\" to set sound volume to (item 1 of argv as integer)\nend run",
    ),
];

impl MacPlatform {
    fn audio_u32(&self, object: u32, property: u32, scope: u32) -> Option<u32> {
        self.os.audio_get(object, property, scope).map(u32::from_ne_bytes)
    }
    fn audio_f32(&self, object: u32, property: u32, scope: u32) -> Option<f32> {
        self.os.audio_get(object, property, scope).map(f32::from_ne_bytes)
    }
    fn device(&self, which: u32) -> Option<u32> {
        self.audio_u32(SYSTEM, which, GLOBAL).filter(|d| *d != 0)
    }

    /// None when the output device has no volume control.
    pub(crate) fn get_volume(&self) -> Option<u8> {
        let level = self.audio_f32(self.device(DEFAULT_OUTPUT)?, MAIN_VOLUME, OUTPUT)?;
        Some((level * 100.0).round().clamp(0.0, 100.0) as u8)
    }

    pub(crate) fn set_volume(&self, percent: u8) -> Res<()> {
        let level = f32::from(percent.min(100)) / 100.0;
        let set = |d| self.os.audio_set(d, MAIN_VOLUME, OUTPUT, level.to_ne_bytes());
        if !self.device(DEFAULT_OUTPUT).is_some_and(set) {
            bail!("I could not change the volume.");
        }
        Ok(())
    }

    pub(crate) fn set_output_muted(&self, muted: bool) -> Res<()> {
        let set = |d| self.os.audio_set(d, MUTE, OUTPUT, u32::from(muted).to_ne_bytes());
        if !self.device(DEFAULT_OUTPUT).is_some_and(set) {
            bail!("I could not change the mute.");
        }
        Ok(())
    }

    /// Default input muted, or its volume at zero.
    pub(crate) fn mic_muted(&self) -> Option<bool> {
        let mic = self.device(DEFAULT_INPUT)?;
        let muted = self.audio_u32(mic, MUTE, INPUT);
        if muted == Some(1) {
            return Some(true);
        }
        match self.audio_f32(mic, VOLUME, INPUT) {
            Some(level) => Some(level < 0.005),
            None => muted.map(|_| false), // many USB mics: a mute switch, no volume
        }
    }

    pub(crate) fn media_volumes(&self) -> Vec<(String, u8)> {
        let running = PLAYERS.iter().filter(|p| self.os.is_running(p.1));
        running
            .filter_map(|(name, _, get, _)| {
                let r = self.proc().osascript(get, &[], 3.0);
                let level = r.ok().then(|| r.text().trim().parse::<u8>().ok())??;
                Some((name.to_string(), level))
            })
            .collect()
    }

    pub(crate) fn set_media_volume(&self, app: &str, percent: u8) -> Res<()> {
        let Some((name, bundle, _, set)) = PLAYERS.iter().find(|p| p.0.eq_ignore_ascii_case(app.trim()))
        else {
            bail!("I cannot set the volume of {}.", app.trim())
        };
        if self.os.is_running(bundle) {
            // scripting a player that is not running would launch it
            let fail = format!("I could not change the {name} volume.");
            self.osa(set, &[&percent.min(100).to_string()], &fail)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::native::Native;

    use super::*;
    use crate::testing::{EVIL, Rig};

    #[test]
    fn output_volume_and_mute_start_no_process() {
        let r = Rig::new();
        assert_eq!(r.p().get_volume(), None); // no output device
        assert_eq!(r.p().set_volume(10).unwrap_err().say, "I could not change the volume.");
        assert_eq!(r.p().set_output_muted(true).unwrap_err().say, "I could not change the mute.");
        r.os.audio(SYSTEM, DEFAULT_OUTPUT, 76u32.to_ne_bytes());
        assert_eq!(r.p().get_volume(), None); // a device without a volume control
        r.os.audio(76, MAIN_VOLUME, 0.37f32.to_ne_bytes());
        r.os.audio(76, MUTE, 0u32.to_ne_bytes());
        assert_eq!(r.p().get_volume(), Some(37));
        r.p().set_volume(140).unwrap();
        assert_eq!(r.p().get_volume(), Some(100));
        r.p().set_output_muted(true).unwrap();
        assert_eq!(r.os.audio_get(76, MUTE, OUTPUT), Some(1u32.to_ne_bytes()));
        r.p().set_output_muted(false).unwrap(); // really unmutes
        assert_eq!(r.os.audio_get(76, MUTE, OUTPUT), Some(0u32.to_ne_bytes()));
        assert!(r.bed.proc.argvs().is_empty());
    }

    #[test]
    fn mic_mute_reads_switch_and_level() {
        for (device, mute, level, expected) in [
            (55u32, Some(0u32), Some(0.8f32), Some(false)),
            (55, Some(1), Some(0.8), Some(true)),
            (55, None, Some(0.0), Some(true)),
            (55, None, Some(0.5), Some(false)),
            (55, Some(0), None, Some(false)),
            (55, None, None, None),
            (0, Some(0), Some(0.5), None),
        ] {
            let r = Rig::new();
            assert_eq!(r.p().mic_muted(), None);
            r.os.audio(SYSTEM, DEFAULT_INPUT, device.to_ne_bytes());
            if let Some(m) = mute {
                r.os.audio(device, MUTE, m.to_ne_bytes());
            }
            if let Some(l) = level {
                r.os.audio(device, VOLUME, l.to_ne_bytes());
            }
            assert_eq!(r.p().mic_muted(), expected);
            assert!(r.bed.proc.argvs().is_empty());
        }
    }

    #[test]
    fn a_player_that_is_not_running_is_left_alone() {
        let r = Rig::new();
        assert!(r.p().media_volumes().is_empty());
        r.p().set_media_volume("Spotify", 30).unwrap();
        r.p().set_media_volume("music", 30).unwrap();
        assert!(r.bed.proc.argvs().is_empty());
    }

    #[test]
    fn player_volumes() {
        let r = Rig::new();
        r.os.bundles.lock().push("com.spotify.client");
        r.bed.proc.on(&["osascript", "-"], "80\n");
        assert_eq!(r.p().media_volumes(), [("Spotify".to_string(), 80)]);
        r.p().set_media_volume("spotify", 24).unwrap();
        assert_eq!(r.bed.proc.argvs(), [vec!["osascript", "-"], vec!["osascript", "-", "24"]]);
        let scripts = r.scripts();
        assert_eq!(scripts[0], "tell application \"Spotify\" to get sound volume");
        assert!(scripts[1].contains("\"Spotify\" to set sound volume to (item 1 of argv"));
        assert_eq!(r.p().set_media_volume("VLC", 10).unwrap_err().say, "I cannot set the volume of VLC.");
        assert!(r.p().set_media_volume(EVIL, 10).is_err() && r.scripts().len() == 2);
        r.bed.proc.on(&["osascript", "-"], "missing value\n");
        assert!(r.p().media_volumes().is_empty());
        r.bed.proc.on_result(&["osascript", "-"], 1, "", "boom");
        assert!(r.p().media_volumes().is_empty());
        let e = r.p().set_media_volume("Spotify", 10).unwrap_err();
        assert_eq!(e.say, "I could not change the Spotify volume.");
    }
}
