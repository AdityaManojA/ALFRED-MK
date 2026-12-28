use std::sync::Arc;

use alfred_core::bus::{Event, EventKind};
use alfred_core::services::{Mail, MailItem, Memory, Scheduler};
use alfred_core::testkit::TestBed;
use alfred_core::time::RealWorkers;

use super::*;
use crate::web::tests::FakeSearch;

const TODAY: &str = "2026-12-26"; // a Saturday
const TOMORROW: &str = "2026-12-27";

struct FakeMail(usize, bool);
impl Mail for FakeMail {
    fn configured(&self) -> bool {
        self.1
    }
    fn unread(&self, max: usize) -> Res<(usize, Vec<MailItem>)> {
        let rows = [("Asha", "Budget"), ("Ravi", "Lunch"), ("Bank", "Statement"), ("Zed", "Spam")];
        let items = rows.iter().take(max.min(self.0)).map(|(n, s)| MailItem {
            sender: (*n).into(),
            subject: (*s).into(),
            snippet: String::new(),
        });
        Ok((self.0, items.collect()))
    }
}

struct FakeScheduler;
impl Scheduler for FakeScheduler {
    fn add(&self, _: &str, _: NaiveDateTime, _: &str, _: &str, _: Value) -> Res<Value> {
        unreachable!()
    }
    fn cancel(&self, _: &str) -> Res<usize> {
        unreachable!()
    }
    fn tasks(&self, _: bool) -> Vec<Value> {
        vec![]
    }
    fn due_on(&self, day: NaiveDate) -> Vec<Value> {
        if day.to_string() == TODAY {
            vec![json!({"name": "meds", "trigger_time": format!("{TODAY}T09:00:00"),
                        "payload": {"message": "take the tablets"}})]
        } else {
            vec![
                json!({"name": "call the bank", "trigger_time": format!("{TOMORROW}T11:15:00"), "payload": ""}),
            ]
        }
    }
}

struct FakeMemory(&'static [(&'static str, &'static str)]);
impl Memory for FakeMemory {
    fn get(&self, _: &str, key: &str) -> Option<String> {
        self.0.iter().find(|(k, _)| *k == key).map(|(_, v)| (*v).to_owned())
    }
    fn save(&self, _: &str, _: &str, _: &str) -> Res<String> {
        unreachable!()
    }
    fn forget(&self, _: &str, _: &str) -> Res<bool> {
        unreachable!()
    }
    fn search(&self, _: &str, _: usize) -> Vec<(String, String, String)> {
        vec![]
    }
    fn prompt_block(&self) -> String {
        String::new()
    }
    fn section(&self, _: &str, default: Value) -> Value {
        default
    }
    fn set_section(&self, _: &str, _: Value) -> Res<()> {
        unreachable!("the briefing only reads memory")
    }
}

fn bed_at(hour: u32) -> TestBed {
    let bed = TestBed::with(register);
    bed.time.set_now(parse_date(TODAY).unwrap().and_hms_opt(hour, 30, 0).unwrap());
    bed
}

fn put(bed: &TestBed, name: &str, value: Value) {
    let start = if value.is_array() { json!([]) } else { json!({}) };
    bed.core.store.change(name, start, "", |d| *d = value).unwrap();
}

fn fill_stores(bed: &TestBed) {
    put(
        bed,
        "dates",
        json!([
        {"title": "Mum's birthday", "date": "1960-12-26", "yearly": true, "year_known": true},
        {"title": "Passport renewal", "date": TOMORROW, "yearly": false, "year_known": true},
        {"title": "Far away", "date": "2027-06-01", "yearly": false, "year_known": true},
        {"title": "broken"}]),
    );
    put(
        bed,
        "subscriptions",
        json!({
        "netflix": {"amount": 649, "every": "month", "first": "2026-01-27", "currency": "INR"},
        "gym": {"amount": 50, "every": "week", "first": "2026-12-01", "currency": ""}}),
    );
    put(
        bed,
        "calendar",
        json!([
        {"id": "evt_1", "title": "Standup", "date": TODAY, "time": "10:00", "duration": 15},
        {"id": "evt_2", "title": "Dentist", "date": TOMORROW, "time": "16:00", "duration": 30}]),
    );
}

fn weather_plans(bed: &TestBed) {
    bed.net.on_json(
        "geocoding-api.open-meteo.com",
        json!({"results": [{"name": "Pune", "latitude": 18.52, "longitude": 73.86}]}),
    );
    bed.net.on_json(
        "api.open-meteo.com/v1/forecast",
        json!({
        "current": {"temperature_2m": 24.4, "weather_code": 2},
        "daily": {"temperature_2m_max": [29.6], "temperature_2m_min": [14.2],
                  "precipitation_probability_max": [60]}}),
    );
}

#[test]
fn nothing_available_is_still_a_greeting() {
    let bed = bed_at(8);
    assert_eq!(bed.call("daily_brief", json!({})), "Good morning. It is Saturday 26 December.");
    assert!(bed.net.sent.lock().is_empty());
}

#[test]
fn greeting_by_hour_with_name() {
    for (hour, word) in
        [(3, "Hello"), (4, "Good morning"), (12, "Good afternoon"), (17, "Good evening"), (22, "Hello")]
    {
        let bed = bed_at(hour);
        bed.core.config.set("user_name", "Aditya".into()).unwrap();
        let said = bed.call("daily_brief", json!({}));
        assert!(said.starts_with(&format!("{word}, Aditya. It is Saturday 26 December.")), "{said}");
    }
}

#[test]
fn every_section_in_order() {
    let bed = bed_at(8);
    fill_stores(&bed);
    weather_plans(&bed);
    let search = Arc::new(FakeSearch::default());
    *search.headlines.lock() = 1;
    bed.services.mail.set(Arc::new(FakeMail(412, true)));
    bed.services.scheduler.set(Arc::new(FakeScheduler));
    bed.services.memory.set(Arc::new(FakeMemory(&[("briefing_preference", "space")])));
    bed.services.search.set(search.clone());
    let said = bed.call("daily_brief", json!({"city": "Pune"}));
    assert_eq!(
        said,
        "Good morning. It is Saturday 26 December. \
         In Pune it is 24 degrees and partly cloudy, with a high of 30 and a low of 14 and a 60 percent chance of rain. \
         There are 412 unread emails. Latest: Asha about Budget; Ravi about Lunch; Bank about Statement. \
         Reminders today: 09:00 take the tablets. \
         On the calendar today: 10:00 Standup. \
         Due today: Mum's birthday (66 years). Due tomorrow: Passport renewal, netflix 649.00 INR. \
         In the news: Headline 1."
    );
    assert_eq!(search.asked.lock()[0], ("space".into(), "news:1".into()));
    let shown = bed.seen(EventKind::ShowContent);
    assert!(matches!(&shown[0], Event::ShowContent { title, .. } if title == "Daily brief"));
    bed.call("daily_brief", json!({"city": "pune"}));
    assert_eq!(bed.net.sent.lock().len(), 2, "the weather came from the cache");
}

#[test]
fn flags_and_city_sources() {
    let bed = bed_at(8);
    weather_plans(&bed);
    bed.services.mail.set(Arc::new(FakeMail(1, true)));
    bed.services.scheduler.set(Arc::new(FakeScheduler));
    bed.services.memory.set(Arc::new(FakeMemory(&[("city", "Pune")])));
    let said = bed.call("daily_brief", json!({}));
    assert!(said.contains("In Pune") && said.contains("There is 1 unread email. Latest: Asha about Budget."));
    assert_eq!(bed.net.sent.lock()[0].query[0], ("name".into(), "Pune".into()));
    let off = json!({"include_email": false, "include_weather": false, "include_reminders": false});
    assert_eq!(bed.call("daily_brief", off), "Good morning. It is Saturday 26 December.");
}

#[test]
fn a_lesser_known_place_is_told_with_its_country() {
    let bed = bed_at(8);
    weather_plans(&bed);
    bed.net.on_json(
        "geocoding-api.open-meteo.com",
        json!({"results": [
            {"name": "London", "country": "United Kingdom", "latitude": 51.5, "longitude": -0.1},
            {"name": "London", "country": "Canada", "latitude": 43.0, "longitude": -81.2}]}),
    );
    let said = |city: &str| bed.call("daily_brief", json!({"city": city}));
    assert!(said("London").contains("In London it is"));
    assert!(said("London, Canada").contains("In London, Canada, it is"));
}

#[test]
fn empty_or_unconfigured_mail() {
    for (mail, want) in [(FakeMail(0, true), true), (FakeMail(3, false), false)] {
        let bed = bed_at(8);
        bed.services.mail.set(Arc::new(mail));
        assert_eq!(bed.call("daily_brief", json!({})).contains("There is no unread email."), want);
    }
}

#[test]
fn system_only_when_asked() {
    let bed = bed_at(8);
    bed.proc.on(
        &["pmset", "-g", "batt"],
        "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t80%; charging;",
    );
    assert!(!bed.call("daily_brief", json!({})).contains("processor"));
    let said = bed.call("daily_brief", json!({"include_system": true}));
    assert!(said.contains("percent of its processor and "), "{said}");
    if cfg!(target_os = "macos") {
        assert!(said.ends_with("and the battery is at 80 percent."), "{said}");
    }
}

#[test]
fn the_linux_battery_is_read_from_its_folder() {
    let bed = bed_at(8);
    let folder = bed.dir.join("power_supply");
    assert_eq!(linux_battery(&folder), None);
    for (supply, charge) in [("hidpp_battery_0", "5"), ("BAT1", "20"), ("BAT0", "64")] {
        std::fs::create_dir_all(folder.join(supply)).unwrap();
        std::fs::write(folder.join(supply).join("capacity"), format!("{charge}\n")).unwrap();
    }
    assert_eq!(linux_battery(&folder), Some(64));
}

#[test]
fn failed_weather_is_left_out() {
    let bed = bed_at(8);
    bed.net.on_error("geocoding-api.open-meteo.com", "I could not reach geocoding-api.open-meteo.com.");
    bed.services.scheduler.set(Arc::new(FakeScheduler));
    assert_eq!(
        bed.call("daily_brief", json!({"city": "Pune"})),
        "Good morning. It is Saturday 26 December. Reminders today: 09:00 take the tablets."
    );
}

#[test]
fn slow_and_broken_sections_are_dropped() {
    let (release, held) = mpsc::channel::<()>();
    let jobs: Vec<Section> = vec![
        (
            "slow",
            Box::new(move || {
                let _ = held.recv();
                Ok("late".into())
            }),
        ),
        ("bad", Box::new(|| Err(alfred_core::AlfredError::user("x")))),
        ("good", Box::new(|| Ok("here".into()))),
    ];
    assert_eq!(gather(jobs, &RealWorkers, 0.2), ["here"]);
    drop(release);
}

#[test]
fn review_from_stored_data() {
    let bed = bed_at(8);
    fill_stores(&bed);
    let mut todo = vec![json!({"text": "post the letter", "done": true})];
    todo.extend((1..11).map(|n| json!({"text": format!("task {n}"), "done": false})));
    put(&bed, "lists", json!({"to-do": todo}));
    put(&bed, "habits", json!({"run": [TODAY], "read": ["2026-12-25"]}));
    put(
        &bed,
        "expenses",
        json!([
        {"date": TODAY, "amount": 120.5, "currency": "INR"},
        {"date": TODAY, "amount": 30, "currency": "INR"},
        {"date": "2026-12-25", "amount": 999, "currency": "INR"}]),
    );
    bed.services.scheduler.set(Arc::new(FakeScheduler));
    let said = bed.call("day_review", json!({}));
    assert_eq!(
        said.lines().collect::<Vec<_>>(),
        [
            "Ticked off the to-do list: post the letter.",
            "Still open: task 1, task 2, task 3, task 4, task 5, task 6, task 7, task 8 and 2 more.",
            "Habits: 1 of 2 done; not yet: read.",
            "Spent today: 150.50 INR.",
            "Today's calendar: 10:00 Standup.",
            "Tomorrow: 11:15 call the bank; 16:00 Dentist; Passport renewal; netflix 649.00 INR.",
        ]
    );
    let shown = bed.seen(EventKind::ShowContent);
    assert!(matches!(&shown[0], Event::ShowContent { title, text } if title == "Your day" && *text == said));
}

#[test]
fn review_with_nothing() {
    assert_eq!(bed_at(8).call("day_review", json!({})), "Tomorrow: nothing planned.");
}

#[test]
fn payment_cycles() {
    let bed = bed_at(8);
    put(
        &bed,
        "subscriptions",
        json!({
        "rent": {"amount": 100, "every": "month", "first": "2026-01-31", "currency": "AED"},
        "tax": {"amount": 5, "every": "year", "first": "2020-12-26", "currency": ""},
        "bad": {"amount": "x"}}),
    );
    let day = |s| parse_date(s).unwrap();
    assert_eq!(coming(&bed.ctx(), 1, day(TODAY)), [(0, "tax 5.00".to_owned())]);
    assert_eq!(coming(&bed.ctx(), 0, day("2027-02-28")), [(0, "rent 100.00 AED".to_owned())]);
    assert_eq!(next_date(day("2024-02-29"), true, day("2027-01-01")), Some(day("2027-02-28")));
}
