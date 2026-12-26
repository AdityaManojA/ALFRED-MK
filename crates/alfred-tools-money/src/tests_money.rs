//! Ported from tests/test_tools_money.py.
use alfred_core::testkit::{TestBed, rt};
use alfred_core::{Event, EventKind, Value, json};

use crate::money::{g, next_due, round2};

/// 2026-03-10, a Tuesday.
fn bed() -> TestBed {
    let mut bed = TestBed::new();
    bed.install(rt(), crate::install).unwrap();
    bed
}

fn file(bed: &TestBed, name: &str) -> String {
    std::fs::read_to_string(bed.core.paths.store_file(name)).unwrap_or_default()
}

fn stored(bed: &TestBed, name: &str) -> Value {
    serde_json::from_str(&file(bed, name)).unwrap_or(json!([]))
}

fn seed(bed: &TestBed, name: &str, data: Value) {
    alfred_core::store::atomic_write_json(&bed.core.paths.store_file(name), &data, 2).unwrap();
}

fn shown(bed: &TestBed) -> String {
    match bed.seen(EventKind::ShowContent).pop() {
        Some(Event::ShowContent { title, .. }) => title,
        _ => String::new(),
    }
}

fn spent(amount: f64, category: &str, currency: &str, date: &str) -> Value {
    json!({"date": date, "amount": amount, "category": category, "note": "", "currency": currency})
}

#[test]
fn rounding_and_g_match_python() {
    assert_eq!((round2(2.675), round2(1.005), round2(0.125), round2(2.5)), (2.67, 1.0, 0.12, 2.5));
    let got = [50.0, 1350.0, 12.5, 1234567.0, 0.00001, 999999.5, 0.0, 3.0].map(g);
    assert_eq!(got, ["50", "1350", "12.5", "1.23457e+06", "1e-05", "1e+06", "0", "3"]);
}

#[test]
fn expense_add_defaults_currency_writes_the_shape_and_undoes() {
    let bed = bed();
    let add = json!({"action": "add", "amount": "1,350", "category": "Food", "currency": "inr"});
    assert_eq!(bed.call("expenses", add), "Logged 1,350.00 INR for food. This month so far: 1,350.00 INR.");
    let said = bed.call("expenses", json!({"action": "add", "amount": 50, "note": "bus"}));
    assert!(said.starts_with("Logged 50.00 INR for other. This month so far: 1,400.00 INR."));
    assert_eq!(
        file(&bed, "expenses"),
        r#"[
  {
    "date": "2026-03-10",
    "amount": 1350.0,
    "category": "food",
    "note": "",
    "currency": "INR"
  },
  {
    "date": "2026-03-10",
    "amount": 50.0,
    "category": "other",
    "note": "bus",
    "currency": "INR"
  }
]
"#
    );
    assert_eq!(bed.core.store.undo(), "Undone: expense of 50");
    assert_eq!(stored(&bed, "expenses").as_array().unwrap().len(), 1);
    let last = json!({"action": "remove_last"});
    assert_eq!(bed.call("expenses", last.clone()), "Removed 1,350.00 for food.");
    assert_eq!(bed.call("expenses", last), "There is nothing to remove.");
}

#[test]
fn expense_rejects_bad_input() {
    let bed = bed();
    let call = |a: Value| bed.call("expenses", a);
    assert_eq!(call(json!({"action": "add"})), "How much was it?");
    assert_eq!(call(json!({"action": "add", "amount": "lots"})), "'lots' is not a number.");
    assert!(call(json!({"action": "add", "amount": 5, "date": "yesterday"})).contains("YYYY-MM-DD"));
    assert!(call(json!({"action": "summary", "period": "decade"})).contains("period"));
    assert!(call(json!({"action": "burn"})).starts_with("Unknown action"));
    assert_eq!(file(&bed, "expenses"), "");
}

#[test]
fn expense_totals_by_period_category_and_currency() {
    let bed = bed();
    let (today, monday, before) = ("2026-03-10", "2026-03-09", "2026-03-08");
    seed(
        &bed,
        "expenses",
        json!([
            spent(300.0, "food", "INR", today),
            spent(200.0, "food", "INR", monday),
            spent(40.0, "fuel", "USD", before),
            spent(999.0, "food", "INR", "2025-03-01"),
            spent(77.0, "food", "INR", "2026-03-13"),
        ]),
    );
    assert_eq!(
        bed.call("expenses", json!({"action": "summary"})),
        "Spent this month: 500.00 INR and 40.00 USD over 3 entries.\nfood: 500.00 INR\nfuel: 40.00 USD"
    );
    assert_eq!(shown(&bed), "Expenses");
    let week = bed.call("expenses", json!({"action": "summary", "period": "week"}));
    assert!(week.starts_with("Spent this week: 500.00 INR over 2 entries."), "{week}");
    let all = bed.call("expenses", json!({"action": "total", "period": "all", "category": "food"}));
    assert!(all.starts_with("Spent in all: 1,499.00 INR over 3 entries."), "{all}");
    assert_eq!(
        bed.call("expenses", json!({"action": "summary", "period": "today", "category": "rent"})),
        "Nothing logged today for rent."
    );
}

#[test]
fn budget_set_status_remove_and_undo() {
    let bed = bed();
    seed(&bed, "expenses", json!([spent(4200.0, "food", "INR", "2026-03-10")]));
    let set = json!({"action": "set", "category": "Food", "amount": 6000});
    assert_eq!(bed.call("budgets", set), "Budget for food set to 6,000.00 INR a month.");
    assert_eq!(stored(&bed, "budgets"), json!({"food": {"amount": 6000.0, "currency": "INR"}}));
    assert_eq!(
        bed.call("budgets", json!({"action": "status"})),
        "food: 4,200.00 of 6,000.00 INR, 1,800.00 left"
    );
    assert_eq!(shown(&bed), "Budgets");
    let remove = json!({"action": "remove", "category": "food"});
    assert_eq!(bed.call("budgets", remove), "Removed the food budget.");
    bed.core.store.undo();
    assert!(stored(&bed, "budgets").get("food").is_some());
    assert_eq!(
        bed.call("budgets", json!({"action": "set", "category": "fun"})),
        "What should the monthly limit be?"
    );
}

#[test]
fn an_unused_budget_reads_zero_not_minus_zero() {
    let bed = bed();
    bed.call("budgets", json!({"action": "set", "amount": 100}));
    let said = bed.call("budgets", json!({"action": "status"}));
    assert_eq!(said, "overall: 0.00 of 100.00 , 100.00 left");
}

#[test]
fn budget_warning_at_80_percent() {
    let bed = bed();
    let add = |amount: u32| {
        let args = json!({"action": "add", "amount": amount, "category": "food", "currency": "INR"});
        bed.call("expenses", args)
    };
    add(1000);
    bed.call("budgets", json!({"action": "set", "category": "food", "amount": 5000}));
    assert!(!add(2999).contains("Budget watch"));
    assert!(add(1).ends_with("Budget watch: food: 4,000.00 of 5,000.00 INR, 1,000.00 left."));
}

#[test]
fn subscriptions_add_list_remove_undo() {
    let bed = bed();
    let call = |a: Value| bed.call("subscriptions", a);
    let said = call(json!({"action": "add", "title": "Netflix", "amount": 600, "currency": "inr",
                           "next_payment": "2026-03-19"}));
    assert_eq!(said, "Noted: netflix, 600.00 every month, next on 19 March.");
    call(json!({"action": "add", "title": "insurance", "amount": 12000, "every": "year",
                "next_payment": "2026-03-12"}));
    assert_eq!(
        stored(&bed, "subscriptions")["insurance"].to_string(),
        r#"{"amount":12000.0,"every":"year","first":"2026-03-12","currency":"INR"}"#
    );
    assert_eq!(
        call(json!({"action": "list"})),
        "About 1,600.00 INR a month, 19,200.00 INR a year.\n\
         12 Mar: insurance 12,000.00 INR, every year\n19 Mar: netflix 600.00 INR, every month"
    );
    assert_eq!(shown(&bed), "Regular payments");
    let remove = json!({"action": "remove", "title": "NETFLIX"});
    assert_eq!(
        call(remove.clone()),
        "Removed netflix from the list. This does not cancel it with the company."
    );
    assert_eq!(call(remove), "I have no payment called 'netflix'.");
    assert_eq!(bed.core.store.undo(), "Undone: remove payment netflix");
    assert!(stored(&bed, "subscriptions").get("netflix").is_some());
}

#[test]
fn subscriptions_need_all_three_facts() {
    let bed = bed();
    let call = |a: Value| bed.call("subscriptions", a);
    let need = "I need what it is, how much, and when the next payment is.";
    assert_eq!(call(json!({"action": "add", "title": "gym", "amount": 900})), need);
    assert!(
        call(json!({"action": "add", "title": "gym", "amount": 900, "every": "day",
                    "next_payment": "2027-01-01"}))
        .starts_with("It can be paid every week")
    );
    assert!(
        call(json!({"action": "add", "title": "gym", "amount": 900, "next_payment": "the fifth"}))
            .contains("YYYY-MM-DD")
    );
    assert!(call(json!({"action": "list"})).starts_with("No regular payments yet."));
}

#[test]
fn next_due_picks_the_year_too() {
    let day = |s: &str| s.parse::<chrono::NaiveDate>().unwrap();
    for (first, every, today, want) in [
        ("2026-06-10", "year", "2026-06-11", "2027-06-10"),
        ("2024-02-29", "year", "2025-01-01", "2025-02-28"),
        ("2025-11-30", "quarter", "2026-01-15", "2026-02-28"),
        ("2027-03-01", "month", "2026-12-26", "2027-03-01"),
    ] {
        assert_eq!(next_due(day(first), every, day(today)), Some(day(want)), "{first} {every}");
    }
}

/// The Python next_due table, through the tool: (first, every, today, shown day).
#[test]
fn next_due_clamps_month_ends() {
    let cases = [
        ("2026-01-31", "month", "2026-02-01", "28 Feb"),
        ("2024-01-31", "month", "2024-02-10", "29 Feb"),
        ("2026-01-31", "month", "2026-03-01", "31 Mar"),
        ("2026-01-05", "month", "2026-03-05", "05 Mar"),
        ("2026-01-05", "week", "2026-01-13", "19 Jan"),
        ("2026-01-05", "week", "2026-01-12", "12 Jan"),
        ("2025-11-30", "quarter", "2026-01-15", "28 Feb"),
        ("2024-02-29", "year", "2025-01-01", "28 Feb"),
        ("2026-06-10", "year", "2026-06-11", "10 Jun"),
        ("2027-03-01", "month", "2026-12-26", "01 Mar"),
    ];
    let bed = bed();
    for (first, every, today, want) in cases {
        bed.time.set_now(format!("{today}T09:00:00").parse().unwrap());
        seed(
            &bed,
            "subscriptions",
            json!({"x": {"amount": 1.0, "every": every, "first": first,
                                                "currency": ""}}),
        );
        let said = bed.call("subscriptions", json!({"action": "list"}));
        let line = said.lines().nth(1).unwrap_or("");
        assert!(line.starts_with(want), "{first} {every} {today}: {line}");
    }
}

#[test]
fn loans_net_per_person_and_settle() {
    let bed = bed();
    let call = |a: Value| bed.call("loans", a);
    assert_eq!(
        call(json!({"action": "they_owe", "person": "rahul", "amount": 500, "currency": "inr"})),
        "Noted. Rahul owes you 500.00 INR now."
    );
    assert_eq!(
        call(json!({"action": "i_owe", "person": "Rahul", "amount": 200})),
        "Noted. Rahul owes you 300.00 INR now."
    );
    assert_eq!(
        call(json!({"action": "i_owe", "person": "priya", "amount": 80, "note": "dinner"})),
        "Noted. You owe Priya 80.00 INR now."
    );
    assert_eq!(call(json!({"action": "list"})), "Rahul owes you 300.00 INR\nYou owe Priya 80.00 INR");
    assert_eq!(shown(&bed), "Money owed");
    assert_eq!(call(json!({"action": "list", "person": "rahul"})), "Rahul owes you 300.00 INR");
    assert_eq!(
        call(json!({"action": "settle", "person": "rahul", "amount": 900})),
        "That is more than what is open: Rahul owes you 300.00 INR."
    );
    assert_eq!(
        call(json!({"action": "settle", "person": "rahul", "amount": 100})),
        "Noted. Rahul owes you 200.00 INR now."
    );
    assert_eq!(call(json!({"action": "settle", "person": "priya"})), "Noted. You and Priya are even.");
    assert_eq!(bed.core.store.undo(), "Undone: loan with Priya");
    assert_eq!(call(json!({"action": "list", "person": "priya"})), "You owe Priya 80.00 INR");
    assert_eq!(
        stored(&bed, "loans")[2].to_string(),
        r#"{"date":"2026-03-10","person":"Priya","currency":"INR","amount":-80.0,"note":"dinner"}"#
    );
}

#[test]
fn loans_refusals_write_nothing() {
    let bed = bed();
    let call = |a: Value| bed.call("loans", a);
    assert_eq!(call(json!({"action": "they_owe", "amount": 5})), "With whom?");
    assert_eq!(call(json!({"action": "they_owe", "person": "Sam"})), "How much?");
    assert_eq!(call(json!({"action": "settle", "person": "Sam"})), "Nothing is open with Sam.");
    assert_eq!(call(json!({"action": "list"})), "Nobody owes anybody anything.");
    for cur in ["USD", "EUR"] {
        call(json!({"action": "they_owe", "person": "Sam", "amount": 5, "currency": cur}));
    }
    assert_eq!(call(json!({"action": "settle", "person": "Sam"})), "Which currency?");
    assert_eq!(stored(&bed, "loans").as_array().unwrap().len(), 2);
    assert_eq!(bed.core.store.undo_labels().len(), 2);
}

#[test]
fn existing_files_load_unchanged() {
    let bed = bed();
    seed(&bed, "expenses", json!([spent(4200.0, "food", "INR", "2026-03-10")]));
    seed(&bed, "budgets", json!({"food": {"amount": 6000.0, "currency": "INR"}}));
    seed(
        &bed,
        "subscriptions",
        json!({"rent": {"amount": 20000.0, "every": "month",
                                               "first": "2024-01-31", "currency": "INR"}}),
    );
    seed(
        &bed,
        "loans",
        json!([{"date": "2026-02-02", "person": "Rahul", "currency": "INR",
                                "amount": 500.0, "note": ""}]),
    );
    let names = ["expenses", "budgets", "subscriptions", "loans"];
    let before = names.map(|n| file(&bed, n));
    assert_eq!(
        bed.call("budgets", json!({"action": "status"})),
        "food: 4,200.00 of 6,000.00 INR, 1,800.00 left"
    );
    assert!(bed.call("expenses", json!({"action": "summary"})).starts_with("Spent this month: 4,200.00 INR"));
    assert!(
        bed.call("subscriptions", json!({"action": "list"}))
            .starts_with("About 20,000.00 INR a month, 240,000.00 INR a year.")
    );
    assert_eq!(bed.call("loans", json!({"action": "list"})), "Rahul owes you 500.00 INR");
    assert_eq!(names.map(|n| file(&bed, n)), before);
}
