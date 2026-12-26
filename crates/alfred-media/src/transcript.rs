//! Video transcripts.
use alfred_core::net::Req;
use alfred_core::store::JsonExt;
use alfred_core::{Core, Res, Value, text, user};

use crate::video::{NO_YTDLP, ytdlp};

const LANGS: [&str; 12] = ["en", "tr", "de", "fr", "es", "it", "pt", "ru", "ja", "ko", "ar", "zh"];

/// The json3 address of the best track. A track in the spoken language comes first: YouTube also
/// lists a machine translation into every other language.
fn track(info: &Value) -> Option<&str> {
    fn url(tracks: &Value) -> Option<&str> {
        let found = tracks.as_array()?.iter().find(|f| f.s("ext") == "json3")?;
        Some(found.s("url")).filter(|u| !u.is_empty())
    }
    let (manual, auto) = (&info["subtitles"], &info["automatic_captions"]);
    let original = |lang: &str| url(&auto[format!("{lang}-orig")]);
    LANGS
        .iter()
        .find_map(|l| url(&manual[*l]).or_else(|| original(l)))
        .or_else(|| url(&auto[info.s("language")]))
        .or_else(|| manual.as_object()?.values().find_map(url))
        .or_else(|| LANGS.iter().find_map(|l| url(&auto[*l])))
        .or_else(|| auto.as_object()?.values().find_map(url))
}

fn words(json3: &Value) -> String {
    let events = json3["events"].as_array().into_iter().flatten();
    let parts: Vec<String> = events
        .filter_map(|e| e["segs"].as_array())
        .map(|segs| segs.iter().map(|s| s.s("utf8")).collect())
        .collect();
    text::squeeze(&parts.join(" "))
}

/// The spoken text of a YouTube video, "" when its track is empty. Blocks.
pub(crate) fn read(core: &Core, address: &str) -> Res<String> {
    let failed = || user!("I could not get a transcript for that video.");
    let info = ytdlp(core, &["--ignore-no-formats-error"], address)
        .map_err(|e| if e.say == NO_YTDLP { e } else { failed() })?;
    let url = track(&info).ok_or_else(failed)?;
    let data = core.net.json(&Req::get(url).timeout(20.0)).map_err(|_| failed())?;
    Ok(words(&data))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::json;
    use alfred_core::testkit::TestBed;

    fn t(url: &str) -> Value {
        json!([{"ext": "vtt", "url": "https://no"}, {"ext": "json3", "url": url}])
    }

    #[test]
    fn the_spoken_language_beats_a_translation() {
        let auto = json!({"en": t("translated"), "tr": t("tr"), "tr-orig": t("spoken")});
        assert_eq!(track(&json!({"automatic_captions": auto})), Some("spoken"));
        let manual = json!({"live_chat": [{"ext": "json", "url": "chat"}], "tr": t("typed")});
        assert_eq!(track(&json!({"subtitles": manual, "automatic_captions": auto})), Some("typed"));
        let hindi = json!({"en": t("translated"), "hi": t("hindi")});
        assert_eq!(track(&json!({"automatic_captions": hindi, "language": "hi"})), Some("hindi"));
        assert_eq!(track(&json!({"automatic_captions": hindi})), Some("translated"));
        assert_eq!(track(&json!({"subtitles": {"sv": t("only")}})), Some("only"));
        assert_eq!(track(&json!({"subtitles": {}})), None);
    }

    #[test]
    fn reads_the_track_and_reports_failure_in_a_sentence() {
        let bed = TestBed::new();
        let go = || read(&bed.core, "https://www.youtube.com/watch?v=abcdefghijk");
        let no = "I could not get a transcript for that video.";
        bed.proc.on(&["yt-dlp"], "{}");
        assert_eq!(go().unwrap_err().say, no);
        bed.proc
            .on(&["yt-dlp"], &json!({"subtitles": {"en": t("https://yt.test/timedtext?x=1")}}).to_string());
        bed.net.on_bytes("yt.test", 429, b"");
        assert_eq!(go().unwrap_err().say, no);
        bed.net.on_json(
            "yt.test",
            json!({"events": [{"tStartMs": 0}, {"segs": [{"utf8": "one"}, {"utf8": " two"}]}, {"segs": [{"utf8": "\n"}]}, {"segs": [{"utf8": "three"}]}]}),
        );
        assert_eq!(go().unwrap(), "one two three");
        bed.proc.on_result(&["yt-dlp"], 1, "", "ERROR: private");
        assert_eq!(go().unwrap_err().say, no);
        bed.proc.missing.lock().push("yt-dlp".into());
        assert_eq!(go().unwrap_err().say, NO_YTDLP);
    }
}
