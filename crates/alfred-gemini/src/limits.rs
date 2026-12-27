//! How long a model rests after a refusal, and what the user hears about it. Pure.
use std::sync::LazyLock;

use alfred_core::Value;
use alfred_core::services::{DAY_IS_OVER, KeyCheck};
use regex::Regex;

/// A 429 that names no delay, and a model that is gone.
pub const COOLDOWN_S: f64 = 300.0;
/// An overloaded model: twice as long each time, until it answers again.
const BUSY_S: f64 = 20.0;
const BUSY_CAP_S: f64 = 160.0;
/// The shortest and longest rest a server's own delay can cause.
const DELAY_S: (f64, f64) = (2.0, 3600.0);
const DAY_S: f64 = 86_400.0;
/// Midnight in California. shortcut: standard time only, so an hour late in summer; use a time zone
/// table if that hour matters.
const RESET_UTC_S: f64 = 8.0 * 3600.0;

static DELAY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(?:"retryDelay":\s*"|retry in )(\d+(?:\.\d+)?)\s*s"#).expect("a constant pattern")
});
static DAILY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""quotaId":\s*"[^"]*PerDay"#).expect("a constant pattern"));

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Why {
    Quota,
    /// The quota of the day.
    Day,
    Busy,
    /// It took all its time: the model hangs, or the connection does.
    Hung,
    Gone,
}
/// Seconds until the quotas of the day are fresh.
pub fn until_reset(unix: f64) -> f64 {
    DAY_S - (unix - RESET_UTC_S).rem_euclid(DAY_S)
}
/// Why the model must rest and for how long; None: this error says nothing about the next call.
/// `strikes`: how often in a row it was overloaded before.
pub fn rest_for(status: u16, body: &str, strikes: i32, unix: f64) -> Option<(Why, f64)> {
    if status == 429 || body.contains("RESOURCE_EXHAUSTED") {
        if DAILY.is_match(body) {
            return Some((Why::Day, until_reset(unix)));
        }
        let delay = DELAY.captures(body).and_then(|c| c[1].parse::<f64>().ok());
        return Some((Why::Quota, delay.map_or(COOLDOWN_S, |s| (s + 1.0).clamp(DELAY_S.0, DELAY_S.1))));
    }
    if status == 404 || body.contains("no longer available") {
        return Some((Why::Gone, COOLDOWN_S));
    }
    (status == 503).then(|| (Why::Busy, (BUSY_S * 2f64.powi(strikes.min(10))).min(BUSY_CAP_S)))
}

/// The quotas a refusal names, and the delay it asks for.
pub fn refusal(body: &str) -> (Vec<String>, Option<String>) {
    let reply: Value = serde_json::from_str(body).unwrap_or_default();
    let details = reply["error"]["details"].as_array().map_or(&[][..], Vec::as_slice);
    let violations = details.iter().filter_map(|d| d["violations"].as_array()).flatten();
    let quotas = violations.filter_map(|v| v["quotaId"].as_str().map(str::to_owned)).collect();
    (quotas, details.iter().find_map(|d| d["retryDelay"].as_str().map(str::to_owned)))
}

/// What the answer to a small call says about the key it was made with.
pub fn key_check(status: u16, body: &str) -> KeyCheck {
    let about_key = ["API_KEY", "API key"].iter().any(|w| body.contains(w));
    match status {
        200..400 => KeyCheck::Works,
        401 | 403 => KeyCheck::Wrong,
        400 if about_key => KeyCheck::Wrong,
        429 => KeyCheck::QuotaUsedUp,
        _ => KeyCheck::NoAnswer,
    }
}

/// `clock`: the local time at which it is over.
pub fn sentence(why: Why, left_s: f64, clock: &str) -> String {
    let wait = match (left_s / 60.0).round() {
        m if m <= 1.0 => "in a minute".to_owned(),
        m if m > 90.0 => format!("around {clock}"),
        m => format!("in about {m} minutes"),
    };
    match why {
        Why::Day => format!("{DAY_IS_OVER}. It comes back around {clock}."),
        Why::Busy => format!("Gemini is overloaded right now. Try again {wait}."),
        Why::Hung => format!("Gemini is not answering right now. Try again {wait}."),
        Why::Quota | Why::Gone => format!("The Gemini quota is used up for the moment. Try again {wait}."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_tells_a_wrong_key_from_a_used_up_one() {
        for (status, body, want) in [
            (200, "{}", KeyCheck::Works),
            (400, "API key not valid. Please pass a valid API key.", KeyCheck::Wrong),
            (400, "User location is not supported for the API use.", KeyCheck::NoAnswer),
            (403, "Your API key was reported as leaked.", KeyCheck::Wrong),
            (429, "RESOURCE_EXHAUSTED", KeyCheck::QuotaUsedUp),
            (503, "", KeyCheck::NoAnswer),
        ] {
            assert_eq!(key_check(status, body), want, "{status} {body}");
        }
    }

    #[test]
    fn a_refusal_rests_as_long_as_it_says() {
        let day = r#"{"error": {"details": [{"violations": [{"quotaId": "GenerateRequestsPerDayPerProjectPerModel-FreeTier"}]}, {"retryDelay": "12s"}]}}"#;
        let minute = r#"{"error": {"details": [{"violations": [{"quotaId": "GenerateRequestsPerMinute"}]}, {"retryDelay": "12.5s"}]}}"#;
        let noon = 20_000.0 * DAY_S + 12.0 * 3600.0;
        for (status, body, strikes, want) in [
            (429, minute, 0, Some((Why::Quota, 13.5))),
            (429, "Please retry in 0.2s.", 0, Some((Why::Quota, 2.0))),
            (429, "retry in 99999s", 0, Some((Why::Quota, 3600.0))),
            (429, "{}", 0, Some((Why::Quota, 300.0))),
            (429, day, 0, Some((Why::Day, 20.0 * 3600.0))),
            (503, "{}", 0, Some((Why::Busy, 20.0))),
            (503, "{}", 2, Some((Why::Busy, 80.0))),
            (503, "{}", 9, Some((Why::Busy, 160.0))),
            (404, "", 0, Some((Why::Gone, 300.0))),
            (400, "bad", 0, None),
            (504, "retry in 5s", 0, None),
        ] {
            assert_eq!(rest_for(status, body, strikes, noon), want, "{status} {body}");
        }
        assert_eq!(refusal(minute), (vec!["GenerateRequestsPerMinute".into()], Some("12.5s".into())));
        assert_eq!(refusal("not json"), (vec![], None));
    }
}
