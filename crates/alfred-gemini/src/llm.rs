//! One-shot calls. Every call has a deadline, walks a model ladder and never fails loudly.
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use alfred_core::bus::{Bus, Event};
use alfred_core::config::{Config, LIGHTEST_MODEL};
use alfred_core::logging::redact;
use alfred_core::net::{Net, Req, Resp};
use alfred_core::services::{Ask, KeyCheck, Llm, Pages, Tier};
use alfred_core::store::{JsonExt, Store};
use alfred_core::text::elide;
use alfred_core::time::Clock;
use alfred_core::{Core, Value, json};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use parking_lot::Mutex;
use sha2::{Digest, Sha256};

use crate::limits::{Why, key_check, refusal, rest_for, sentence, until_reset};
use crate::wire::usage;

/// A job waits for every step, so a model that hangs is left for the next one, and rests a minute.
const STEP_TIMEOUT_S: f64 = 12.0;
const HUNG_S: f64 = 60.0;
/// Up to this deadline somebody waits for the answer: after a model that hangs the backup gets half as much
/// again. A longer one is for work in the background, where it gets as much again.
const WAITED_FOR_S: f64 = 60.0;
/// With every model resting, the one that is free this soon is tried anyway.
const NEARLY_S: f64 = 5.0;
/// Grounding has its own small quota: after a refusal nobody asks for 15 minutes, twice as long after each
/// one in a row, but not past the hour at which the day's quota is fresh. Kept in the store SEARCH_PAUSE, so that every process knows.
const SEARCH_BREAKER_S: f64 = 900.0;
const SEARCH_BREAKER_CAP_S: f64 = 6.0 * 3600.0;
/// So long a search waits for another one, which may find out that the quota is gone.
const SEARCH_WAIT: Duration = Duration::from_secs(3);
const SEARCH_PAUSE: &str = "search_pause";
/// The API rejects shorter deadlines.
const MIN_TIMEOUT_S: f64 = 10.0;

thread_local! {
    /// A call blocks its thread, so this is the model of the caller, whoever else asks meanwhile.
    static ANSWERED: RefCell<Option<String>> = const { RefCell::new(None) };
}

#[derive(Default)]
struct Limits {
    /// (model, for search) -> resting until, and why
    resting: HashMap<(String, bool), (f64, Why)>,
    /// How often in a row a model was overloaded.
    busy: HashMap<String, i32>,
    /// What the last call that got nothing ran into, for the user.
    trouble: Option<String>,
}
pub struct Gemini {
    config: Arc<Config>,
    bus: Bus,
    net: Arc<dyn Net>,
    clock: Arc<dyn Clock>,
    store: Arc<Store>,
    limits: Mutex<Limits>,
    /// Held during a grounded search: two that start together would both be refused.
    searching: Mutex<()>,
}

/// The JSON inside a reply, tolerating the fences and prose a model wraps it in.
fn parse_json(raw: &str) -> Option<Value> {
    let mut starts: Vec<usize> = ['{', '['].iter().filter_map(|c| raw.find(*c)).collect();
    starts.sort_unstable(); // outermost first: a list of objects is a list
    // the first whole value: a stray bracket or a second object after it does no harm
    let first = |i: usize| serde_json::Deserializer::from_str(raw.get(i..)?).into_iter().next()?.ok();
    starts.into_iter().find_map(first)
}

/// Tells one key from another without holding it.
fn key_mark(key: &str) -> String {
    Sha256::digest(key.as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect()
}

fn reply_text(r: &Resp) -> String {
    let reply = r.json().unwrap_or_default();
    let parts = reply["candidates"][0]["content"]["parts"].as_array().cloned().unwrap_or_default();
    let said = parts.iter().filter(|p| p["thought"] != true).filter_map(|p| p["text"].as_str());
    said.collect::<String>().trim().to_owned()
}

/// (title, address) of the pages a grounded answer came from; the address is one of Google's that leads there.
fn sources(r: &Resp) -> Pages {
    let reply = r.json().unwrap_or_default();
    let chunks = reply["candidates"][0]["groundingMetadata"]["groundingChunks"].as_array().cloned();
    let page = |c: Value| {
        let of = |key| c["web"][key].as_str().map(str::to_owned);
        Some((of("title").unwrap_or_default(), of("uri")?))
    };
    chunks.unwrap_or_default().into_iter().filter_map(page).collect()
}

impl Gemini {
    pub fn new(core: &Core) -> Self {
        Self {
            config: core.config.clone(),
            bus: core.bus.clone(),
            net: core.net.clone(),
            clock: core.clock.clone(),
            store: core.store.clone(),
            limits: Mutex::default(),
            searching: Mutex::default(),
        }
    }

    /// How long grounded search stays closed for this key; None: it is open.
    fn search_pause(&self) -> Option<f64> {
        let saved = self.store.load(SEARCH_PAUSE, json!({})).ok()?;
        let left = saved.n("until") - self.clock.unix();
        // more than the cap (and rounding): the wall clock was set back
        let closed = left > 0.0 && left <= SEARCH_BREAKER_CAP_S + 1.0;
        (closed && saved.s("key") == key_mark(&self.config.api_key())).then_some(left)
    }
    /// Notes a refused search; how long the pause is.
    fn close_search(&self, key: &str) -> f64 {
        let (key, now) = (key_mark(key), self.clock.unix());
        let pause = self.store.change(SEARCH_PAUSE, json!({}), "", |d| {
            let before = if d.s("key") == key { d["refusals"].as_u64().unwrap_or(0) } else { 0 };
            let pause = (SEARCH_BREAKER_S * 2f64.powi(before.min(10) as i32)).min(SEARCH_BREAKER_CAP_S);
            let pause = pause.min(until_reset(now) + 60.0);
            *d = json!({"key": key, "until": now + pause, "refusals": before.min(10) + 1});
            pause
        });
        let pause = pause.unwrap_or_else(|e| {
            log::warn!("the search pause was not saved: {e}");
            SEARCH_BREAKER_S
        });
        log::warn!("grounded search is out of quota; paused for {:.0} minutes", pause / 60.0);
        pause
    }

    /// The model for the job first, then the backups; without those that rest. The flag: there is none, and
    /// quotas are why.
    fn usable(&self, job: &str, search: bool) -> (Vec<String>, bool) {
        let (models, quota, trouble) = self.rested(job, search);
        if trouble.is_some() {
            self.limits.lock().trouble = trouble;
        }
        (models, quota)
    }
    /// usable(), and what to tell the user when all of them rest.
    fn rested(&self, job: &str, search: bool) -> (Vec<String>, bool, Option<String>) {
        let all = self.config.models(job);
        let (now, limits) = (self.clock.mono(), self.limits.lock());
        let rest = |m: &String| {
            let one = |s| limits.resting.get(&(m.clone(), s)).copied().filter(|r| r.0 > now);
            let both = [one(false), if search { one(true) } else { None }];
            both.into_iter().flatten().max_by(|a, b| a.0.total_cmp(&b.0))
        };
        let warm: Vec<_> = all.iter().filter(|m| rest(m).is_none()).cloned().collect();
        if !warm.is_empty() {
            return (warm, false, None);
        }
        let rests: Vec<_> = all.iter().filter_map(|m| Some((rest(m)?, m.clone()))).collect();
        let is = |r: &((f64, Why), String), of: &[Why]| of.contains(&r.0.1);
        let quota = rests.iter().any(|r| is(r, &[Why::Quota, Why::Day]))
            && !rests.iter().any(|r| is(r, &[Why::Busy, Why::Hung]));
        // a dead connection looks like models that hang, so one of those is asked again all the same
        let hung = rests.iter().any(|r| is(r, &[Why::Hung]));
        let rests = rests.into_iter().filter(|r| !hung || is(r, &[Why::Hung]));
        let first = rests.min_by(|a, b| a.0.0.total_cmp(&b.0.0));
        let Some(((until, why), model)) = first else { return (vec![], false, None) };
        if until - now <= NEARLY_S {
            return (vec![model], false, None);
        }
        let trouble = Some(self.trouble_text(why, until));
        if hung {
            return (vec![model], false, trouble);
        }
        (vec![], quota, trouble)
    }
    fn trouble_text(&self, why: Why, until: f64) -> String {
        let left = until - self.clock.mono();
        let at = self.clock.now() + chrono::TimeDelta::seconds(left as i64);
        sentence(why, left, &at.format("%-I:%M %p").to_string())
    }

    /// The reply with its sources, and whether nothing but quotas stood in the way.
    fn run(
        &self,
        prompt: &str,
        parts: &[(Vec<u8>, String)],
        job: &str,
        timeout_s: f64,
        extra: Option<(&str, Value)>,
    ) -> (Option<(String, Pages)>, bool) {
        let key = self.config.api_key();
        if key.is_empty() {
            log::warn!("no Gemini API key is configured");
            self.limits.lock().trouble =
                Some("I need a Gemini API key for that. Add one in Settings.".into());
            return (None, false);
        }
        let search = extra.as_ref().is_some_and(|(k, _)| *k == "tools");
        // for all of them, and for each one
        let (timeout_s, each_s) = match timeout_s.max(MIN_TIMEOUT_S) {
            t if matches!(job, "steps" | "plan" | "light_steps") => (t, STEP_TIMEOUT_S),
            t if t > WAITED_FOR_S => (2.0 * t, t),
            t => (t + (t / 2.0).max(MIN_TIMEOUT_S), t),
        };
        let mut content: Vec<Value> = parts
            .iter()
            .map(|(data, mime)| json!({"inlineData": {"data": STANDARD.encode(data), "mimeType": mime}}))
            .collect();
        content.push(json!({"text": prompt}));
        let mut body = json!({"contents": [{"role": "user", "parts": content}]});
        if let Some((k, v)) = extra {
            body[k] = v;
        }
        let (mut quota, mut other) = (false, false);
        self.limits.lock().trouble = None;
        let started = self.clock.mono();
        let (models, quota_only) = self.usable(job, search);
        if models.is_empty() {
            return (None, quota_only); // everything rests: no request, so no more quota is spent
        }
        let closed = |left: f64| {
            let said = self.trouble_text(Why::Quota, self.clock.mono() + left);
            self.limits.lock().trouble = Some(said);
            (None, true)
        };
        for (model, n) in models.into_iter().zip(1..) {
            if search && let Some(left) = self.search_pause() {
                return closed(left);
            }
            let left = timeout_s - (self.clock.mono() - started);
            if left <= 0.0 {
                break; // do not double the wait
            }
            let limit = left.min(each_s).max(MIN_TIMEOUT_S);
            let url =
                format!("https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent");
            let req = Req::post(url).header("x-goog-api-key", &key).json(body.clone());
            let (asked, req) = (self.clock.mono(), req.timeout(limit));
            let reply = match self.net.send(&req) {
                Ok(r) => r,
                Err(e) => {
                    other = true;
                    log::warn!("{model}: {e}");
                    let now = self.clock.mono();
                    if now - asked >= limit {
                        log::info!("llm.rest model={model} why=hung s={HUNG_S:.0}");
                        self.limits.lock().resting.insert((model, search), (now + HUNG_S, Why::Hung));
                    }
                    continue;
                }
            };
            if reply.status < 400 {
                let text = reply_text(&reply);
                let used = usage(&reply.json().unwrap_or_default()["usageMetadata"]);
                if !text.is_empty() {
                    let mut limits = self.limits.lock();
                    limits.busy.remove(&model);
                    limits.trouble = None;
                    let s = self.clock.mono() - started;
                    log::info!("llm.answer job={job} model={model} try={n} s={s:.1} {used}");
                    ANSWERED.set(Some(model));
                    return (Some((text, sources(&reply))), false);
                }
                other = true;
                log::info!("{model}: empty reply {used}");
                continue;
            }
            let said = redact(&reply.text(), std::slice::from_ref(&key));
            log::warn!("{model}: {} {}", reply.status, elide(&said, 140));
            let mut limits = self.limits.lock();
            let strikes = limits.busy.get(&model).copied().unwrap_or(0);
            let Some((why, secs)) = rest_for(reply.status, &said, strikes, self.clock.unix()) else {
                other = true;
                continue;
            };
            let (quotas, delay) = refusal(&said);
            log::info!(
                "llm.rest model={model} search={search} why={why:?} s={secs:.0} quotas={quotas:?} delay={delay:?}"
            );
            match why {
                Why::Quota | Why::Day => quota = true,
                Why::Busy => {
                    other = true;
                    limits.busy.insert(model.clone(), strikes + 1);
                }
                Why::Hung | Why::Gone => {}
            }
            // grounding has its own quota: its 429 must not rest the model for plain text
            let grounding = search && matches!(why, Why::Quota | Why::Day);
            limits.resting.insert((model, grounding), (self.clock.mono() + secs, why));
            drop(limits);
            // a full minute, or a day of this model, is its own limit: the next one may still search
            let own = |q: &String| q.contains("PerMinute") || q.contains("PerModel");
            if grounding && (quotas.is_empty() || !quotas.iter().all(own)) {
                return closed(self.close_search(&key));
            }
        }
        let _ = self.usable(job, search); // notes the trouble when all of them rest now
        (None, quota && !other)
    }
    fn ask(&self, ask: &Ask, extra: Option<(&str, Value)>) -> Option<String> {
        let job = match ask.tier {
            Tier::Fast => "fast",
            Tier::Smart => "smart",
            Tier::Steps => "steps",
            Tier::Plan => "plan",
            Tier::LightSteps => "light_steps",
        };
        let (found, no_quota) = self.run(&ask.prompt, &ask.parts, job, ask.timeout_s, extra);
        if no_quota {
            self.bus.publish(Event::QuotaUsedUp);
        }
        found.map(|r| r.0)
    }
}

impl Llm for Gemini {
    fn text(&self, ask: &Ask) -> Option<String> {
        self.ask(ask, None)
    }
    fn json(&self, ask: &Ask) -> Option<Value> {
        let mut kind = json!({"responseMimeType": "application/json"});
        if matches!(ask.tier, Tier::Steps | Tier::Plan | Tier::LightSteps) {
            let level = if self.config.lite() { "low" } else { "medium" };
            kind["thinkingConfig"] = json!({"thinkingLevel": level});
        }
        if ask.medium_pictures {
            kind["mediaResolution"] = "MEDIA_RESOLUTION_MEDIUM".into();
        }
        let text = self.ask(ask, Some(("generationConfig", kind)))?;
        let found = parse_json(&text);
        if found.is_none() {
            let why = serde_json::from_str::<Value>(&text).err(); // a place in the text, not its words
            log::warn!("llm.not_json chars={} why={why:?}", text.chars().count());
        }
        found
    }
    fn trouble(&self) -> Option<String> {
        self.limits.lock().trouble.clone()
    }
    fn answered(&self) -> Option<String> {
        ANSWERED.with_borrow(Clone::clone)
    }
    fn check_key(&self, key: &str) -> KeyCheck {
        let url = format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{LIGHTEST_MODEL}:generateContent"
        );
        let body = json!({"contents": [{"role": "user", "parts": [{"text": "Hi"}]}],
                          "generationConfig": {"maxOutputTokens": 1}});
        let reply = self.net.send(&Req::post(url).header("x-goog-api-key", key).json(body).timeout(15.0));
        // Neither the reply nor the error is logged: this key is not known to the redaction yet.
        let found = reply.map_or(KeyCheck::NoAnswer, |r| key_check(r.status, &r.text()));
        log::info!("llm.key_checked {found:?}");
        found
    }
    fn search(&self, query: &str, timeout_s: f64) -> Option<String> {
        self.search_pages(query, timeout_s).map(|r| r.0)
    }
    fn search_pages(&self, query: &str, timeout_s: f64) -> Option<(String, Pages)> {
        // a refusal that the other one ran into meanwhile is seen in run(); a slow one is not waited for
        let _one = self.searching.try_lock_for(SEARCH_WAIT);
        let tools = json!([{"google_search": {}}]);
        let (found, _) = self.run(query, &[], "search", timeout_s, Some(("tools", tools)));
        if found.is_some()
            && let Err(e) = self.store.change(SEARCH_PAUSE, json!({}), "", |d| *d = json!({}))
        {
            log::warn!("the search pause was not cleared: {e}");
        }
        found
    }
    fn search_closed(&self) -> bool {
        self.search_pause().is_some() || self.rested("search", true).1
    }
}

#[cfg(test)]
#[path = "llm_tests.rs"]
mod tests;
