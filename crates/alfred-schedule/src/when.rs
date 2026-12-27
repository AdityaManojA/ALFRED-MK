//! Spoken dates and times.
use std::sync::LazyLock;

use chrono::{Datelike, Duration, NaiveDateTime, Timelike};
use regex::Regex;

fn re(pattern: &str) -> Regex {
    #[allow(clippy::unwrap_used)] // literal patterns, covered by the tests
    Regex::new(pattern).unwrap()
}
static IN: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)\bin\s+(\d+)\s*(seconds?|secs?|minutes?|mins?|hours?|hrs?)\b",
        r"(?:\s*,?\s*(?:and\s+)?(\d+)\s*(minutes?|mins?|seconds?|secs?)\b)?"
    ))
});
// The trailing group stands in for Python's (?!\w); the match ends before it.
static AT: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)\b(every\s*day\s+)?at\s+(\d{1,2})(?::(\d{2}))?(?:\s*(a\.?m\.?|p\.?m\.?))?(?:\W|$)")
});
static EVERY_DAY: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\bevery\s*(?:day|morning)\b"));
static MORNING: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\bevery\s*morning\b"));
/// Days and repeats that cannot be stored from a phrase. Taking the clock time alone would fire on
/// the wrong day.
static OTHER_DAY: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)\b(?:(?:mon|tues|wednes|thurs|fri|satur|sun)days?|week(?:day|end)s?",
        r"|every\s+(?:\w+\s+(?:day|morning)s?|(?:\w+\s+)?(?:minute|hour|afternoon|evening|night|week|month|year)s?)",
        r"|next\s+(?:week|month|year)|in\s+\w+\s+(?:day|week|month|year)s?",
        r"|(?:january|february|march|april|may|june|july|august|september|october|november|december)\s+\d+",
        r"|\d+(?:st|nd|rd|th)|day\s+after\s+tomorrow|tomorrow\s+(?:afternoon|evening|night))\b"
    ))
});
// "tomorrow" is the day of the reminder at the start, after "remind me" or next to the time.
// Anywhere else it may belong to the message ("at 9 pm pack for tomorrow").
static TOMORROW_FIRST: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(^\W*|\bme\s+)tomorrow(?:\s+morning)?\b"));
static TOMORROW_LAST: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\btomorrow(?:\s+morning)?\W*$"));
static PREFIX: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^.*?\b(?:remind|tell)\s+me\s+(?:to\s+|that\s+)?"));
static LEAD: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^\s*(?:to|that)\s+"));

/// Drops a leading "remind me to" and the like.
pub(crate) fn without_prefix(text: &str) -> String {
    PREFIX.replace(text, "").into_owned()
}

/// "in N seconds/minutes/hours [and N minutes/seconds]" or "[every day | every morning | tomorrow] at H[:MM] [am|pm]"
/// gives (when, "once" | "daily", what is left of the sentence). None when no time is found or the
/// phrase names a day or repeat this cannot store.
pub(crate) fn parse_schedule(
    text: &str,
    now: NaiveDateTime,
) -> Option<(NaiveDateTime, &'static str, String)> {
    let (when, recurrence, joined) = if let Some(m) = IN.captures(text) {
        let secs = |n: &str, unit: &str| {
            let unit = match unit.chars().next()?.to_ascii_lowercase() {
                's' => 1,
                'm' => 60,
                _ => 3600,
            };
            n.parse::<i64>().ok()?.checked_mul(unit)
        };
        let mut secs_total = secs(&m[1], &m[2])?;
        if let (Some(n), Some(unit)) = (m.get(3), m.get(4)) {
            secs_total = secs_total.checked_add(secs(n.as_str(), unit.as_str())?)?;
        }
        let when = now.checked_add_signed(Duration::try_seconds(secs_total)?)?;
        let all = m.get(0)?;
        (when, "once", format!("{} {}", &text[..all.start()], &text[all.end()..]))
    } else {
        let m = AT.captures(text)?;
        if OTHER_DAY.is_match(text) {
            return None;
        }
        let mut hour: u32 = m[2].parse().ok()?;
        let minute: u32 = m.get(3).map_or(Some(0), |g| g.as_str().parse().ok())?;
        let half = m.get(4).map(|g| g.as_str().replace('.', "").to_lowercase());
        if minute > 59 || hour > 23 || (half.is_some() && !(1..=12).contains(&hour)) {
            return None;
        }
        if let Some(half) = &half {
            hour = hour % 12 + if half == "pm" { 12 } else { 0 };
        }
        if hour >= 12 && MORNING.is_match(text) {
            return None;
        }
        let end = m.get(4).or_else(|| m.get(3)).or_else(|| m.get(2))?.end();
        let (before, after) = (&text[..m.get(0)?.start()], &text[end..]);
        let joined = format!(
            "{} {}",
            TOMORROW_FIRST.replace(&TOMORROW_LAST.replace(before, ""), "$1"),
            TOMORROW_FIRST.replace(after, "$1")
        );
        if joined.to_lowercase().contains("tomorrow") {
            return None;
        }
        let tomorrow = text.to_lowercase().contains("tomorrow");
        let mut when = now.date().and_hms_opt(hour, minute, 0)?;
        if tomorrow || when <= now {
            when = when.checked_add_signed(Duration::days(1))?;
        }
        let daily = m.get(1).is_some() || EVERY_DAY.is_match(text);
        (when, if daily { "daily" } else { "once" }, joined)
    };
    if when.year() > 9999 {
        return None;
    }
    let rest = EVERY_DAY.replace_all(&joined, "");
    let rest = without_prefix(rest.trim_matches([' ', '.', ',']));
    let rest = LEAD.replace(&rest, "");
    let rest = rest.split_whitespace().collect::<Vec<_>>().join(" ");
    Some((when, recurrence, rest.trim_matches([' ', '.', ',']).to_owned()))
}

/// "9:05 PM"
pub(crate) fn clock12(t: NaiveDateTime) -> String {
    let (pm, hour) = t.hour12();
    format!("{hour}:{:02} {}", t.minute(), if pm { "PM" } else { "AM" })
}

pub(crate) fn spoken_when(when: NaiveDateTime, now: NaiveDateTime) -> String {
    let day = match (when.date() - now.date()).num_days() {
        0 => "today".to_owned(),
        1 => "tomorrow".to_owned(),
        _ => format!("{} {}", when.format("%B"), when.day()),
    };
    format!("{day} at {}", clock12(when))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::text::parse_iso;

    fn at(s: &str) -> NaiveDateTime {
        parse_iso(s).unwrap()
    }

    #[test]
    fn parses_each_phrase() {
        let now = at("2026-03-10T09:00:00");
        for (phrase, when, recurrence, rest) in [
            ("remind me in 10 minutes to call Sam", "2026-03-10T09:10", "once", "call Sam"),
            ("in 2 hours check the oven", "2026-03-10T11:00", "once", "check the oven"),
            ("stretch in 30 seconds", "2026-03-10T09:00:30", "once", "stretch"),
            ("remind me in 1 hour and 30 minutes to leave", "2026-03-10T10:30", "once", "leave"),
            ("in 2 hours 15 minutes call Sam", "2026-03-10T11:15", "once", "call Sam"),
            ("in 1 minute 30 seconds flip it", "2026-03-10T09:01:30", "once", "flip it"),
            ("in 10 minutes 5 pushups", "2026-03-10T09:10", "once", "5 pushups"),
            ("in 5 minutes plan Monday", "2026-03-10T09:05", "once", "plan Monday"),
            ("remind me tomorrow at 10 am to call the bank", "2026-03-11T10:00", "once", "call the bank"),
            ("remind me to call the bank at 10 am tomorrow", "2026-03-11T10:00", "once", "call the bank"),
            ("remind me tomorrow to call the bank at 10", "2026-03-11T10:00", "once", "call the bank"),
            ("Tomorrow morning at 8 standup", "2026-03-11T08:00", "once", "standup"),
            ("in 1 hour", "2026-03-10T10:00", "once", ""),
            ("at 23:35 take the bins out", "2026-03-10T23:35", "once", "take the bins out"),
            ("remind me at 7 pm to water the plants", "2026-03-10T19:00", "once", "water the plants"),
            ("at 7:30 p.m. dinner", "2026-03-10T19:30", "once", "dinner"),
            ("at 12 am sleep", "2026-03-11T00:00", "once", "sleep"),
            ("at 8:00 AM standup", "2026-03-11T08:00", "once", "standup"),
            ("every day at 8:00 AM take vitamins", "2026-03-11T08:00", "daily", "take vitamins"),
            ("every morning at 8 sum up the news", "2026-03-11T08:00", "daily", "sum up the news"),
            ("take vitamins at 9:30 every day", "2026-03-10T09:30", "daily", "take vitamins"),
        ] {
            assert_eq!(parse_schedule(phrase, now), Some((at(when), recurrence, rest.into())), "{phrase}");
        }
        for phrase in [
            "",
            "tomorrow morning",
            "at 25:00",
            "at 13 pm",
            "at 9:75",
            "in 99999999999999999 hours tea",
            "in 999999999999999999999 hours",
            "every Monday at 10 am water the plants",
            "every weekday at 10",
            "every other day at 10 am run",
            "every morning at 8 pm",
            "every other morning at 8",
            "every Monday morning at 8",
            "every evening at 7",
            "every 2 days at 10",
            "at 10 am on the weekend",
            "next week at 10 am",
            "in 3 days at 10 am call Sam",
            "on March 15 at 10 am",
            "on the 15th at 10 am",
            "the day after tomorrow at 10 am",
            "tomorrow evening at 7",
            "at 9 pm pack for tomorrow",
        ] {
            assert_eq!(parse_schedule(phrase, now), None, "{phrase}");
        }
    }
}
