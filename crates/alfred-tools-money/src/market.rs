//! Market quotes and the price watchlist: one cached fetch per symbol, one timer that is armed
//! only while something is watched. data/watchlist.json is a list of watch objects.
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Weak};

use alfred_core::net::{Req, quote as url_quote};
use alfred_core::services::{Market, Prompt, Quote};
use alfred_core::store::{JsonExt, atomic_write_json};
use alfred_core::text::{commas, squeeze};
use alfred_core::time::TimerSlot;
use alfred_core::tool::{Scheduling, number, plain, string};
use alfred_core::{
    AlfredError, Args, Core, Lifecycle, Registry, Res, Services, Tool, ToolCtx, Value, bail, json,
};
use parking_lot::Mutex;

use crate::money::{action, g};

const URL: &str = "https://query1.finance.yahoo.com/v8/finance/chart/";
const QUOTE_TTL_S: f64 = 60.0;
const CHECK_S: f64 = 300.0;
const MAX_WATCHES: usize = 15;
/// A threshold alert re-arms once the price is 0.5% back past the line.
const HYSTERESIS: f64 = 0.005;
const RULES: [&str; 3] = ["threshold_above", "threshold_below", "pct_delta"];
/// The endpoint turns away clients that do not look like a browser.
const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 \
                          (KHTML, like Gecko) Version/17.2.1 Safari/605.1.15";
const INDICES: [&str; 3] = ["^GSPC", "^IXIC", "BTC-USD"];

/// 'bitcoin' -> "BTC-USD", 's&p 500' -> "^GSPC", 'nvda' -> "NVDA"; "" when unusable.
pub fn normalize(raw: &str) -> String {
    let upper = squeeze(&raw.to_uppercase());
    let mut s = match upper.as_str() {
        "APPLE" => "AAPL",
        "NVIDIA" => "NVDA",
        "MICROSOFT" => "MSFT",
        "TESLA" => "TSLA",
        "AMAZON" => "AMZN",
        "GOOGLE" | "ALPHABET" => "GOOGL",
        "FACEBOOK" => "META",
        "BITCOIN" => "BTC-USD",
        "ETHEREUM" => "ETH-USD",
        "SOLANA" => "SOL-USD",
        "S&P 500" | "S&P" | "SP500" | "S AND P 500" => "^GSPC",
        "NASDAQ" => "^IXIC",
        "DOW" | "DOW JONES" => "^DJI",
        "GOLD" => "GC=F",
        "OIL" | "CRUDE" => "CL=F",
        "SILVER" => "SI=F",
        other => other,
    }
    .to_owned();
    if ["BTC", "ETH", "SOL", "DOGE", "XRP", "ADA"].contains(&s.as_str()) {
        s += "-USD";
    }
    let ok = (1..=15).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b"^.=-".contains(&b));
    if ok { s } else { String::new() }
}

fn known_name(symbol: &str) -> Option<&'static str> {
    Some(match symbol {
        "^GSPC" => "S&P 500",
        "^IXIC" => "Nasdaq",
        "^DJI" => "Dow Jones",
        "BTC-USD" => "Bitcoin",
        "ETH-USD" => "Ethereum",
        "GC=F" => "Gold",
        "CL=F" => "Oil",
        "SI=F" => "Silver",
        _ => return None,
    })
}

fn price_text(price: f64, currency: &str) -> String {
    format!("{} {currency}", commas(price, 2)).trim().to_owned()
}

fn float(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()).filter(|x| x.is_finite())
}

/// Python truthiness of w.get("active", True).
fn active(w: &Value) -> bool {
    match w.get("active") {
        None => true,
        Some(v) => !matches!(plain(v).as_str(), "" | "false" | "0"),
    }
}

fn to_value(q: &Quote) -> Value {
    json!({"symbol": q.symbol, "display_name": q.display_name, "price": q.price,
           "change_pct": q.change_pct, "currency": q.currency})
}

fn from_value(v: &Value) -> Quote {
    Quote {
        symbol: v.s("symbol").into(),
        display_name: v.s("display_name").into(),
        price: v.n("price"),
        change_pct: v.n("change_pct"),
        currency: v.s("currency").into(),
    }
}

#[derive(Default)]
struct Polling {
    running: bool,
    armed: bool,
}

pub struct MarketService {
    me: Weak<MarketService>,
    core: Arc<Core>,
    /// Weak: the bag holds this service.
    services: Weak<Services>,
    timer: TimerSlot,
    state: Mutex<Polling>,
    // shortcut: alert state is in memory, so a watch still past its line speaks once more
    // after a restart; persist it in the watch entry if that annoys.
    fired: Mutex<HashSet<String>>,
}

impl MarketService {
    pub fn new(core: Arc<Core>, services: &Arc<Services>) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            timer: TimerSlot::new(core.timers.clone()),
            core,
            services: Arc::downgrade(services),
            state: Mutex::default(),
            fired: Mutex::default(),
        })
    }

    fn path(&self) -> PathBuf {
        self.core.paths.data_file("watchlist.json")
    }

    // ---- quotes ----
    /// None for an unknown symbol; Err when the provider is down.
    fn fetch(&self, symbol: &str) -> Res<Option<Quote>> {
        let sym = normalize(symbol);
        if sym.is_empty() {
            return Ok(None);
        }
        let key = format!("quote:symbol={sym}");
        if let Some(hit) = self.core.cache.get(&key) {
            return Ok(Some(from_value(&hit)));
        }
        let req = Req::get(format!("{URL}{}", url_quote(&sym)))
            .header("User-Agent", USER_AGENT)
            .query("interval", "1d")
            .query("range", "1d")
            .timeout(6.0);
        let reply = self.core.net.send(&req)?;
        if reply.status == 404 {
            return Ok(None);
        }
        if reply.status != 200 {
            bail!("The market data service answered {}.", reply.status);
        }
        let Some(body) = reply.json() else { return Ok(None) };
        let meta = &body["chart"]["result"][0]["meta"];
        let Some(price) = float(&meta["regularMarketPrice"]) else { return Ok(None) };
        let prev = [&meta["chartPreviousClose"], &meta["previousClose"]]
            .into_iter()
            .find_map(|v| float(v).filter(|x| *x != 0.0))
            .unwrap_or(0.0);
        let name = known_name(&sym)
            .map(str::to_owned)
            .or_else(|| Some(plain(&meta["shortName"])).filter(|n| !n.is_empty()))
            .unwrap_or_else(|| sym.clone());
        let change = if prev != 0.0 { (price - prev) / prev * 100.0 } else { 0.0 };
        let q = Quote {
            display_name: name,
            price,
            change_pct: crate::money::round2(change),
            // An index is counted in points, not money.
            currency: if sym.starts_with('^') { String::new() } else { plain(&meta["currency"]) },
            symbol: sym,
        };
        self.core.cache.put(&key, to_value(&q), QUOTE_TTL_S);
        Ok(Some(q))
    }

    // ---- watchlist ----
    fn read_watches(&self) -> Res<Vec<Value>> {
        let mut data = self.core.store.load_file(&self.path(), json!([]))?;
        Ok(std::mem::take(data.arr())
            .into_iter()
            .filter(|w| active(w) && !w.s("symbol").is_empty())
            .collect())
    }

    /// Stores the watch (replacing the same rule on the same symbol) and arms the timer.
    pub fn add_watch(&self, symbol: &str, rule: &str, value: f64, name: &str) -> Res<Value> {
        let sym = normalize(symbol);
        if sym.is_empty() || !RULES.contains(&rule) {
            bail!("I need a ticker symbol and a price or a percentage to watch.");
        }
        let name = match name {
            "" => known_name(&sym).unwrap_or(&sym).to_owned(),
            n => n.to_owned(),
        };
        let item = json!({
            "watch_id": format!("mkt_{:08x}", rand::random::<u32>()), "symbol": sym,
            "rule_type": rule, "threshold_value": value,
            "created_at": self.core.clock.now().format("%Y-%m-%dT%H:%M:%S").to_string(),
            "active": true, "display_name": name});
        let label = format!("watch on {name}");
        self.core.store.change_file(&self.path(), json!([]), 2, &label, |d| {
            let data = d.arr();
            let same = |w: &Value| w.s("symbol") == sym && w.s("rule_type") == rule;
            let others = data.iter().filter(|w| w.is_object() && active(w) && !same(w)).count();
            if others >= MAX_WATCHES {
                return Err(AlfredError::user(format!(
                    "The watchlist is full at {MAX_WATCHES}. Remove one first."
                )));
            }
            data.retain(|w| !same(w));
            data.push(item.clone());
            Ok(())
        })??;
        self.arm();
        Ok(item)
    }

    /// How many watches went.
    pub fn remove_watch(&self, symbol_or_id: &str) -> Res<usize> {
        let (want, sym) = (symbol_or_id.trim(), normalize(symbol_or_id));
        let label = format!("remove the watch on {want}");
        let mut old = json!([]);
        let gone = self.core.store.change_file(&self.path(), json!([]), 2, "", |d| {
            old = d.clone();
            let data = d.arr();
            let before = data.len();
            data.retain(|w| {
                !(w.is_object() && (w.s("watch_id") == want || (!sym.is_empty() && w.s("symbol") == sym)))
            });
            before - data.len()
        })?;
        if gone > 0 {
            self.push_undo_removal(label, old);
        }
        self.arm();
        Ok(gone)
    }

    /// Its own undo entry, because restoring a watch has to arm the timer again.
    fn push_undo_removal(&self, label: String, old: Value) {
        let (me, core, path) = (self.me.clone(), self.core.clone(), self.path());
        let said: String = label.chars().take(120).collect();
        self.core.store.push_undo(
            &label,
            Box::new(move || {
                if let Err(e) = atomic_write_json(&path, &old, 2) {
                    log::error!("undo failed: {e}");
                    return format!("I could not undo {said}.");
                }
                // On a worker: undo holds the store lock, and arm() takes its own lock first.
                core.workers.spawn(
                    "market",
                    Box::new(move || {
                        if let Some(s) = me.upgrade() {
                            s.arm();
                        }
                    }),
                );
                format!("Undone: {said}")
            }),
        );
    }

    // ---- alerts ----
    /// One timer while there is something to watch; none otherwise.
    fn arm(&self) {
        let mut state = self.state.lock();
        // An unreadable file keeps the polling alive: it may be readable next time.
        if !state.running || self.read_watches().is_ok_and(|w| w.is_empty()) {
            self.timer.clear();
            state.armed = false;
        } else if !state.armed {
            state.armed = true;
            let me = self.me.clone();
            self.timer.arm(CHECK_S, move || {
                if let Some(s) = me.upgrade() {
                    s.tick();
                }
            });
        }
    }

    fn tick(self: Arc<Self>) {
        self.state.lock().armed = false;
        let workers = self.core.workers.clone();
        // The fetch must not block the timer thread.
        workers.spawn(
            "market",
            Box::new(move || {
                self.check();
                self.arm();
            }),
        );
    }

    /// One pass over the watchlist. Returns (and says) the alerts that fired.
    pub fn check(&self) -> Vec<String> {
        let mut said = vec![];
        for w in Market::watches(self) {
            let q = match self.fetch(w.s("symbol")) {
                Ok(Some(q)) => q,
                Ok(None) => continue,
                Err(e) => {
                    log::info!("market check stopped: {e}");
                    break; // provider down: the rest would only time out too
                }
            };
            let Some(text) = self.evaluate(&w, &q) else { continue };
            if let Some(s) = self.services.upgrade().and_then(|s| s.session.get()) {
                let key = format!("market_{}", w.s("watch_id"));
                s.say(Prompt::announce(text.clone()).key(&key));
            }
            said.push(text);
        }
        said
    }

    fn evaluate(&self, w: &Value, q: &Quote) -> Option<String> {
        let (rule, line) = (w.s("rule_type"), float(w.get("threshold_value")?)?);
        let (price, moved) = (q.price, q.change_pct.abs());
        let (met, clear) = match rule {
            "pct_delta" => (moved >= line, moved < line * 0.9),
            "threshold_above" => (price >= line, price < line * (1.0 - HYSTERESIS)),
            "threshold_below" => (price <= line, price > line * (1.0 + HYSTERESIS)),
            _ => return None,
        };
        let id = Some(w.s("watch_id")).filter(|i| !i.is_empty()).unwrap_or(w.s("symbol"));
        let mut fired = self.fired.lock();
        if clear {
            fired.remove(id);
        }
        if !met || !fired.insert(id.to_owned()) {
            return None;
        }
        let name = Some(w.s("display_name")).filter(|n| !n.is_empty()).unwrap_or(&q.display_name);
        let now = price_text(price, &q.currency);
        if rule == "pct_delta" {
            let way = if q.change_pct >= 0.0 { "up" } else { "down" };
            return Some(format!("{name} is {way} {moved:.1}% today, at {now}."));
        }
        let word = if rule == "threshold_above" { "risen above" } else { "fallen below" };
        Some(format!("{name} has {word} {}. It is at {now}.", price_text(line, &q.currency)))
    }
}

impl Market for MarketService {
    fn quote(&self, symbol: &str) -> Option<Quote> {
        self.fetch(symbol).unwrap_or_else(|e| {
            log::info!("quote failed: {e}");
            None
        })
    }
    fn watches(&self) -> Vec<Value> {
        self.read_watches().unwrap_or_else(|e| {
            log::warn!("watchlist not read: {e}");
            vec![]
        })
    }
}

impl Lifecycle for MarketService {
    fn name(&self) -> &'static str {
        "market"
    }
    fn start(&self) {
        self.state.lock().running = true;
        self.arm();
    }
    fn stop(&self) {
        self.state.lock().running = false;
        self.arm();
    }
}

// ---- the tool ----
pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "market_sentry",
            "Stock, crypto and index prices and price alerts: 'market update', 'how is NVDA doing', \
             'check Apple price', 'watch NVDA above 140', 'alert me if TSLA moves 5 percent', 'stop \
             watching BTC', 'what am I watching'. Alerts are checked every few minutes while the app \
             runs. It never trades.",
            market_sentry,
        )
        .param("action", string("summary | quote | watch | unwatch | list. Default summary."))
        .param("symbol", string("Ticker or asset name: 'NVDA', 'AAPL', 'BTC', 'Gold', 'S&P 500'."))
        .param("threshold", number("Price for a crossing alert."))
        .param("pct_delta", number("Percentage move for an alert; 5.0 means 5% either way today."))
        .scheduling(Scheduling::WhenIdle),
    );
}

fn quote_line(q: &Quote) -> String {
    let way = if q.change_pct >= 0.0 { "up" } else { "down" };
    let price = price_text(q.price, &q.currency);
    format!("{} is {way} {:.1}% at {price}", q.display_name, q.change_pct.abs())
}

fn rule_text(w: &Value) -> String {
    let value = w.n("threshold_value");
    match w.s("rule_type") {
        "threshold_above" => format!("it goes above {}", commas(value, 2)),
        "threshold_below" => format!("it goes below {}", commas(value, 2)),
        _ => format!("it moves {}% in a day", g(value)),
    }
}

fn market_sentry(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let aliases = [
        ("overview", "summary"),
        ("indices", "summary"),
        ("check", "quote"),
        ("price", "quote"),
        ("alert", "watch"),
        ("add", "watch"),
        ("remove", "unwatch"),
        ("watchlist", "list"),
        ("status", "list"),
    ];
    let allowed = ["summary", "quote", "watch", "unwatch", "list"];
    let action = action(args, &allowed, "summary", &aliases)?;
    ctx.services.market.need()?;
    let market = ctx.services.ext::<MarketService>()?;
    let symbol = args.str("symbol");
    if action == "summary" {
        let lines: Vec<_> = INDICES.iter().filter_map(|s| market.quote(s)).map(|q| quote_line(&q)).collect();
        return Ok(if lines.is_empty() {
            "I could not get market prices right now.".into()
        } else {
            format!("Markets today: {}.", lines.join(", "))
        });
    }
    if action == "list" {
        let watches = market.watches();
        if watches.is_empty() {
            return Ok("Nothing is on the watchlist.".into());
        }
        let (mut rows, mut live) = (vec![], true);
        for w in &watches {
            // After one failed quote the provider is taken as down: no more waiting.
            let q = if live { market.quote(w.s("symbol")) } else { None };
            live = q.is_some();
            let now = q.map_or_else(String::new, |q| {
                format!(", now {} {}", commas(q.price, 2), q.currency).trim_end().to_owned()
            });
            let name = Some(w.s("display_name")).filter(|n| !n.is_empty()).unwrap_or(w.s("symbol"));
            rows.push(format!("{name}: alert when {}{now}", rule_text(w)));
        }
        let text = rows.join("\n");
        ctx.show("Watchlist", &text);
        return Ok(text);
    }
    if symbol.is_empty() {
        bail!("Which stock or asset?");
    }
    if action == "unwatch" {
        return Ok(if market.remove_watch(&symbol)? > 0 {
            format!("Stopped watching {symbol}.")
        } else {
            format!("{symbol} is not on the watchlist.")
        });
    }
    let Some(q) = market.quote(&symbol) else {
        return Ok(format!("I could not get a price for {symbol} right now."));
    };
    if action == "quote" {
        return Ok(format!("{} today.", quote_line(&q)));
    }
    // A watch needs the live price to know which side of the line it starts on.
    let (value, rule) = if args.has("threshold") {
        let value = args.num("threshold", 0.0)?;
        (value, if value >= q.price { "threshold_above" } else { "threshold_below" })
    } else {
        (args.num("pct_delta", 5.0)?.abs(), "pct_delta")
    };
    if !(value > 0.0 && value < 1e12) {
        bail!("What price or percentage should I watch for?");
    }
    let w = market.add_watch(&q.symbol, rule, value, &q.display_name)?;
    let said = format!(
        "Watching {}: I will tell you once when {}. It is at {} {}",
        q.display_name,
        rule_text(&w),
        commas(q.price, 2),
        q.currency
    );
    Ok(format!("{}.", said.trim_end()))
}
