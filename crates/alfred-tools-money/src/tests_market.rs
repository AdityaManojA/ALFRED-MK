//! Ported from tests/test_market.py and the market_sentry half of test_tools_money.py.
use std::sync::Arc;

use alfred_core::services::Market;
use alfred_core::testkit::{TestBed, rt};
use alfred_core::{Event, EventKind, Lifecycle, Value, json};

use crate::market::{MarketService, normalize};

const CHECK_S: f64 = 300.0;

fn bed() -> (TestBed, Arc<MarketService>, Arc<dyn Lifecycle>) {
    let mut bed = TestBed::new();
    let lives = bed.install(rt(), crate::install).unwrap();
    let market = bed.services.ext::<MarketService>().unwrap();
    (bed, market, lives[0].clone())
}

fn chart(price: f64, prev: f64, currency: &str, name: &str) -> Value {
    json!({"chart": {"result": [{"meta": {"regularMarketPrice": price, "currency": currency,
                                          "chartPreviousClose": prev, "shortName": name}}]}})
}

fn serve(bed: &TestBed, part: &str, price: f64, prev: f64) {
    bed.net.on_json(&format!("finance/chart/{part}"), chart(price, prev, "USD", "NVIDIA"));
}

/// A new NVDA price, then the next timer run (which is past the 60 s quote cache).
fn tick(bed: &TestBed, price: f64) {
    serve(bed, "NVDA", price, 100.0);
    bed.time.advance(CHECK_S);
}

fn said(bed: &TestBed) -> Vec<String> {
    bed.session.texts()
}

fn watchlist(bed: &TestBed) -> Value {
    let text = std::fs::read_to_string(bed.core.paths.data_file("watchlist.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn normalize_aliases() {
    let names = ["s&p 500", "Nasdaq", "bitcoin", "btc", " nvda ", "RELIANCE.NS"];
    assert_eq!(names.map(normalize), ["^GSPC", "^IXIC", "BTC-USD", "BTC-USD", "NVDA", "RELIANCE.NS"]);
    assert_eq!((normalize(""), normalize("../etc/passwd")), (String::new(), String::new()));
}

#[test]
fn quote_parses_and_caches_for_a_minute() {
    let (bed, market, _) = bed();
    bed.net.on_json("finance/chart/NVDA", chart(131.5, 125.0, "USD", "NVIDIA Corporation"));
    let q = market.quote("nvidia").unwrap();
    assert_eq!(
        (q.symbol.as_str(), q.display_name.as_str(), q.price, q.change_pct, q.currency.as_str()),
        ("NVDA", "NVIDIA Corporation", 131.5, 5.2, "USD")
    );
    market.quote("NVDA");
    assert_eq!(bed.net.sent.lock().len(), 1);
    let sent = bed.net.sent.lock()[0].clone();
    assert_eq!(sent.query, [("interval".into(), "1d".into()), ("range".into(), "1d".into())]);
    bed.time.advance(60.0);
    market.quote("NVDA");
    assert_eq!(bed.net.sent.lock().len(), 2);
}

#[test]
fn index_has_a_name_and_no_currency_and_others_keep_theirs() {
    let (bed, market, _) = bed();
    bed.net.on_json("finance/chart/%5EGSPC", chart(5123.4, 5100.0, "USD", "S&P 500 INDEX"));
    bed.net.on_json("finance/chart/RELIANCE.NS", chart(2900.0, 100.0, "INR", "Reliance"));
    let q = market.quote("S&P 500").unwrap();
    assert_eq!((q.symbol.as_str(), q.display_name.as_str(), q.currency.as_str()), ("^GSPC", "S&P 500", ""));
    assert_eq!(market.quote("reliance.ns").unwrap().currency, "INR");
}

#[test]
fn outage_and_rubbish_give_none() {
    let (bed, market, _) = bed();
    bed.net.on_error("finance/chart/NVDA", "I could not reach it.");
    assert!(market.quote("NVDA").is_none());
    bed.net.on_bytes("finance/chart/NVDA", 429, b"");
    assert!(market.quote("NVDA").is_none());
    bed.net.on_bytes("finance/chart/NOPE", 404, b"");
    assert!(market.quote("NOPE").is_none());
    bed.net.on_json("finance/chart/ODD", json!({"chart": {"result": null}}));
    assert!(market.quote("ODD").is_none());
    assert!(market.quote("not a symbol!").is_none());
    assert_eq!(bed.net.sent.lock().len(), 4);
}

#[test]
fn no_timer_with_an_empty_watchlist() {
    let (bed, market, life) = bed();
    life.start();
    assert_eq!(bed.time.armed(), 0);
    market.add_watch("NVDA", "threshold_above", 140.0, "").unwrap();
    assert_eq!(bed.time.armed(), 1);
    market.add_watch("TSLA", "pct_delta", 5.0, "").unwrap();
    assert_eq!(bed.time.armed(), 1);
    market.remove_watch("nvda").unwrap();
    assert_eq!(bed.time.armed(), 1);
    assert_eq!(market.remove_watch("TSLA").unwrap(), 1);
    assert_eq!(market.remove_watch("TSLA").unwrap(), 0);
    assert_eq!(bed.time.armed(), 0);
}

#[test]
fn undoing_a_removal_arms_the_timer_again() {
    let (bed, market, life) = bed();
    life.start();
    market.add_watch("NVDA", "threshold_above", 140.0, "").unwrap();
    market.remove_watch("NVDA").unwrap();
    assert_eq!(bed.time.armed(), 0);
    assert_eq!(bed.core.store.undo(), "Undone: remove the watch on NVDA");
    assert_eq!((market.watches().len(), bed.time.armed()), (1, 1));
}

#[test]
fn watch_shape_replace_and_undo() {
    let (bed, market, _) = bed();
    let w = market.add_watch("nvidia", "threshold_above", 140.0, "NVIDIA").unwrap();
    let id = w["watch_id"].as_str().unwrap().to_owned();
    assert!(id.len() == 12 && id.starts_with("mkt_"));
    assert_eq!(
        watchlist(&bed).to_string(),
        format!(
            r#"[{{"watch_id":"{id}","symbol":"NVDA","rule_type":"threshold_above","threshold_value":140.0,"created_at":"2026-03-10T09:00:00","active":true,"display_name":"NVIDIA"}}]"#
        )
    );
    market.add_watch("NVDA", "threshold_above", 150.0, "").unwrap();
    assert_eq!(market.watches().len(), 1);
    assert_eq!(market.watches()[0]["threshold_value"], 150.0);
    assert!(bed.core.store.undo().starts_with("Undone: watch on"));
    assert_eq!(market.watches(), [w]);
}

#[test]
fn legacy_watchlist_loads_unchanged() {
    let (bed, market, life) = bed();
    let entry = |id: &str, symbol: &str, active: bool| {
        json!({"watch_id": id, "symbol": symbol, "rule_type": "pct_delta", "threshold_value": 5.0,
               "created_at": "2026-02-03T10:00:00", "active": active, "display_name": symbol})
    };
    let old = json!([entry("mkt_1a2b3c4d", "NVDA", true), entry("mkt_deadbeef", "TSLA", false)]);
    let path = bed.core.paths.data_file("watchlist.json");
    alfred_core::store::atomic_write_json(&path, &old, 2).unwrap();
    life.start();
    assert_eq!(market.watches(), [old[0].clone()]);
    assert_eq!((bed.time.armed(), watchlist(&bed)), (1, old.clone()));
    assert_eq!(market.remove_watch("mkt_1a2b3c4d").unwrap(), 1);
    assert_eq!((bed.time.armed(), watchlist(&bed)), (0, json!([old[1]])));
}

#[test]
fn watch_cap() {
    let (_bed, market, _) = bed();
    for i in 0..15 {
        market.add_watch(&format!("SYM{i}"), "pct_delta", 5.0, "").unwrap();
    }
    let full = market.add_watch("ONEMORE", "pct_delta", 5.0, "").unwrap_err();
    assert!(full.say.contains("full at 15"));
    market.add_watch("SYM3", "pct_delta", 7.0, "").unwrap(); // replacing is still allowed
    assert_eq!(market.watches().len(), 15);
    assert!(market.add_watch("NVDA", "status_change", 1.0, "").is_err());
}

#[test]
fn threshold_fires_once_per_crossing() {
    let (bed, market, life) = bed();
    life.start();
    let w = market.add_watch("NVDA", "threshold_above", 140.0, "NVIDIA").unwrap();
    for value in [130.0, 141.0, 145.0, 139.8] {
        tick(&bed, value); // 139.8 is inside the 0.5% band
    }
    assert_eq!(said(&bed), ["NVIDIA has risen above 140.00 USD. It is at 141.00 USD."]);
    let key = format!("market_{}", w["watch_id"].as_str().unwrap());
    assert_eq!(bed.session.said.lock()[0].key, key);
    tick(&bed, 138.0);
    tick(&bed, 142.0);
    assert_eq!((said(&bed).len(), bed.time.armed()), (2, 1));
}

#[test]
fn threshold_below_and_percentage_rules() {
    let (bed, market, life) = bed();
    life.start();
    market.add_watch("NVDA", "threshold_below", 120.0, "NVIDIA").unwrap();
    for value in [125.0, 119.0, 118.0] {
        tick(&bed, value);
    }
    assert_eq!(said(&bed), ["NVIDIA has fallen below 120.00 USD. It is at 119.00 USD."]);
    market.remove_watch("NVDA").unwrap();
    bed.session.said.lock().clear();
    market.add_watch("NVDA", "pct_delta", 5.0, "NVIDIA").unwrap();
    for value in [103.0, 94.0, 93.0, 96.0, 99.0, 106.0] {
        tick(&bed, value);
    }
    assert_eq!(
        said(&bed),
        ["NVIDIA is down 6.0% today, at 94.00 USD.", "NVIDIA is up 6.0% today, at 106.00 USD."]
    );
}

#[test]
fn outage_keeps_polling_and_stop_cancels() {
    let (bed, market, life) = bed();
    life.start();
    market.add_watch("NVDA", "threshold_above", 140.0, "").unwrap();
    market.add_watch("TSLA", "threshold_above", 300.0, "").unwrap();
    bed.net.on_error("finance/chart/", "I could not reach it.");
    bed.time.advance(CHECK_S);
    assert_eq!((said(&bed).len(), bed.net.sent.lock().len(), bed.time.armed()), (0, 1, 1));
    life.stop();
    assert_eq!(bed.time.armed(), 0);
}

// ---- the tool ----
fn call(bed: &TestBed, args: Value) -> String {
    bed.call("market_sentry", args)
}

fn quotes(bed: &TestBed) {
    bed.net.on_bytes("finance/chart/", 404, b"");
    serve(bed, "NVDA", 130.0, 128.41);
    bed.net.on_json("finance/chart/%5EGSPC", chart(5123.4, 5144.5, "USD", "x"));
}

#[test]
fn summary_and_quote() {
    let (bed, ..) = bed();
    quotes(&bed);
    assert_eq!(call(&bed, json!({})), "Markets today: S&P 500 is down 0.4% at 5,123.40.");
    assert_eq!(
        call(&bed, json!({"action": "check", "symbol": "nvda"})),
        "NVIDIA is up 1.2% at 130.00 USD today."
    );
    assert_eq!(call(&bed, json!({"action": "quote"})), "Which stock or asset?");
}

#[test]
fn outage_is_a_sentence_and_adds_no_watch() {
    let (bed, market, _) = bed();
    bed.net.on_error("finance/chart/", "I could not reach it.");
    assert_eq!(call(&bed, json!({"action": "summary"})), "I could not get market prices right now.");
    assert_eq!(
        call(&bed, json!({"action": "quote", "symbol": "NVDA"})),
        "I could not get a price for NVDA right now."
    );
    let watch = json!({"action": "watch", "symbol": "NVDA", "threshold": 140});
    assert!(call(&bed, watch).contains("could not"));
    assert!(market.watches().is_empty());
}

#[test]
fn watch_picks_the_rule_lists_and_unwatches() {
    let (bed, market, _) = bed();
    quotes(&bed);
    assert_eq!(call(&bed, json!({"action": "list"})), "Nothing is on the watchlist.");
    let watch = |extra: Value| {
        let mut args = json!({"action": "watch", "symbol": "NVDA"});
        args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        call(&bed, args)
    };
    assert_eq!(
        watch(json!({"threshold": 140})),
        "Watching NVIDIA: I will tell you once when it goes above 140.00. It is at 130.00 USD."
    );
    watch(json!({"threshold": 120}));
    watch(json!({"pct_delta": -3}));
    let rules: Vec<_> = market
        .watches()
        .iter()
        .map(|w| (w["rule_type"].as_str().unwrap().to_owned(), w["threshold_value"].as_f64().unwrap()))
        .collect();
    assert_eq!(
        rules,
        [("threshold_above".into(), 140.0), ("threshold_below".into(), 120.0), ("pct_delta".into(), 3.0)]
    );
    let listed = call(&bed, json!({"action": "list"}));
    let lines: Vec<_> = listed.lines().collect();
    assert_eq!(lines[0], "NVIDIA: alert when it goes above 140.00, now 130.00 USD");
    assert_eq!(lines[2], "NVIDIA: alert when it moves 3% in a day, now 130.00 USD");
    assert!(matches!(bed.seen(EventKind::ShowContent).pop(),
                     Some(Event::ShowContent { title, .. }) if title == "Watchlist"));
    watch(json!({}));
    assert_eq!(market.watches().last().unwrap()["threshold_value"], 5.0);
    assert_eq!(call(&bed, json!({"action": "unwatch", "symbol": "NVDA"})), "Stopped watching NVDA.");
    assert_eq!(call(&bed, json!({"action": "remove", "symbol": "TSLA"})), "TSLA is not on the watchlist.");
}

#[test]
fn needs_the_service() {
    let bed = TestBed::with(crate::register);
    assert_eq!(call(&bed, json!({})), "Market is not available right now.");
}
