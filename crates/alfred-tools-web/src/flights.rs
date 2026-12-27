//! flight_finder: opens Google Flights and reads back a short summary from the web.
use alfred_core::tool::{boolean, integer, string};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, bail};
use chrono::{Datelike, Days, NaiveDate};

use crate::web::spoken;

const FORMATS: [&str; 8] =
    ["%Y-%m-%d", "%d/%m/%Y", "%d.%m.%Y", "%d-%m-%Y", "%d %B %Y", "%B %d %Y", "%d %b %Y", "%b %d %Y"];
const YEARLESS: [&str; 5] = ["%d %B", "%B %d", "%d %b", "%b %d", "%d/%m"];
const CABINS: [&str; 4] = ["economy", "premium", "business", "first"];

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "flight_finder",
            "Opens a Google Flights search for a trip and gives a short summary of the options: \
             'find flights from Dubai to London on 14 March'.",
            flight_finder,
        )
        .param("origin", string("Departure city or airport code."))
        .param("destination", string("Arrival city or airport code."))
        .param("date", string("Departure date, YYYY-MM-DD."))
        .param("return_date", string("Return date for a round trip, YYYY-MM-DD."))
        .param("passengers", integer("Number of adults. Default 1."))
        .param("cabin", string("economy | premium | business | first"))
        .param("save", boolean("Not used: the results stay in the browser."))
        .required(&["origin", "destination", "date"])
        .non_blocking(),
    );
}

/// "14th" -> "14", commas to spaces.
fn tidy(text: &str) -> String {
    let words = text.to_lowercase().replace(',', " ");
    let words = words.split_whitespace().map(|w| {
        let bare = ["st", "nd", "rd", "th"].iter().find_map(|s| w.strip_suffix(s));
        bare.filter(|b| b.ends_with(|c: char| c.is_ascii_digit())).unwrap_or(w)
    });
    words.collect::<Vec<_>>().join(" ")
}

/// A calendar day from what the model sent. A day without a year is its next occurrence.
fn parse_date(text: &str, today: NaiveDate) -> Res<NaiveDate> {
    let raw = tidy(text);
    if raw == "today" {
        return Ok(today);
    }
    if raw == "tomorrow" {
        return Ok(today + Days::new(1));
    }
    let full = |f: &&str| NaiveDate::parse_from_str(&raw, f).ok().filter(|d| d.year() >= 1000);
    if let Some(day) = FORMATS.iter().find_map(full) {
        return Ok(day);
    }
    // 2000 is a leap year, so 29 February parses
    let leap = format!("{raw} 2000");
    for f in YEARLESS {
        let Ok(day) = NaiveDate::parse_from_str(&leap, &format!("{f} %Y")) else { continue };
        let next = [today.year(), today.year() + 1].into_iter().filter_map(|y| day.with_year(y));
        if let Some(found) = next.into_iter().find(|d| *d >= today) {
            return Ok(found);
        }
    }
    bail!("I did not understand the date '{text}'. Give it as year-month-day.")
}

/// Google Flights reads the trip from a plain sentence in q=.
fn flights_url(
    origin: &str,
    destination: &str,
    day: NaiveDate,
    back: Option<NaiveDate>,
    passengers: i64,
    cabin: &str,
) -> String {
    let mut q = format!("Flights from {origin} to {destination} on {day}");
    match back {
        Some(back) => q += &format!(" returning {back}"),
        None => q += " one way",
    }
    if passengers > 1 {
        q += &format!(" for {passengers} adults");
    }
    if !cabin.is_empty() && cabin != "economy" {
        q += &format!(" {cabin} class");
    }
    let q: String = url::form_urlencoded::byte_serialize(q.as_bytes()).collect();
    format!("https://www.google.com/travel/flights?q={q}")
}

fn flight_finder(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let (origin, destination) = (args.str("origin"), args.str("destination"));
    let today = ctx.core.clock.now().date();
    let day = parse_date(&args.str("date"), today)?;
    let back = match args.str("return_date").as_str() {
        "" => None,
        text => Some(parse_date(text, today)?),
    };
    if day < today {
        bail!("{day} is in the past.");
    }
    if back.is_some_and(|b| b < day) {
        bail!("The return date is before the departure date.");
    }
    let passengers = args.int("passengers", 1)?.clamp(1, 9);
    let wanted = args.str("cabin").to_lowercase();
    let cabin = CABINS.iter().find(|c| wanted.contains(*c)).copied().unwrap_or("");
    ctx.platform.open_url(&flights_url(&origin, &destination, day, back, passengers, cabin), "")?;
    let long = |d: NaiveDate| d.format("%A %d %B %Y").to_string();
    let mut trip = format!("{origin} to {destination} on {}", long(day));
    let mut ask = format!("Flights from {origin} to {destination} on {day}");
    if let Some(back) = back {
        trip += &format!(", returning {}", long(back));
        ask += &format!(", returning {back}");
    }
    if !cabin.is_empty() {
        ask += &format!(", {cabin} class");
    }
    ask += ". In two sentences: which airlines fly it, how long it takes and the typical lowest fare.";
    let found = ctx.services.search.get().and_then(|s| s.web(&ask, "search").ok()).filter(|t| !t.is_empty());
    let summary = found.or_else(|| ctx.services.llm.get()?.trouble());
    let summary = summary.unwrap_or_default();
    let said = format!("Google Flights is open for {trip}. {}", spoken(summary.trim(), 500));
    Ok(said.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::web::tests::FakeSearch;
    use alfred_core::testkit::TestBed;
    use alfred_core::{AlfredError, json};
    use url::Url;

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn query(url: &str) -> Vec<(String, String)> {
        Url::parse(url).unwrap().query_pairs().into_owned().collect()
    }

    fn bed() -> (TestBed, Arc<FakeSearch>) {
        let bed = TestBed::with(register);
        let search = Arc::new(FakeSearch::default());
        bed.services.search.set(search.clone());
        bed.time.set_now(date(2026, 12, 26).and_hms_opt(9, 0, 0).unwrap());
        (bed, search)
    }

    #[test]
    fn url_encoding() {
        let url = flights_url(
            "São Paulo",
            "New York & Newark",
            date(2027, 3, 14),
            Some(date(2027, 3, 21)),
            2,
            "business",
        );
        assert!(url.starts_with("https://www.google.com/travel/flights?q="));
        assert!(!url.contains(' ') && !url.contains('&'));
        let want = "Flights from São Paulo to New York & Newark on 2027-03-14 returning 2027-03-21 for 2 adults business class";
        assert_eq!(query(&url), [("q".into(), want.into())]);
        let one = flights_url("DXB", "LHR", date(2027, 1, 2), None, 1, "");
        assert!(one.ends_with("?q=Flights+from+DXB+to+LHR+on+2027-01-02+one+way"));
    }

    #[test]
    fn dates() {
        let today = date(2026, 12, 26);
        for (text, want) in [
            ("2027-03-14", date(2027, 3, 14)),
            ("14/03/2027", date(2027, 3, 14)),
            ("14 March 2027", date(2027, 3, 14)),
            ("March 14th, 2027", date(2027, 3, 14)),
            ("tomorrow", date(2026, 12, 27)),
            ("3 Jan", date(2027, 1, 3)),
            ("December 30", date(2026, 12, 30)),
            ("1st August", date(2027, 8, 1)),
        ] {
            assert_eq!(parse_date(text, today).unwrap(), want, "{text}");
        }
        for text in ["soonish", "29 feb", "31/02/2027", "14/03/27", ""] {
            assert!(parse_date(text, today).is_err(), "{text}");
        }
    }

    #[test]
    fn opens_the_search_and_summarises() {
        let (bed, search) = bed();
        *search.answer.lock() = "Emirates and British Airways fly it in about seven hours.".into();
        let said = bed.call(
            "flight_finder",
            json!({"origin": "Dubai", "destination": "London", "date": "2027-03-14",
                   "return_date": "21 March 2027", "passengers": 2, "cabin": "Business class", "save": true}),
        );
        assert_eq!(
            said,
            "Google Flights is open for Dubai to London on Sunday 14 March 2027, returning Sunday \
             21 March 2027. Emirates and British Airways fly it in about seven hours."
        );
        let calls = bed.platform.called();
        assert_eq!(calls.len(), 1);
        let url = calls[0].strip_prefix("open_url ").unwrap();
        assert_eq!(
            query(url)[0].1,
            "Flights from Dubai to London on 2027-03-14 returning 2027-03-21 for 2 adults business class"
        );
        assert!(search.asked.lock()[0].0.contains("business"));
        assert!(bed.session.texts().is_empty());
    }

    #[test]
    fn a_used_up_quota_is_said() {
        let (bed, _) = bed();
        *bed.llm.trouble.lock() = Some("The Gemini quota is used up.".into());
        let args = json!({"origin": "Dubai", "destination": "London", "date": "2027-03-14"});
        assert!(bed.call("flight_finder", args).ends_with("2027. The Gemini quota is used up."));
    }

    #[test]
    fn no_summary_and_bad_input() {
        let (bed, _) = bed();
        let go = |date: &str, back: &str| {
            bed.call(
                "flight_finder",
                json!({"origin": "DXB", "destination": "LHR", "date": date, "return_date": back}),
            )
        };
        assert_eq!(go("tomorrow", ""), "Google Flights is open for DXB to LHR on Sunday 27 December 2026.");
        assert!(go("soonish", "").contains("did not understand the date"));
        assert_eq!(go("2020-01-01", ""), "2020-01-01 is in the past.");
        assert!(go("2027-03-14", "2027-03-01").contains("before the departure"));
        assert_eq!(bed.platform.called().len(), 1);
        *bed.platform.fail.lock() = Some(AlfredError::user("I could not open the browser."));
        assert_eq!(go("tomorrow", ""), "I could not open the browser.");
    }
}
