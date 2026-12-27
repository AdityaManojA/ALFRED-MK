//! world_clock.
use alfred_core::tool::{Args, Tool, ToolCtx, string, strings};
use alfred_core::{Registry, Res, bail};
use chrono::{
    DateTime, Datelike, Duration, FixedOffset, Local, NaiveDate, NaiveDateTime, NaiveTime, Offset, TimeZone,
};
use chrono_tz::{TZ_VARIANTS, Tz};

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "world_clock",
            "The current time in other places, or what one time means elsewhere ('what is 6 pm \
             here in London', 'a time that suits Dubai and New York').",
            world_clock,
        )
        .param(
            "zones",
            strings(
                "Real IANA zones for the places named, e.g. ['Asia/Dubai', 'America/New_York']. Most cities \
                 have none of their own: use their country's (India: Asia/Kolkata). Only when the user asks \
                 for a time.",
            ),
        )
        .param("time", string("HH:MM, 24-hour, to convert. Leave out for now."))
        .param("date", string("YYYY-MM-DD for that time. Default today."))
        .param("from_zone", string("IANA zone the time is in. Default: this computer's."))
        .required(&["zones"]),
    );
}

fn zone(name: &str) -> Res<Tz> {
    let wanted = name.trim().replace(' ', "_");
    match TZ_VARIANTS.iter().find(|z| z.name().eq_ignore_ascii_case(&wanted)) {
        Some(z) => Ok(*z),
        None => bail!("I could not work out that time: '{name}' is not a time zone name such as Asia/Dubai."),
    }
}

/// A wall-clock time in `tz`. In a skipped hour the offset from before the change applies.
fn at_wall<T: TimeZone>(tz: &T, wall: NaiveDateTime) -> Option<DateTime<FixedOffset>> {
    if let Some(found) = tz.from_local_datetime(&wall).earliest() {
        return Some(found.fixed_offset());
    }
    let before = tz.from_local_datetime(&(wall - Duration::days(1))).earliest()?.offset().fix();
    before.from_local_datetime(&wall).single()
}

fn world_clock(a: &Args, ctx: &ToolCtx) -> Res<String> {
    let zones = a.list("zones");
    if zones.is_empty() {
        bail!("Which place?");
    }
    let (at, date, origin) = (a.str("time"), a.str("date"), a.str("from_zone"));
    let home = if origin.is_empty() { None } else { Some(zone(&origin)?) };
    let Some(utc) = DateTime::from_timestamp_millis((ctx.core.clock.unix() * 1000.0) as i64) else {
        bail!("I could not read this computer's clock.");
    };
    let mut moment = match home {
        Some(tz) => utc.with_timezone(&tz).fixed_offset(),
        None => {
            // this computer's offset: its wall clock against UTC, to the minute
            let secs = (ctx.core.clock.now() - utc.naive_utc()).num_seconds();
            let offset =
                i32::try_from((secs as f64 / 60.0).round() as i64 * 60).ok().and_then(FixedOffset::east_opt);
            utc.with_timezone(&offset.unwrap_or_else(|| utc.fixed_offset().timezone()))
        }
    };
    if !at.is_empty() {
        let day = if date.is_empty() {
            moment.date_naive()
        } else {
            // Python's years; chrono's far ends would overflow the arithmetic below
            let parsed = NaiveDate::parse_from_str(&date, "%Y-%m-%d").ok();
            let Some(day) = parsed.filter(|d| (1..=9999).contains(&d.year())) else {
                bail!("I could not work out that time: '{date}' is not a date as YYYY-MM-DD.");
            };
            day
        };
        let Ok(time) = NaiveTime::parse_from_str(&at, "%H:%M") else {
            bail!("I could not work out that time: '{at}' is not a time as HH:MM.");
        };
        let wall = day.and_time(time);
        // that date may have another offset than today's
        let found = match home {
            Some(tz) => at_wall(&tz, wall),
            None => at_wall(&Local, wall),
        };
        let Some(found) = found else {
            bail!("I could not work out that time: it does not exist there.");
        };
        moment = found;
    }
    let place = if home.is_some() { format!("in {origin}") } else { "here".into() };
    let mut lines = vec![if at.is_empty() {
        "Now:".into()
    } else {
        format!("{} {place} is:", moment.format("%H:%M %A"))
    }];
    for z in &zones {
        let there = moment.with_timezone(&zone(z)?);
        let seconds = there.offset().fix().local_minus_utc() - moment.offset().local_minus_utc();
        let hours = f64::from(seconds) / 3600.0;
        let gap = if seconds == 0 {
            "same time".into()
        } else {
            format!("{} hours {}", hours.abs(), if seconds > 0 { "ahead" } else { "behind" })
        };
        let city = z.rsplit('/').next().unwrap_or(z).replace('_', " ");
        lines.push(format!("{city}: {} ({gap})", there.format("%H:%M, %A %d %B")));
    }
    Ok(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use alfred_core::testkit::TestBed;
    use serde_json::{Value, json};

    fn call(args: Value) -> String {
        TestBed::with(super::register).call("world_clock", args)
    }

    #[test]
    fn converts_a_time() {
        let out = call(json!({"zones": ["Asia/Dubai", "America/New_York", "Asia/Kolkata"],
            "time": "12:00", "date": "2026-01-15", "from_zone": "Asia/Kolkata"}));
        assert_eq!(
            out.lines().collect::<Vec<_>>(),
            [
                "12:00 Thursday in Asia/Kolkata is:",
                "Dubai: 10:30, Thursday 15 January (1.5 hours behind)",
                "New York: 01:30, Thursday 15 January (10.5 hours behind)",
                "Kolkata: 12:00, Thursday 15 January (same time)",
            ]
        );
        let ahead = call(json!({"zones": "Asia/Tokyo", "time": "23:00", "date": "2026-01-15",
            "from_zone": "Europe/London"}));
        assert!(ahead.contains("Tokyo: 08:00, Friday 16 January (9 hours ahead)"), "{ahead}");
        // 01:30 does not exist in London that night: the winter offset applies
        let skipped = call(json!({"zones": ["UTC"], "time": "01:30", "date": "2026-03-29",
            "from_zone": "europe/london"}));
        assert!(skipped.starts_with("01:30 Sunday in europe/london is:"), "{skipped}");
        assert!(skipped.contains("UTC: 01:30, Sunday 29 March"), "{skipped}");
    }

    #[test]
    fn impossible_dates_are_a_sentence() {
        for date in ["-262143-01-01", "+262142-12-31", "0000-01-01", "2026-02-30", "tomorrow"] {
            let out =
                call(json!({"zones": ["UTC"], "time": "00:00", "date": date, "from_zone": "Asia/Tokyo"}));
            assert!(out.contains("is not a date"), "{date}: {out}");
        }
    }

    #[test]
    fn now_and_errors() {
        // the bed's clock reads 2026-03-10 09:00 and counts it as UTC
        assert_eq!(
            call(json!({"zones": ["Asia/Dubai"]})),
            "Now:\nDubai: 13:00, Tuesday 10 March (4 hours ahead)"
        );
        assert!(call(json!({"zones": ["Gotham"]})).contains("not a time zone name"));
        assert!(call(json!({"zones": ["Asia/Dubai"], "time": "6pm"})).contains("could not work out"));
        assert_eq!(call(json!({"zones": []})), "Which place?");
    }
}
