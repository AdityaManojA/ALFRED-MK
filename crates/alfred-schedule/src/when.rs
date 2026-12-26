//! Spoken dates and times.
use std::sync::LazyLock;

use chrono::{Datelike, Duration, NaiveDateTime, Timelike};
use regex::Regex;

fn re(pattern: &str) -> Regex {
    #[allow(clippy::unwrap_used)] // literal patterns, covered by the tests
    Regex::new(pattern).unwrap()
}
static IN: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)\bin\s+(\d+)\s*(seconds?|secs?|minutes?|mins?|hours?|hrs?)\b"));
// The trailing group stands in for Python's (?!\w); the match ends before it.
static AT: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)\b(every\s*day\s+)?at\s+(\d{1,2})(?::(\d{2}))?(?:\s*(a\.?m\.?|p\.?m\.?))?(?:\W|$)")
});
static EVERY_DAY: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\bevery\s*day\b"));
static PREFIX: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^.*?\b(?:remind|tell)\s+me\s+(?:to\s+|that\s+)?"));
static LEAD: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^\s*(?:to|that)\s+"));

/// Drops a leading "remind me to" and the like.
pub(crate) fn without_prefix(text: &str) -> String {
    PREFIX.replace(text, "").into_owned()
}

/// "in N seconds/minutes/hours" or "[every day] at H[:MM] [am|pm]" gives
/// (when, "once" | "daily", what is left of the sentence). None when no time is found.
pub(crate) fn parse_schedule(
    text: &str,
    now: NaiveDateTime,
) -> Option<(NaiveDateTime, &'static str, String)> {
    let (when, recurrence, start, end) = if let Some(m) = IN.captures(text) {
        let unit = match m[2].chars().next()?.to_ascii_lowercase() {
            's' => 1,
            'm' => 60,
            _ => 3600,
        };
        let secs = m[1].parse::<i64>().ok()?.checked_mul(unit)?;
        let when = now.checked_add_signed(Duration::try_seconds(secs)?)?;
        let all = m.get(0)?;
        (when, "once", all.start(), all.end())
    } else {
        let m = AT.captures(text)?;
        let mut hour: u32 = m[2].parse().ok()?;
        let minute: u32 = m.get(3).map_or(Some(0), |g| g.as_str().parse().ok())?;
        let half = m.get(4).map(|g| g.as_str().replace('.', "").to_lowercase());
        if minute > 59 || hour > 23 || (half.is_some() && !(1..=12).contains(&hour)) {
            return None;
        }
        if let Some(half) = &half {
            hour = hour % 12 + if half == "pm" { 12 } else { 0 };
        }
        let mut when = now.date().and_hms_opt(hour, minute, 0)?;
        if when <= now {
            when = when.checked_add_signed(Duration::days(1))?;
        }
        let daily = m.get(1).is_some() || EVERY_DAY.is_match(text);
        let end = m.get(4).or_else(|| m.get(3)).or_else(|| m.get(2))?.end();
        (when, if daily { "daily" } else { "once" }, m.get(0)?.start(), end)
    };
    if when.year() > 9999 {
        return None;
    }
    let joined = format!("{} {}", &text[..start], &text[end..]);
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
            ("in 1 hour", "2026-03-10T10:00", "once", ""),
            ("at 23:35 take the bins out", "2026-03-10T23:35", "once", "take the bins out"),
            ("remind me at 7 pm to water the plants", "2026-03-10T19:00", "once", "water the plants"),
            ("at 7:30 p.m. dinner", "2026-03-10T19:30", "once", "dinner"),
            ("at 12 am sleep", "2026-03-11T00:00", "once", "sleep"),
            ("at 8:00 AM standup", "2026-03-11T08:00", "once", "standup"),
            ("every day at 8:00 AM take vitamins", "2026-03-11T08:00", "daily", "take vitamins"),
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
        ] {
            assert_eq!(parse_schedule(phrase, now), None, "{phrase}");
        }
    }
}
