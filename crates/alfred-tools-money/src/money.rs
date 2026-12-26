//! expenses, budgets, subscriptions, loans: ~/.alfred/<name>.json, amounts are f64 as stored.
use alfred_core::store::JsonExt;
use alfred_core::text::commas;
use alfred_core::tool::{number, string};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, Value, bail, json};
use chrono::{Datelike, Duration, NaiveDate};

const PERIODS: [&str; 5] = ["today", "week", "month", "year", "all"];

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "expenses",
            "Logs what the user spends and totals it: 'I spent 350 on lunch', 'how much this month', \
             'how much on fuel'.",
            expenses,
        )
        .param("action", string("add | summary | remove_last"))
        .param("amount", number(""))
        .param("currency", string("ISO code if said or known; otherwise leave out."))
        .param("category", string("One word: food, transport, fuel, rent, shopping, bills..."))
        .param("note", string(""))
        .param("date", string("YYYY-MM-DD if not today."))
        .param("period", string("For summary: today | week | month | year | all."))
        .required(&["action"]),
    );
    reg.add(
        Tool::new(
            "budgets",
            "Monthly spending limits per category, measured against the expenses log: 'set a food \
             budget of 6000', 'how are my budgets'.",
            budgets,
        )
        .param("action", string("set | status | remove"))
        .param(
            "category",
            string("The same word as in expenses, e.g. 'food'. Leave out for all spending together."),
        )
        .param("amount", number("The limit per month."))
        .param("currency", string("ISO code if the user said one."))
        .required(&["action"]),
    );
    reg.add(
        Tool::new(
            "subscriptions",
            "Keeps track of regular payments: subscriptions, rent, insurance, bills ('Netflix is 649 \
             a month', 'what do my subscriptions cost', 'which bills are due'). It only keeps the \
             list; it never pays or cancels anything.",
            subscriptions,
        )
        .param("action", string("add | list | remove"))
        .param("title", string("e.g. 'netflix'."))
        .param("amount", number(""))
        .param("currency", string("ISO code if said or known; otherwise leave out."))
        .param("every", string("week | month | quarter | year. Default month."))
        .param("next_payment", string("YYYY-MM-DD. Ask if the user did not say."))
        .required(&["action"]),
    );
    reg.add(
        Tool::new(
            "loans",
            "Remembers money between the user and other people: 'I lent Rahul 500', 'I owe Priya for \
             dinner', 'Rahul paid me back', 'who owes me money'. It only keeps the record; it never \
             moves money.",
            loans,
        )
        .param("action", string("they_owe | i_owe | settle (paid back, either way) | list"))
        .param("person", string(""))
        .param("amount", number("With settle: leave out when all of it was paid."))
        .param("currency", string("ISO code if the user said one."))
        .param("note", string("What it was for."))
        .required(&["action"]),
    );
}

// ---- shared helpers ----
pub(crate) fn action(args: &Args, allowed: &[&str], default: &str, aliases: &[(&str, &str)]) -> Res<String> {
    let mut a = args.str_or("action", default).to_lowercase().replace([' ', '-'], "_");
    if a.is_empty() {
        a = default.into();
    }
    if let Some((_, to)) = aliases.iter().find(|(from, _)| *from == a) {
        a = (*to).into();
    }
    if !allowed.contains(&a.as_str()) {
        bail!("Unknown action. Use {}.", allowed.join(", "));
    }
    Ok(a)
}

/// Python's round(x, 2): correct rounding of the binary value, ties to even.
pub(crate) fn round2(x: f64) -> f64 {
    format!("{x:.2}").parse().unwrap_or(x)
}

/// Python's f"{x:g}".
pub(crate) fn g(x: f64) -> String {
    let sci = format!("{x:.5e}");
    let Some((mantissa, exp)) = sci.split_once('e') else { return sci };
    let exp: i32 = exp.parse().unwrap_or(0);
    let trim = |s: &str| {
        if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_owned() } else { s.to_owned() }
    };
    if !(-4..6).contains(&exp) {
        return format!("{}e{}{:02}", trim(mantissa), if exp < 0 { '-' } else { '+' }, exp.abs());
    }
    trim(&format!("{x:.*}", (5 - exp).max(0) as usize))
}

fn day(args: &Args, key: &str) -> Res<Option<NaiveDate>> {
    let raw = args.str(key);
    if raw.is_empty() {
        return Ok(None);
    }
    match parse_day(&raw) {
        Some(d) => Ok(Some(d)),
        None => bail!("I need the date as YYYY-MM-DD."),
    }
}

fn parse_day(raw: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok().filter(|_| raw.len() == 10)
}

fn iso(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

fn amount_text(v: f64, currency: &str) -> String {
    format!("{} {currency}", commas(v, 2)).trim().to_owned()
}

/// Totals per key, in the order first seen (a Python dict).
fn add<K: PartialEq>(totals: &mut Vec<(K, f64)>, key: K, value: f64) {
    match totals.iter_mut().find(|(k, _)| *k == key) {
        Some((_, v)) => *v += value,
        None => totals.push((key, value)),
    }
}

/// {currency: amount} as '1,200.00 INR and 40.00 USD'.
fn money(amounts: &[(String, f64)]) -> String {
    amounts.iter().map(|(c, v)| amount_text(*v, c)).collect::<Vec<_>>().join(" and ")
}

fn load_list(ctx: &ToolCtx, name: &str) -> Res<Vec<Value>> {
    let mut data = ctx.core.store.load(name, json!([]))?;
    Ok(std::mem::take(data.arr()))
}

fn today(ctx: &ToolCtx) -> NaiveDate {
    ctx.core.clock.now().date()
}

fn last_currency(log: &[Value]) -> String {
    log.last().map_or("", |e| e.s("currency")).to_owned()
}

// ---- expenses ----
type ByCategory = Vec<((String, String), f64)>;
type Totals = (Vec<(String, f64)>, ByCategory, usize);

fn category_of(e: &Value) -> &str {
    e.get("category").and_then(Value::as_str).unwrap_or("other")
}

/// ([(currency, total)], [((category, currency), total)], number of entries).
fn totals(ctx: &ToolCtx, period: &str, category: &str) -> Res<Totals> {
    let now = today(ctx);
    let start = match period {
        "today" => Some(now),
        "week" => Some(now - Duration::days(now.weekday().num_days_from_monday().into())),
        "month" => now.with_day(1),
        "year" => NaiveDate::from_ymd_opt(now.year(), 1, 1),
        _ => None,
    };
    let (start, end) = (start.map(iso).unwrap_or_default(), iso(now));
    let (mut total, mut by_cat, mut n) = (vec![], vec![], 0);
    for e in load_list(ctx, "expenses")? {
        let (cat, date) = (category_of(&e), e.s("date"));
        // A future-dated entry is not spent yet.
        if start.as_str() <= date && date <= end.as_str() && (category.is_empty() || category == cat) {
            add(&mut total, e.s("currency").to_owned(), e.n("amount"));
            add(&mut by_cat, (cat.to_owned(), e.s("currency").to_owned()), e.n("amount"));
            n += 1;
        }
    }
    Ok((total, by_cat, n))
}

// ---- budgets ----
fn spent(ctx: &ToolCtx, category: &str, currency: &str) -> Res<f64> {
    let month = today(ctx).format("%Y-%m").to_string();
    Ok(load_list(ctx, "expenses")?
        .iter()
        .filter(|e| {
            e.s("date").starts_with(&month)
                && (category == "overall" || e.s("category") == category)
                && (currency.is_empty() || [currency, ""].contains(&e.s("currency")))
        })
        // fold, not sum(): an empty f64 sum is -0.0 and would be spoken as "-0.00".
        .fold(0.0, |t, e| t + e.n("amount")))
}

fn budget_line(ctx: &ToolCtx, category: &str, b: &Value) -> Res<(f64, String)> {
    let (limit, cur) = (b.n("amount"), b.s("currency"));
    let spent = spent(ctx, category, cur)?;
    let left = limit - spent;
    let tail =
        if left >= 0.0 { format!("{} left", commas(left, 2)) } else { format!("{} over", commas(-left, 2)) };
    let text = format!("{category}: {} of {} {cur}, {tail}", commas(spent, 2), commas(limit, 2));
    Ok((spent / limit, text.replace("  ", " ")))
}

/// '' or a sentence when a budget is 80% used.
fn budget_warning(ctx: &ToolCtx, category: &str) -> Res<String> {
    let data = ctx.core.store.load("budgets", json!({}))?;
    let mut out = vec![];
    for c in [category, "overall"] {
        if let Some(b) = data.get(c) {
            let (share, text) = budget_line(ctx, c, b)?;
            if share >= 0.8 {
                out.push(format!("Budget watch: {text}."));
            }
        }
    }
    Ok(out.join(" "))
}

fn budgets(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let action = args.choice("action", &["set", "status", "remove"], "status")?;
    let mut category = args.str("category").to_lowercase();
    if category.is_empty() {
        category = "overall".into();
    }
    let store = &ctx.core.store;
    if action == "set" {
        let amount = args.num("amount", 0.0)?;
        if !(amount > 0.0 && amount < 1e12) {
            bail!("What should the monthly limit be?");
        }
        let mut currency = args.str("currency").to_uppercase();
        if currency.is_empty() {
            currency = last_currency(&load_list(ctx, "expenses")?);
        }
        store.change("budgets", json!({}), &format!("budget for {category}"), |d| {
            d.obj().insert(category.clone(), json!({"amount": amount, "currency": currency}));
        })?;
        let said = format!("Budget for {category} set to {} {currency} a month.", commas(amount, 2));
        return Ok(said.replace("  ", " "));
    }
    if action == "remove" {
        let gone = store.change("budgets", json!({}), &format!("remove the {category} budget"), |d| {
            d.obj().shift_remove(&category).is_some()
        })?;
        return Ok(if gone {
            format!("Removed the {category} budget.")
        } else {
            format!("There is no {category} budget.")
        });
    }
    let mut data = store.load("budgets", json!({}))?;
    let mut rows: Vec<_> = data.obj().iter().collect();
    if rows.is_empty() {
        return Ok("No budgets are set.".into());
    }
    rows.sort_by(|a, b| a.0.cmp(b.0));
    let lines =
        rows.into_iter().map(|(c, b)| budget_line(ctx, c, b).map(|l| l.1)).collect::<Res<Vec<_>>>()?;
    let text = lines.join("\n");
    ctx.show("Budgets", &text);
    Ok(text)
}

fn expenses(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let aliases = [("total", "summary"), ("list", "summary"), ("undo", "remove_last")];
    let action = action(args, &["add", "summary", "remove_last"], "summary", &aliases)?;
    let mut category = args.str("category").to_lowercase();
    let store = &ctx.core.store;
    if action == "add" {
        let amount = round2(args.num("amount", 0.0)?);
        let date = day(args, "date")?.unwrap_or_else(|| today(ctx));
        if !(amount > 0.0 && amount < 1e12) {
            bail!("How much was it?");
        }
        if category.is_empty() {
            category = "other".into();
        }
        let (note, said) = (args.str("note"), args.str("currency"));
        let currency = store.change("expenses", json!([]), &format!("expense of {}", g(amount)), |d| {
            let log = d.arr();
            // No currency said: the one used last time.
            let currency = if said.is_empty() { last_currency(log) } else { said.clone() }.to_uppercase();
            log.push(json!({"date": iso(date), "amount": amount, "category": category,
                            "note": note, "currency": currency}));
            currency
        })?;
        let mut month = money(&totals(ctx, "month", "")?.0);
        if month.is_empty() {
            month = "nothing".into();
        }
        let text =
            format!("Logged {} {currency} for {category}. This month so far: {month}.", commas(amount, 2));
        let warning = budget_warning(ctx, &category)?;
        return Ok(format!("{} {warning}", text.replace("  ", " ")).trim().to_owned());
    }
    if action == "remove_last" {
        let gone = store.change("expenses", json!([]), "remove last expense", |d| d.arr().pop())?;
        return Ok(match gone {
            Some(e) => {
                format!("Removed {} for {}.", commas(e.n("amount"), 2), category_of(&e))
            }
            None => "There is nothing to remove.".into(),
        });
    }
    let mut period = args.str_or("period", "month").to_lowercase();
    if period.is_empty() {
        period = "month".into();
    }
    if !PERIODS.contains(&period.as_str()) {
        bail!("The period can be today, week, month, year or all.");
    }
    let (total, mut by_cat, n) = totals(ctx, &period, &category)?;
    let when = match period.as_str() {
        "today" => "today".to_owned(),
        "all" => "in all".to_owned(),
        p => format!("this {p}"),
    };
    if n == 0 {
        let what = if category.is_empty() { category } else { format!(" for {category}") };
        return Ok(format!("Nothing logged {when}{what}."));
    }
    by_cat.sort_by(|a, b| b.1.total_cmp(&a.1));
    let lines: Vec<_> = by_cat
        .iter()
        .map(|((cat, cur), v)| format!("{cat}: {} {cur}", commas(*v, 2)).trim().to_owned())
        .collect();
    let text = format!("Spent {when}: {} over {n} entries.\n{}", money(&total), lines.join("\n"));
    ctx.show("Expenses", &text);
    Ok(text)
}

// ---- subscriptions ----
fn per_year(every: &str) -> Option<f64> {
    match every {
        "week" => Some(52.0),
        "month" => Some(12.0),
        "quarter" => Some(4.0),
        "year" => Some(1.0),
        _ => None,
    }
}

/// The day `first.day()` of the month `n` months after `first`, clamped to the month's end.
fn months_after(first: NaiveDate, n: i32) -> Option<NaiveDate> {
    first.checked_add_months(chrono::Months::new(u32::try_from(n).ok()?))
}

/// The first payment day on or after today. One on the 31st falls on the last day of a
/// shorter month.
pub(crate) fn next_due(first: NaiveDate, every: &str, today: NaiveDate) -> Option<NaiveDate> {
    if first >= today {
        return Some(first);
    }
    let step = match every {
        "week" => return Some(today + Duration::days((first - today).num_days().rem_euclid(7))),
        "month" => 1,
        "quarter" => 3,
        "year" => 12,
        _ => return None,
    };
    let months = (today.year() - first.year()) * 12 + today.month() as i32 - first.month() as i32;
    let mut n = months / step * step;
    loop {
        let day = months_after(first, n)?;
        if day >= today {
            return Some(day);
        }
        n += step;
    }
}

struct Payment {
    due: NaiveDate,
    title: String,
    amount: f64,
    currency: String,
    every: String,
}

/// Every stored payment that is readable, soonest first.
fn payments(ctx: &ToolCtx, today: NaiveDate) -> Res<Vec<Payment>> {
    let mut data = ctx.core.store.load("subscriptions", json!({}))?;
    let mut rows: Vec<_> = data
        .obj()
        .iter()
        .filter_map(|(title, s)| {
            let every = s.s("every").to_owned();
            per_year(&every)?;
            s.get("amount")?;
            Some(Payment {
                due: next_due(parse_day(s.s("first"))?, &every, today)?,
                title: title.clone(),
                amount: s.n("amount"),
                currency: s.s("currency").to_owned(),
                every,
            })
        })
        .collect();
    rows.sort_by(|a, b| (a.due, &a.title).cmp(&(b.due, &b.title)));
    Ok(rows)
}

fn subscriptions(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let action = action(args, &["add", "list", "remove"], "list", &[])?;
    let (title, today) = (args.str("title").to_lowercase(), today(ctx));
    let store = &ctx.core.store;
    if action == "add" {
        let mut every = args.str_or("every", "month").to_lowercase();
        if every.is_empty() {
            every = "month".into();
        }
        if per_year(&every).is_none() {
            bail!("It can be paid every week, month, quarter or year.");
        }
        let (amount, first) = (round2(args.num("amount", 0.0)?), day(args, "next_payment")?);
        let first = first.filter(|_| !title.is_empty() && amount > 0.0 && amount < 1e12);
        let Some(first) = first else {
            bail!("I need what it is, how much, and when the next payment is.");
        };
        store.change("subscriptions", json!({}), &format!("payment {title}"), |d| {
            let data = d.obj();
            let mut currency = args.str("currency");
            if currency.is_empty() {
                currency = data.values().next_back().map_or("", |s| s.s("currency")).to_owned();
            }
            data.insert(
                title.clone(),
                json!({"amount": amount, "every": every, "first": iso(first),
                       "currency": currency.to_uppercase()}),
            );
        })?;
        let next = next_due(first, &every, today).unwrap_or(first);
        return Ok(format!(
            "Noted: {title}, {} every {every}, next on {}.",
            commas(amount, 2),
            next.format("%d %B")
        ));
    }
    if action == "remove" {
        let label = format!("remove payment {title}");
        let gone =
            store.change("subscriptions", json!({}), &label, |d| d.obj().shift_remove(&title).is_some())?;
        return Ok(if gone {
            format!("Removed {title} from the list. This does not cancel it with the company.")
        } else {
            format!("I have no payment called '{title}'.")
        });
    }
    let rows = payments(ctx, today)?;
    if rows.is_empty() {
        return Ok("No regular payments yet. Say, for example, 'Netflix is 649 a month, next on \
                   the 5th'."
            .into());
    }
    let mut monthly: Vec<(String, f64)> = vec![];
    for p in &rows {
        let times = per_year(&p.every).unwrap_or(0.0);
        add(&mut monthly, p.currency.clone(), p.amount * times / 12.0);
    }
    let yearly: Vec<_> = monthly.iter().map(|(c, v)| (c.clone(), v * 12.0)).collect();
    let lines: Vec<_> = rows
        .iter()
        .map(|p| {
            let cost = amount_text(p.amount, &p.currency);
            format!("{}: {} {cost}, every {}", p.due.format("%d %b"), p.title, p.every)
        })
        .collect();
    let text = format!("About {} a month, {} a year.\n{}", money(&monthly), money(&yearly), lines.join("\n"));
    ctx.show("Regular payments", &text);
    Ok(text)
}

// ---- loans ----
/// ((person, currency), open amount), settled ones left out.
fn balances(log: &[Value]) -> ByCategory {
    let mut out = vec![];
    for e in log {
        add(&mut out, (e.s("person").to_owned(), e.s("currency").to_owned()), e.n("amount"));
    }
    out.into_iter().map(|(k, v)| (k, round2(v))).filter(|(_, v)| *v != 0.0).collect()
}

fn owes(person: &str, currency: &str, v: f64) -> String {
    let amount = amount_text(v.abs(), currency);
    if v > 0.0 { format!("{person} owes you {amount}") } else { format!("You owe {person} {amount}") }
}

/// Python's str.title().
fn title_words(text: &str) -> String {
    let mut inside = false;
    text.chars()
        .map(|c| {
            let out = if inside { c.to_lowercase().collect::<String>() } else { c.to_uppercase().collect() };
            inside = c.is_alphabetic();
            out
        })
        .collect()
}

fn loans(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let action = action(args, &["they_owe", "i_owe", "settle", "list"], "list", &[])?;
    let (person, currency) = (title_words(&args.str("person")), args.str("currency").to_uppercase());
    let amount = round2(args.num("amount", 0.0)?);
    if action == "list" {
        let rows: Vec<_> = balances(&load_list(ctx, "loans")?)
            .iter()
            .filter(|((who, _), _)| person.is_empty() || *who == person)
            .map(|((who, cur), v)| owes(who, cur, *v))
            .collect();
        if rows.is_empty() {
            return Ok(if person.is_empty() {
                "Nobody owes anybody anything.".into()
            } else {
                format!("Nothing is open with {person}.")
            });
        }
        let text = rows.join("\n");
        ctx.show("Money owed", &text);
        return Ok(text);
    }
    if person.is_empty() {
        bail!("With whom?");
    }
    if !(0.0..1e12).contains(&amount) || (action != "settle" && amount == 0.0) {
        bail!("How much?");
    }
    let (note, date) = (args.str("note"), iso(today(ctx)));
    ctx.core.store.change("loans", json!([]), &format!("loan with {person}"), |d| {
        let log = d.arr();
        let mut cur = if currency.is_empty() { last_currency(log) } else { currency.clone() };
        let mut change = if action == "they_owe" { amount } else { -amount };
        if action == "settle" {
            let mut open_rows = balances(log)
                .into_iter()
                .filter(|((who, c), _)| *who == person && (currency.is_empty() || *c == currency));
            let Some(((_, c), left)) = open_rows.next() else {
                return format!("Nothing is open with {person}.");
            };
            if open_rows.next().is_some() {
                return "Which currency?".to_owned();
            }
            if amount > left.abs() {
                return format!("That is more than what is open: {}.", owes(&person, &c, left));
            }
            change = if amount == 0.0 {
                -left
            } else if left > 0.0 {
                -amount
            } else {
                amount
            };
            cur = c;
        }
        log.push(json!({"date": date, "person": person, "currency": cur, "amount": change,
                        "note": note}));
        match balances(log).iter().find(|((who, c), _)| *who == person && *c == cur) {
            Some((_, now)) => format!("Noted. {} now.", owes(&person, &cur, *now)),
            None => format!("Noted. You and {person} are even."),
        }
    })
}
