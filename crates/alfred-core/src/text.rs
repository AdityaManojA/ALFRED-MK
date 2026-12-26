//! Small formatting and matching helpers shared by the tools.
use std::collections::HashMap;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime, Timelike};

/// Python's f"{x:,.2f}": commas(4540.0, 2) == "4,540.00".
pub fn commas(x: f64, decimals: usize) -> String {
    let s = format!("{:.*}", decimals, x.abs());
    let (whole, frac) = s.split_once('.').map_or((s.as_str(), None), |(w, f)| (w, Some(f)));
    let mut out = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            out.push(',')
        }
        out.push(c);
    }
    let sign = if x.is_sign_negative() { "-" } else { "" };
    match frac {
        Some(f) => format!("{sign}{out}.{f}"),
        None => format!("{sign}{out}"),
    }
}
/// "1 minute", "2 minutes".
pub fn plural(n: i64, word: &str) -> String {
    if n == 1 { format!("{n} {word}") } else { format!("{n} {word}s") }
}
/// Whitespace squeezed to one line, at most `max` characters, "…" when cut.
pub fn elide(text: &str, max: usize) -> String {
    let text = squeeze(text);
    if text.chars().count() <= max {
        return text;
    }
    format!("{}…", head(&text, max.saturating_sub(1)).trim_end())
}
/// First `max` characters, on a character boundary.
pub fn head(text: &str, max: usize) -> &str {
    text.char_indices().nth(max).map_or(text, |(i, _)| &text[..i])
}
/// Whitespace squeezed to single spaces, trimmed.
pub fn squeeze(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
/// Python's difflib.SequenceMatcher(None, a, b).ratio().
pub fn ratio(a: &str, b: &str) -> f64 {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    let mut at: HashMap<char, Vec<usize>> = HashMap::new();
    for (j, c) in b.iter().enumerate() {
        at.entry(*c).or_default().push(j);
    }
    if b.len() >= 200 {
        at.retain(|_, places| places.len() <= b.len() / 100 + 1); // difflib's "autojunk"
    }
    let (mut same, mut todo) = (0, vec![(0, a.len(), 0, b.len())]);
    while let Some((alo, ahi, blo, bhi)) = todo.pop() {
        let (i, j, n) = longest_match(&a, &b, &at, (alo, ahi, blo, bhi));
        if n > 0 {
            same += n;
            todo.push((alo, i, blo, j));
            todo.push((i + n, ahi, j + n, bhi));
        }
    }
    2.0 * same as f64 / (a.len() + b.len()) as f64
}
/// difflib's find_longest_match: (start in a, start in b, length).
fn longest_match(
    a: &[char],
    b: &[char],
    at: &HashMap<char, Vec<usize>>,
    (alo, ahi, blo, bhi): (usize, usize, usize, usize),
) -> (usize, usize, usize) {
    let (mut i0, mut j0, mut n) = (alo, blo, 0);
    let mut runs: HashMap<usize, usize> = HashMap::new(); // j -> length of the match ending there
    for (i, c) in a.iter().enumerate().take(ahi).skip(alo) {
        let mut next = HashMap::new();
        for &j in at.get(c).into_iter().flatten().filter(|j| (blo..bhi).contains(*j)) {
            let k = 1 + j.checked_sub(1).and_then(|p| runs.get(&p)).unwrap_or(&0);
            next.insert(j, k);
            if k > n {
                (i0, j0, n) = (i + 1 - k, j + 1 - k, k);
            }
        }
        runs = next;
    }
    while i0 > alo && j0 > blo && a[i0 - 1] == b[j0 - 1] {
        (i0, j0, n) = (i0 - 1, j0 - 1, n + 1);
    }
    while i0 + n < ahi && j0 + n < bhi && a[i0 + n] == b[j0 + n] {
        n += 1;
    }
    (i0, j0, n)
}
/// Python's difflib.get_close_matches.
pub fn close_matches<'a>(word: &str, options: &[&'a str], n: usize, cutoff: f64) -> Vec<&'a str> {
    let mut hits: Vec<(f64, &str)> =
        options.iter().map(|o| (ratio(o, word), *o)).filter(|(r, _)| *r >= cutoff).collect();
    hits.sort_by(|x, y| y.0.total_cmp(&x.0).then(y.1.cmp(x.1)));
    hits.into_iter().take(n).map(|(_, o)| o).collect()
}
/// YYYY-MM-DD (also a full ISO date-time: its date part).
pub fn parse_date(text: &str) -> Option<NaiveDate> {
    let day = text.trim().split(['T', ' ']).next()?;
    let parts: Vec<&str> = day.split('-').collect();
    let digits = |s: &str, n: usize| s.len() <= n && s.bytes().all(|b| b.is_ascii_digit());
    match parts[..] {
        [y, m, d] if y.len() == 4 && digits(y, 4) && digits(m, 2) && digits(d, 2) => {
            NaiveDate::from_ymd_opt(y.parse().ok()?, m.parse().ok()?, d.parse().ok()?)
        }
        _ => None,
    }
}
/// HH:MM, HH:MM:SS, "7 pm", "7:30pm".
pub fn parse_time(text: &str) -> Option<NaiveTime> {
    let text: String = text.to_lowercase().chars().filter(|c| !c.is_whitespace() && *c != '.').collect();
    let (clock, noon) = match (text.strip_suffix("am"), text.strip_suffix("pm")) {
        (Some(t), _) => (t, Some(0)),
        (_, Some(t)) => (t, Some(12)),
        _ => (text.as_str(), None),
    };
    let parts = clock
        .split(':')
        .map(|p| if p.len() <= 2 && p.bytes().all(|b| b.is_ascii_digit()) { p.parse().ok() } else { None })
        .collect::<Option<Vec<u32>>>()?;
    let (h, m, s) = match parts[..] {
        [h] if noon.is_some() => (h, 0, 0),
        [h, m] => (h, m, 0),
        [h, m, s] => (h, m, s),
        _ => return None,
    };
    match noon {
        Some(half) if (1..=12).contains(&h) => NaiveTime::from_hms_opt(h % 12 + half, m, s),
        Some(_) => None,
        None => NaiveTime::from_hms_opt(h, m, s),
    }
}
/// Python datetime.fromisoformat for naive values, "T" or space, optional fraction.
pub fn parse_iso(text: &str) -> Option<NaiveDateTime> {
    let text = text.trim();
    let day = parse_date(text.get(..10)?)?;
    let Some(rest) = text.get(10..).filter(|r| !r.is_empty()) else {
        return day.and_hms_opt(0, 0, 0);
    };
    let clock = rest.strip_prefix(['T', ' '])?;
    let time = ["%H:%M:%S%.f", "%H:%M"].iter().find_map(|f| NaiveTime::parse_from_str(clock, f).ok())?;
    Some(day.and_time(time))
}
/// Python datetime.isoformat(): "2026-12-26T10:00:00", microseconds only when not zero.
pub fn iso(t: NaiveDateTime) -> String {
    let micros = t.nanosecond() % 1_000_000_000 / 1_000;
    let base = t.format("%Y-%m-%dT%H:%M:%S");
    if micros == 0 { base.to_string() } else { format!("{base}.{micros:06}") }
}
/// First letter upper case, the rest as it is.
pub fn title_case(text: &str) -> String {
    let mut c = text.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// int16 mono PCM <-> little-endian bytes.
pub fn pcm_bytes(pcm: &[i16]) -> Vec<u8> {
    pcm.iter().flat_map(|s| s.to_le_bytes()).collect()
}
pub fn pcm_from_bytes(b: &[u8]) -> Vec<i16> {
    b.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_cutting() {
        assert_eq!(commas(4540.0, 2), "4,540.00");
        assert_eq!(commas(-1234567.891, 1), "-1,234,567.9");
        assert_eq!((commas(999.0, 0), commas(1000.0, 0)), ("999".into(), "1,000".into()));
        assert_eq!((plural(1, "minute"), plural(2, "minute")), ("1 minute".into(), "2 minutes".into()));
        assert_eq!(elide(" a  b\nc ", 5), "a b c");
        assert_eq!(elide("hello there world", 7), "hello…");
        assert_eq!((head("héllo", 2), head("hi", 9)), ("hé", "hi"));
        assert_eq!(title_case("élan vital"), "Élan vital");
        assert_eq!(pcm_from_bytes(&pcm_bytes(&[1, -2, i16::MIN])), [1, -2, i16::MIN]);
    }

    const LONG: f64 = 0.9529914529914529;
    const RATIOS: [(&str, &str, f64); 7] = [
        ("abcd", "bcde", 0.75),
        ("private thread", "private volume", 0.6428571428571429),
        ("", "x", 0.0),
        ("wifi off", "turn off wi-fi", 0.36363636363636365),
        ("naïve café", "naive cafe", 0.8),
        ("tide", "diet", 0.25),
        ("diet", "tide", 0.5),
    ];

    /// Expected values printed by Python 3.12's difflib.
    #[test]
    fn matches_difflib() {
        for (a, b, want) in RATIOS {
            assert!((ratio(a, b) - want).abs() < 1e-12, "{a} {b}: {}", ratio(a, b));
        }
        let (a, b) = ("ab".repeat(120) + "xyz", "ab".repeat(110) + "xyzzy");
        assert!((ratio(&a, &b) - LONG).abs() < 1e-12, "{}", ratio(&a, &b));
        let words = ["ape", "apple", "peach", "puppy"];
        assert_eq!(close_matches("appel", &words, 3, 0.6), ["apple", "ape"]);
        assert_eq!(close_matches("appel", &words, 1, 0.6), ["apple"]);
        assert!(close_matches("zzz", &words, 3, 0.6).is_empty());
    }

    #[test]
    fn dates_and_times() {
        let day = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();
        for ok in ["2026-03-01", " 2026-3-1 ", "2026-03-01T10:00:00", "2026-03-01 10:00"] {
            assert_eq!(parse_date(ok), Some(day), "{ok}");
        }
        for bad in ["", "tomorrow", "2026-02-30", "01-03-2026", "2026-03", "2026-03-01-1", "é026-03-01"] {
            assert_eq!(parse_date(bad), None, "{bad}");
        }
        for (said, h, m, s) in [
            ("07:05", 7, 5, 0),
            ("23:59:58", 23, 59, 58),
            ("7 pm", 19, 0, 0),
            ("7:30pm", 19, 30, 0),
            ("12 AM", 0, 0, 0),
            ("12:15 p.m.", 12, 15, 0),
        ] {
            assert_eq!(parse_time(said), NaiveTime::from_hms_opt(h, m, s), "{said}");
        }
        for bad in ["", "7", "25:00", "13 pm", "0 am", "7:5:3:1", "+7:00", "noon"] {
            assert_eq!(parse_time(bad), None, "{bad}");
        }
    }

    #[test]
    fn iso_round_trips_like_python() {
        for text in ["2026-12-26T10:00:00", "2026-12-26T10:00:00.000120"] {
            assert_eq!(iso(parse_iso(text).unwrap()), text);
        }
        assert_eq!(iso(parse_iso("2026-12-26 10:00").unwrap()), "2026-12-26T10:00:00");
        assert_eq!(iso(parse_iso("2026-12-26").unwrap()), "2026-12-26T00:00:00");
        for bad in ["", "2026-12-26T", "2026-12-26x10:00", "2026-12-26T10:00:00Z", "12:00", "ééééééé"]
        {
            assert_eq!(parse_iso(bad), None, "{bad}");
        }
    }
}
