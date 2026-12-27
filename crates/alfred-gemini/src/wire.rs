//! Setup and message JSON, both directions. Pure. The mix of camelCase and snake_case is what
//! google-genai sends; RUST_CONTRACTS.md section 6.2 pins it.
use std::sync::LazyLock;

use alfred_core::link::{ClientMsg, LinkSetup, ServerEvent, ToolCall};
use alfred_core::text::{pcm_bytes, pcm_from_bytes};
use alfred_core::{Map, Value, json};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use regex::Regex;

static CONTROL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<ctrl\d+>|[\x00-\x08\x0b-\x1f\x7f]").expect("a constant pattern"));

/// Proactive audio only exists on v1alpha; everything else runs on the stable surface.
pub fn api_version(s: &LinkSetup) -> &'static str {
    if s.tier == 0 && s.proactive_audio { "v1alpha" } else { "v1beta" }
}

/// The first message of a connection.
pub fn setup(s: &LinkSetup) -> Value {
    let mut generation = json!({"responseModalities": ["AUDIO"]});
    let resolution = s.media_resolution.to_lowercase();
    if s.tier < 2 && matches!(resolution.as_str(), "low" | "medium" | "high") {
        generation["mediaResolution"] = format!("MEDIA_RESOLUTION_{}", resolution.to_uppercase()).into();
    }
    generation["speechConfig"] = json!({"voice_config": {"prebuilt_voice_config": {"voice_name": s.voice}}});
    // MINIMAL: the server default still thinks aloud on plain questions.
    generation["thinkingConfig"] =
        if s.thinking { json!({"thinking_budget": -1}) } else { json!({"thinking_level": "MINIMAL"}) };

    let mut out = json!({
        "model": s.model,
        "generationConfig": generation,
        "systemInstruction": {"parts": [{"text": s.system_prompt}], "role": "user"},
    });
    if !s.tools.is_empty() {
        out["tools"] = json!([{"functionDeclarations": s.tools}]);
    }
    out["sessionResumption"] = match &s.resume_handle {
        Some(handle) => json!({"handle": handle}),
        None => json!({}),
    };
    out["inputAudioTranscription"] = match &s.language {
        Some(code) if s.tier == 0 => json!({"languageCodes": [code]}), // refused: the next tier has none
        _ => json!({}),
    };
    out["outputAudioTranscription"] = json!({});
    let tuning = &s.turn_tuning;
    if s.tier < 2 && tuning.enabled {
        let mut detect = Map::new();
        for (key, prefix, level) in [
            ("start_of_speech_sensitivity", "START", &tuning.start_sensitivity),
            ("end_of_speech_sensitivity", "END", &tuning.end_sensitivity),
        ] {
            let level = level.to_uppercase();
            if level == "HIGH" || level == "LOW" {
                detect.insert(key.into(), format!("{prefix}_SENSITIVITY_{level}").into());
            }
        }
        detect.insert("prefix_padding_ms".into(), tuning.prefix_ms.into());
        detect.insert("silence_duration_ms".into(), tuning.silence_ms.into());
        out["realtimeInputConfig"] = json!({"automatic_activity_detection": detect});
    }
    out["contextWindowCompression"] = json!({"sliding_window": {}});
    if api_version(s) == "v1alpha" {
        out["proactivity"] = json!({"proactive_audio": true});
    }
    json!({"setup": out})
}

/// One client message. Close has no JSON (it is a close frame) and gives Null.
pub fn client(msg: &ClientMsg) -> Value {
    let turn = |parts: Value| json!({"client_content": {"turns": [{"parts": parts, "role": "user"}], "turnComplete": true}});
    match msg {
        // audio, never media_chunks: the server closes with 1007 on the old field.
        ClientMsg::Audio(pcm) => json!({"realtime_input": {
            "audio": {"data": STANDARD.encode(pcm_bytes(pcm)), "mime_type": "audio/pcm"}}}),
        ClientMsg::AudioEnd => json!({"realtime_input": {"audioStreamEnd": true}}),
        ClientMsg::Text(text) => turn(json!([{"text": text}])),
        ClientMsg::History(turns) => json!({"client_content": {"turns": turns, "turnComplete": false}}),
        ClientMsg::Frame(jpeg) => json!({"realtime_input": {
            "video": {"data": STANDARD.encode(jpeg), "mime_type": "image/jpeg"}}}),
        ClientMsg::Image { jpeg, note } => turn(json!([
            {"inlineData": {"data": STANDARD.encode(jpeg), "mime_type": "image/jpeg"}},
            {"text": note},
        ])),
        ClientMsg::ToolResponse { id, name, text, failed, scheduling } => {
            let mut reply = Map::new();
            if let Some(s) = scheduling {
                reply.insert("scheduling".into(), (*s).into());
            }
            reply.insert("id".into(), id.as_str().into());
            reply.insert("name".into(), name.as_str().into());
            reply.insert(
                "response".into(),
                if *failed { json!({"error": text}) } else { json!({"result": text}) },
            );
            json!({"tool_response": {"functionResponses": [reply]}})
        }
        ClientMsg::Close => Value::Null,
    }
}

fn is_true(v: &Value) -> bool {
    v.as_bool() == Some(true)
}
fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}
fn items(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}
/// Standard or url-safe base64, padded or not.
pub fn audio(data: &str) -> Vec<i16> {
    let plain = data.trim_end_matches('=').replace('-', "+").replace('_', "/");
    match STANDARD_NO_PAD.decode(plain) {
        Ok(bytes) => pcm_from_bytes(&bytes),
        Err(e) => {
            log::warn!("an audio part could not be decoded: {e}");
            vec![]
        }
    }
}
/// "50s", "1.5s" or a bare number.
fn seconds(v: &Value) -> f64 {
    let n = match v {
        Value::String(s) => s.trim().trim_end_matches('s').parse().unwrap_or(0.0),
        other => other.as_f64().unwrap_or(0.0),
    };
    if n.is_finite() { n } else { 0.0 }
}

/// One server message as events, in the order the session must see them.
pub fn parse(msg: &Value) -> Vec<ServerEvent> {
    let mut out = vec![];
    let update = &msg["sessionResumptionUpdate"];
    if is_true(&update["resumable"])
        && let Some(handle) = update["newHandle"].as_str().filter(|h| !h.is_empty())
    {
        out.push(ServerEvent::Resumable(handle.into()));
    }
    let content = &msg["serverContent"];
    for part in items(&content["modelTurn"]["parts"]).iter().filter(|p| !is_true(&p["thought"])) {
        let pcm = audio(part["inlineData"]["data"].as_str().unwrap_or_default());
        if !pcm.is_empty() {
            out.push(ServerEvent::Audio(pcm));
        }
    }
    let transcript = |key: &str| {
        let said = CONTROL.replace_all(content[key]["text"].as_str().unwrap_or_default(), "").into_owned();
        Some(said).filter(|t| !t.is_empty())
    };
    out.extend(transcript("inputTranscription").map(ServerEvent::InputText));
    out.extend(transcript("outputTranscription").map(ServerEvent::OutputText));
    if is_true(&content["interrupted"]) {
        out.push(ServerEvent::Interrupted);
    }
    let calls = items(&msg["toolCall"]["functionCalls"]);
    if !calls.is_empty() {
        let call = |c: &Value| ToolCall {
            id: text(&c["id"]),
            name: text(&c["name"]),
            args: c["args"].as_object().cloned().unwrap_or_default(),
        };
        out.push(ServerEvent::ToolCalls(calls.iter().map(call).collect()));
    }
    let ids = items(&msg["toolCallCancellation"]["ids"]);
    if !ids.is_empty() {
        out.push(ServerEvent::ToolCancel(ids.iter().map(text).collect()));
    }
    if is_true(&content["generationComplete"]) {
        out.push(ServerEvent::GenerationDone);
    }
    if is_true(&content["turnComplete"]) {
        out.push(ServerEvent::TurnDone);
    }
    if let Some(away) = msg.get("goAway").filter(|v| !v.is_null()) {
        out.push(ServerEvent::GoAway { time_left_s: seconds(&away["timeLeft"]) });
    }
    out
}

/// The token counts of a usageMetadata, for the log. The live link and one-shot calls name the output differently.
pub fn usage(meta: &Value) -> String {
    let n = |key: &str| meta[key].as_u64().unwrap_or(0);
    let audio = |key: &str| -> u64 {
        let of = items(&meta[key]).iter().filter(|d| d["modality"] == "AUDIO");
        of.filter_map(|d| d["tokenCount"].as_u64()).sum()
    };
    format!(
        "prompt={} audio_in={} cached={} thoughts={} output={} audio_out={} total={}",
        n("promptTokenCount"),
        audio("promptTokensDetails"),
        n("cachedContentTokenCount"),
        n("thoughtsTokenCount"),
        n("responseTokenCount") + n("candidatesTokenCount"),
        audio("responseTokensDetails") + audio("candidatesTokensDetails"),
        n("totalTokenCount"),
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use alfred_core::config::TurnTuning;
    use alfred_core::link::LIVE_MODEL;

    /// Everything on, as in the captured example of RUST_CONTRACTS.md 6.2.
    pub(crate) fn full() -> LinkSetup {
        LinkSetup {
            api_key: "k".into(),
            system_prompt: "SYS".into(),
            tools: vec![json!({"name": "t", "description": "d",
                "parameters": {"type": "OBJECT", "properties": {}, "required": []}, "behavior": "NON_BLOCKING"})],
            voice: "Charon".into(),
            model: LIVE_MODEL.into(),
            resume_handle: Some("H".into()),
            thinking: false,
            tier: 0,
            proactive_audio: true,
            media_resolution: "medium".into(),
            turn_tuning: TurnTuning {
                enabled: true,
                silence_ms: 550,
                prefix_ms: 150,
                end_sensitivity: "high".into(),
                start_sensitivity: "default".into(),
            },
            language: None,
        }
    }
    fn captured() -> Value {
        json!({"setup":{"model":"models/gemini-3.1-flash-live-preview",
         "generationConfig":{"responseModalities":["AUDIO"],"mediaResolution":"MEDIA_RESOLUTION_MEDIUM",
          "speechConfig":{"voice_config":{"prebuilt_voice_config":{"voice_name":"Charon"}}},
          "thinkingConfig":{"thinking_level":"MINIMAL"}},
         "systemInstruction":{"parts":[{"text":"SYS"}],"role":"user"},
         "tools":[{"functionDeclarations":[{"name":"t","description":"d",
           "parameters":{"type":"OBJECT","properties":{},"required":[]},"behavior":"NON_BLOCKING"}]}],
         "sessionResumption":{"handle":"H"},
         "inputAudioTranscription":{},"outputAudioTranscription":{},
         "realtimeInputConfig":{"automatic_activity_detection":{
           "end_of_speech_sensitivity":"END_SENSITIVITY_HIGH","prefix_padding_ms":150,"silence_duration_ms":550}},
         "contextWindowCompression":{"sliding_window":{}},
         "proactivity":{"proactive_audio":true}}})
    }
    fn without(mut v: Value, keys: &[&str]) -> Value {
        for k in keys {
            v["setup"].as_object_mut().unwrap().shift_remove(*k).unwrap();
        }
        v
    }

    #[test]
    fn setup_per_tier() {
        let tier = |tier| LinkSetup { tier, ..full() };
        assert_eq!(setup(&tier(0)).to_string(), captured().to_string()); // byte for byte
        assert_eq!(setup(&tier(1)), without(captured(), &["proactivity"]));
        let mut bare = without(captured(), &["proactivity", "realtimeInputConfig"]);
        bare["setup"]["generationConfig"].as_object_mut().unwrap().shift_remove("mediaResolution");
        assert_eq!(setup(&tier(2)), bare);
        let hint = |tier| setup(&LinkSetup { tier, language: Some("hi".into()), ..full() });
        assert_eq!(hint(0)["setup"]["inputAudioTranscription"], json!({"languageCodes": ["hi"]}));
        assert_eq!(hint(1), setup(&tier(1)), "a server that refuses the hint gets none");
        let quiet = LinkSetup { proactive_audio: false, ..full() };
        assert_eq!(setup(&quiet), without(captured(), &["proactivity"]));
        assert_eq!(
            [api_version(&tier(0)), api_version(&tier(1)), api_version(&quiet)],
            ["v1alpha", "v1beta", "v1beta"]
        );
    }

    #[test]
    fn setup_options() {
        let mut s = LinkSetup {
            thinking: true,
            voice: "Kore".into(),
            media_resolution: "default".into(),
            tools: vec![],
            resume_handle: None,
            ..full()
        };
        s.turn_tuning.enabled = false;
        let mut want = without(captured(), &["tools", "realtimeInputConfig"]);
        want["setup"]["generationConfig"] = json!({"responseModalities": ["AUDIO"],
            "speechConfig": {"voice_config": {"prebuilt_voice_config": {"voice_name": "Kore"}}},
            "thinkingConfig": {"thinking_budget": -1}});
        want["setup"]["sessionResumption"] = json!({});
        assert_eq!(setup(&s), want);

        let mut s = full();
        s.turn_tuning.start_sensitivity = "low".into();
        s.turn_tuning.end_sensitivity = "default".into();
        assert_eq!(
            setup(&s)["setup"]["realtimeInputConfig"]["automatic_activity_detection"],
            json!({"start_of_speech_sensitivity": "START_SENSITIVITY_LOW",
                   "prefix_padding_ms": 150, "silence_duration_ms": 550})
        );
    }

    #[test]
    fn client_messages() {
        let reply = |scheduling, failed| ClientMsg::ToolResponse {
            id: "1".into(),
            name: "t".into(),
            text: "ok".into(),
            failed,
            scheduling,
        };
        let note = "note".to_owned();
        for (msg, want) in [
            (
                ClientMsg::Audio(vec![1, -2]),
                r#"{"realtime_input":{"audio":{"data":"AQD+/w==","mime_type":"audio/pcm"}}}"#,
            ),
            (
                ClientMsg::Frame(b"jpg".to_vec()),
                r#"{"realtime_input":{"video":{"data":"anBn","mime_type":"image/jpeg"}}}"#,
            ),
            (ClientMsg::AudioEnd, r#"{"realtime_input":{"audioStreamEnd":true}}"#),
            (
                ClientMsg::Text("hi".into()),
                r#"{"client_content":{"turns":[{"parts":[{"text":"hi"}],"role":"user"}],"turnComplete":true}}"#,
            ),
            (
                ClientMsg::History(vec![json!({"role": "model", "parts": [{"text": "yes"}]})]),
                r#"{"client_content":{"turns":[{"role":"model","parts":[{"text":"yes"}]}],"turnComplete":false}}"#,
            ),
            (
                ClientMsg::Image { jpeg: b"jpg".to_vec(), note },
                r#"{"client_content":{"turns":[{"parts":[{"inlineData":{"data":"anBn","mime_type":"image/jpeg"}},{"text":"note"}],"role":"user"}],"turnComplete":true}}"#,
            ),
            (
                reply(Some("SILENT"), false),
                r#"{"tool_response":{"functionResponses":[{"scheduling":"SILENT","id":"1","name":"t","response":{"result":"ok"}}]}}"#,
            ),
            (
                reply(None, false),
                r#"{"tool_response":{"functionResponses":[{"id":"1","name":"t","response":{"result":"ok"}}]}}"#,
            ),
            (
                reply(None, true),
                r#"{"tool_response":{"functionResponses":[{"id":"1","name":"t","response":{"error":"ok"}}]}}"#,
            ),
            (ClientMsg::Close, "null"),
        ] {
            assert_eq!(client(&msg).to_string(), want);
        }
    }

    #[test]
    fn parse_covers_every_event_in_order() {
        let msg = json!({
            "goAway": {"timeLeft": "42s"},
            "toolCallCancellation": {"ids": ["c0"]},
            "toolCall": {"functionCalls": [
                {"id": "c1", "name": "calculate", "args": {"q": "2+2"}}, {"name": "system_status"}]},
            "serverContent": {
                "modelTurn": {"parts": [
                    {"inlineData": {"data": "AQD+/w=="}},
                    {"inlineData": {"data": "AQD-_w"}},
                    {"inlineData": {"data": "AQD+/w=="}, "thought": true},
                    {"text": "thinking"}]},
                "inputTranscription": {"text": "what is<ctrl46> two plus two"},
                "outputTranscription": {"text": "Four.\u{0}"},
                "interrupted": true, "generationComplete": true, "turnComplete": true},
            "sessionResumptionUpdate": {"resumable": true, "newHandle": "h2"},
        });
        let args = json!({"q": "2+2"}).as_object().unwrap().clone();
        assert_eq!(
            parse(&msg),
            [
                ServerEvent::Resumable("h2".into()),
                ServerEvent::Audio(vec![1, -2]),
                ServerEvent::Audio(vec![1, -2]), // url-safe, no padding
                ServerEvent::InputText("what is two plus two".into()),
                ServerEvent::OutputText("Four.".into()),
                ServerEvent::Interrupted,
                ServerEvent::ToolCalls(vec![
                    ToolCall { id: "c1".into(), name: "calculate".into(), args },
                    ToolCall { id: "".into(), name: "system_status".into(), args: Map::new() },
                ]),
                ServerEvent::ToolCancel(vec!["c0".into()]),
                ServerEvent::GenerationDone,
                ServerEvent::TurnDone,
                ServerEvent::GoAway { time_left_s: 42.0 },
            ]
        );
    }

    #[test]
    fn usage_reads_both_forms() {
        let live = json!({"promptTokenCount": 900, "cachedContentTokenCount": 100, "responseTokenCount": 40,
            "promptTokensDetails": [{"modality": "TEXT", "tokenCount": 850}, {"modality": "AUDIO", "tokenCount": 50}],
            "responseTokensDetails": [{"modality": "AUDIO", "tokenCount": 40}], "totalTokenCount": 940});
        let want = "prompt=900 audio_in=50 cached=100 thoughts=0 output=40 audio_out=40 total=940";
        assert_eq!(usage(&live), want);
        let rest = json!({"promptTokenCount": 9, "thoughtsTokenCount": 5, "candidatesTokenCount": 3, "totalTokenCount": 17});
        let want = "prompt=9 audio_in=0 cached=0 thoughts=5 output=3 audio_out=0 total=17";
        assert_eq!(usage(&rest), want);
    }

    #[test]
    fn parse_edges() {
        for quiet in [
            json!({}),
            json!([1]),
            json!({"setupComplete": {}}),
            json!({"sessionResumptionUpdate": {"resumable": false, "newHandle": "h"}}),
            json!({"sessionResumptionUpdate": {"resumable": true, "newHandle": ""}}),
            json!({"serverContent": {"outputTranscription": {"text": null}, "turnComplete": false}}),
            json!({"serverContent": {"modelTurn": {"parts": [{"inlineData": {"data": "!!"}}]}}}),
        ] {
            assert_eq!(parse(&quiet), [], "{quiet}");
        }
        for (left, want) in [
            (json!({}), 0.0),
            (json!({"timeLeft": 7}), 7.0),
            (json!({"timeLeft": "1.5s"}), 1.5),
            (json!({"timeLeft": "soon"}), 0.0),
        ] {
            assert_eq!(parse(&json!({"goAway": left})), [ServerEvent::GoAway { time_left_s: want }]);
        }
    }
}
