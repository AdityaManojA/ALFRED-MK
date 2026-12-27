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

use crate::limits::{Why, key_check, refusal, rest_for, sentence};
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
/// one in a row. Kept in the store SEARCH_PAUSE, so that every process knows.
const SEARCH_BREAKER_S: f64 = 900.0;
const SEARCH_BREAKER_CAP_S: f64 = 6.0 * 3600.0;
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
    /// Held during a grounded search: two at once would both be refused.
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
        let all = self.config.models(job);
        let (now, mut limits) = (self.clock.mono(), self.limits.lock());
        let rest = |m: &String| {
            let one = |s| limits.resting.get(&(m.clone(), s)).copied().filter(|r| r.0 > now);
            let both = [one(false), if search { one(true) } else { None }];
            both.into_iter().flatten().max_by(|a, b| a.0.total_cmp(&b.0))
        };
        let warm: Vec<_> = all.iter().filter(|m| rest(m).is_none()).cloned().collect();
        if !warm.is_empty() {
            return (warm, false);
        }
        let rests: Vec<_> = all.iter().filter_map(|m| Some((rest(m)?, m.clone()))).collect();
        let is = |r: &((f64, Why), String), of: &[Why]| of.contains(&r.0.1);
        let quota = rests.iter().any(|r| is(r, &[Why::Quota, Why::Day]))
            && !rests.iter().any(|r| is(r, &[Why::Busy, Why::Hung]));
        // a dead connection looks like models that hang, so one of those is asked again all the same
        let hung = rests.iter().any(|r| is(r, &[Why::Hung]));
        let rests = rests.into_iter().filter(|r| !hung || is(r, &[Why::Hung]));
        let first = rests.min_by(|a, b| a.0.0.total_cmp(&b.0.0));
        let Some(((until, why), model)) = first else { return (vec![], false) };
        if until - now <= NEARLY_S {
            return (vec![model], false);
        }
        limits.trouble = Some(self.trouble_text(why, until));
        if hung {
            return (vec![model], false);
        }
        (vec![], quota)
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
            // a full minute is the model's own limit: the next one may still search
            let minute = !quotas.is_empty() && quotas.iter().all(|q| q.contains("PerMinute"));
            if grounding && !minute {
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
        // whoever waited learns below what the other search ran into
        let _one = self.searching.try_lock_for(Duration::from_secs_f64(timeout_s.max(MIN_TIMEOUT_S)))?;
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
        self.search_pause().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::Res;
    use alfred_core::bus::EventKind;
    use alfred_core::config::BACKUP_MODELS;
    use alfred_core::net::Body;
    use alfred_core::testkit::{FakeTime, TestBed};

    // the backups as they come; the model for quick answers is the first of them
    const FAST: &[&str] = &[
        "gemini-3.5-flash-lite",
        "gemini-3.1-flash-lite",
        "gemini-flash-lite-latest",
        "gemini-flash-latest",
    ];
    const SMART: &[&str] = FAST;
    const SEARCH: &[&str] = FAST;
    const STEPS: &[&str] = &["gemini-3-flash-preview", FAST[0], FAST[1], FAST[2], FAST[3]];

    fn bed() -> (TestBed, Gemini) {
        let bed = TestBed::new();
        bed.core.config.set("gemini_api_key", "test-key".into()).unwrap();
        let g = Gemini::new(&bed.core);
        (bed, g)
    }
    fn says(bed: &TestBed, model: &str, text: &str) {
        let parts = json!([{"text": "hmm", "thought": true}, {"text": text}]);
        bed.net.on_json(&format!("/{model}:"), json!({"candidates": [{"content": {"parts": parts}}]}));
    }
    fn fails(bed: &TestBed, models: &[&str], status: u16, body: &str) {
        models.iter().for_each(|m| bed.net.on_bytes(&format!("/{m}:"), status, body.as_bytes()));
    }
    /// The models asked since the last call.
    fn asked(bed: &TestBed) -> Vec<String> {
        let sent = std::mem::take(&mut *bed.net.sent.lock());
        let name = |r: &Req| r.url.split("/models/").nth(1).unwrap().split(':').next().unwrap().to_owned();
        sent.iter().map(name).collect()
    }
    fn own(models: &[&str]) -> Vec<String> {
        models.iter().map(|m| m.to_string()).collect()
    }
    /// The setting that holds this model.
    fn backup(model: &str) -> &'static str {
        BACKUP_MODELS.iter().find(|b| b.1 == model).unwrap().0
    }
    fn text(g: &Gemini) -> Option<String> {
        g.text(&Ask::fast("q"))
    }

    #[test]
    fn first_rung_answers_with_parts_and_min_timeout() {
        let (bed, g) = bed();
        says(&bed, FAST[0], " hello ");
        let ask = Ask::fast("hi").part(vec![0xff, 0xd8], "image/jpeg");
        assert_eq!(g.text(&ask.clone().timeout(1.0)).as_deref(), Some("hello"));
        g.text(&ask.timeout(45.0));
        let sent = bed.net.sent.lock();
        assert_eq!((sent[0].timeout_s, sent[1].timeout_s), (10.0, 45.0));
        assert_eq!(
            sent[0].url,
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-3.5-flash-lite:generateContent"
        );
        assert_eq!(sent[0].headers, [("x-goog-api-key".to_owned(), "test-key".to_owned())]);
        let parts = json!([{"inlineData": {"data": "/9g=", "mimeType": "image/jpeg"}}, {"text": "hi"}]);
        assert_eq!(sent[0].body, Body::Json(json!({"contents": [{"role": "user", "parts": parts}]})));
    }

    #[test]
    fn ladder_falls_back_and_rests_quota_and_missing_models() {
        let (bed, g) = bed();
        fails(&bed, &FAST[..1], 429, "{}");
        fails(&bed, &FAST[1..2], 404, "model is no longer available");
        says(&bed, FAST[2], "third");
        assert_eq!(text(&g).as_deref(), Some("third"));
        assert_eq!((asked(&bed), g.answered()), (own(&FAST[..3]), Some(FAST[2].into())));
        text(&g);
        assert_eq!(asked(&bed), FAST[2..3]);
        bed.time.advance(301.0);
        says(&bed, FAST[0], "back");
        assert_eq!(text(&g).as_deref(), Some("back"));
    }

    #[test]
    fn other_errors_do_not_rest_a_model() {
        let (bed, g) = bed();
        fails(&bed, &FAST[..1], 504, "timed out after 14290 ms, id 84041");
        bed.net.on_error(FAST[1], "I could not reach it.");
        says(&bed, FAST[2], "ok");
        for _ in 0..2 {
            assert_eq!(text(&g).as_deref(), Some("ok"));
            assert_eq!(asked(&bed), FAST[..3]);
        }
    }

    #[test]
    fn everything_failing_is_none() {
        let (bed, g) = bed();
        fails(&bed, SMART, 500, "{}");
        assert_eq!((g.text(&Ask::smart("q")), g.trouble()), (None, None));
        assert_eq!(asked(&bed), SMART);
        for body in ["", "{}", "[]", r#"{"candidates": []}"#] {
            fails(&bed, FAST, 200, body);
            assert_eq!(text(&g), None);
        }
    }

    #[test]
    fn all_resting_makes_no_request_and_says_why() {
        let (bed, g) = bed();
        fails(&bed, FAST, 429, r#"{"error": {"details": [{"retryDelay": "119s"}]}}"#);
        for _ in 0..2 {
            assert_eq!((text(&g), g.json(&Ask::fast("q"))), (None, None));
            let said = "The Gemini quota is used up for the moment. Try again in about 2 minutes.";
            assert_eq!(g.trouble().as_deref(), Some(said));
        }
        assert_eq!(asked(&bed), FAST); // once each
        bed.time.advance(117.0);
        says(&bed, FAST[0], "back");
        assert_eq!((text(&g).as_deref(), g.trouble()), (Some("back"), None)); // free in 3 s: tried anyway
    }

    #[test]
    fn an_overloaded_model_rests_longer_each_time_until_it_answers() {
        let (bed, g) = bed();
        fails(&bed, &FAST[..1], 503, "{}");
        says(&bed, FAST[1], "ok");
        for rest in [20.0, 40.0] {
            text(&g);
            assert_eq!(asked(&bed), FAST[..2]);
            bed.time.advance(rest - 1.0);
            text(&g);
            assert_eq!(asked(&bed), FAST[1..2]);
            bed.time.advance(2.0);
        }
        says(&bed, FAST[0], "back");
        text(&g);
        assert!(g.limits.lock().busy.is_empty());
    }

    #[test]
    fn the_users_model_comes_first() {
        let (bed, g) = bed();
        bed.core.config.set("model_fast", "gemini-3.5-flash".into()).unwrap();
        fails(&bed, &["gemini-3.5-flash"], 400, "{}");
        says(&bed, FAST[0], "ok");
        assert_eq!(text(&g).as_deref(), Some("ok"));
        assert_eq!(asked(&bed), ["gemini-3.5-flash", FAST[0]]);
        bed.core.config.set("model_fast", FAST[1].into()).unwrap();
        fails(&bed, &FAST[1..2], 400, "{}");
        text(&g);
        assert_eq!(asked(&bed), [FAST[1], FAST[0]]); // not twice
    }

    #[test]
    fn two_timed_out_rungs_end_the_walk() {
        struct Slow(Arc<FakeTime>, Mutex<usize>);
        impl Net for Slow {
            fn send(&self, _: &Req) -> Res<Resp> {
                self.0.advance(20.0);
                *self.1.lock() += 1;
                alfred_core::bail!("timed out")
            }
        }
        let (bed, mut g) = bed();
        let slow = Arc::new(Slow(bed.time.clone(), Mutex::new(0)));
        g.net = slow.clone();
        assert_eq!((text(&g), *slow.1.lock()), (None, 2));
    }

    #[test]
    fn a_step_leaves_a_hung_model_for_the_next_and_thinks_first() {
        struct Hangs(Arc<FakeTime>, Mutex<Vec<Req>>);
        impl Net for Hangs {
            fn send(&self, req: &Req) -> Res<Resp> {
                self.0.advance(req.timeout_s);
                self.1.lock().push(req.clone());
                alfred_core::bail!("timed out")
            }
        }
        let (bed, mut g) = bed();
        let hangs = Arc::new(Hangs(bed.time.clone(), Mutex::default()));
        g.net = hangs.clone();
        assert_eq!(g.json(&Ask::steps("q")), None);
        let sent = std::mem::take(&mut *hangs.1.lock());
        assert_eq!((sent.len(), sent[0].timeout_s), (3, STEP_TIMEOUT_S)); // 36 s in all
        let Body::Json(body) = &sent[0].body else { panic!() };
        assert_eq!(body["generationConfig"]["thinkingConfig"], json!({"thinkingLevel": "medium"}));
        g.net = bed.net.clone();
        says(&bed, STEPS[3], "{}"); // the others rest
        assert_eq!(g.json(&Ask::steps("q")), Some(json!({})));
        assert_eq!(asked(&bed), STEPS[3..4]);
    }

    #[test]
    fn a_model_that_hangs_leaves_time_for_a_backup() {
        /// The first model asked takes all its time; the next answers.
        struct Hangs(Arc<FakeTime>, Arc<dyn Net>, Mutex<Vec<f64>>);
        impl Net for Hangs {
            fn send(&self, req: &Req) -> Res<Resp> {
                self.2.lock().push(req.timeout_s);
                if self.2.lock().len() > 1 {
                    return self.1.send(req);
                }
                self.0.advance(req.timeout_s);
                alfred_core::bail!("timed out")
            }
        }
        for (ask, want) in
            [(10.0, [10.0, 10.0]), (20.0, [20.0, 10.0]), (60.0, [60.0, 30.0]), (180.0, [180.0, 180.0])]
        {
            let (bed, mut g) = bed();
            says(&bed, FAST[1], "ok");
            let hangs = Arc::new(Hangs(bed.time.clone(), bed.net.clone(), Mutex::default()));
            g.net = hangs.clone();
            assert_eq!(g.text(&Ask::smart("q").timeout(ask)).as_deref(), Some("ok"));
            assert_eq!(*hangs.2.lock(), want);
            text(&g);
            assert_eq!(asked(&bed), [FAST[1], FAST[1]], "the first one rests");
        }
        let (bed, g) = bed();
        FAST[1..].iter().for_each(|m| bed.core.config.set(backup(m), "".into()).unwrap());
        says(&bed, FAST[0], "ok");
        g.text(&Ask::smart("q").timeout(60.0));
        assert_eq!(bed.net.sent.lock()[0].timeout_s, 60.0, "no backup: all the time for the one");
    }

    #[test]
    fn a_dead_connection_does_not_close_the_door() {
        struct Dead(Arc<FakeTime>, Mutex<usize>);
        impl Net for Dead {
            fn send(&self, req: &Req) -> Res<Resp> {
                self.0.advance(req.timeout_s);
                *self.1.lock() += 1;
                alfred_core::bail!("timed out")
            }
        }
        for backups in [true, false] {
            let (bed, mut g) = bed();
            if !backups {
                BACKUP_MODELS.iter().for_each(|b| bed.core.config.set(b.0, "".into()).unwrap());
            }
            let dead = Arc::new(Dead(bed.time.clone(), Mutex::default()));
            g.net = dead.clone();
            for _ in 0..4 {
                assert_eq!(text(&g), None);
            }
            let said = g.trouble().unwrap();
            assert!(said.starts_with("Gemini is not answering"), "{said}");
            g.net = bed.net.clone(); // the connection is back
            FAST.iter().for_each(|m| says(&bed, m, "ok"));
            assert_eq!((text(&g).as_deref(), g.trouble()), (Some("ok"), None));
            assert_eq!((asked(&bed).len(), bed.seen(EventKind::QuotaUsedUp).len()), (1, 0));
        }
    }

    /// The first model is made to answer 429 here; the next one is real. The key comes from this checkout's
    /// config. One call, unless that model is out of quota too.
    #[test]
    #[ignore = "asks the real model"]
    fn a_real_backup_answers() {
        struct First429(alfred_core::net::RealNet, String);
        impl Net for First429 {
            fn send(&self, req: &Req) -> Res<Resp> {
                let first = req.url.contains(&format!("/{}:", self.1));
                let sent = if first { None } else { Some(self.0.send(req)?) };
                Ok(sent.unwrap_or_else(|| Resp { status: 429, ..Default::default() }))
            }
        }
        let mut bed = TestBed::new();
        let core = Arc::get_mut(&mut bed.core).unwrap();
        alfred_core::net::init_tls();
        let keys = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/api_keys.json");
        core.config = Arc::new(Config::new(keys, None));
        let first = core.config.models("steps")[0].clone();
        core.net = Arc::new(First429(alfred_core::net::RealNet::new(), first.clone()));
        let g = Gemini::new(&bed.core);
        let answer = g.json(&Ask::steps(r#"Reply with this JSON object: {"ok": true}"#));
        println!("answered: {:?} trouble: {:?}", g.answered(), g.trouble());
        assert_eq!(answer, Some(json!({"ok": true})));
        assert!(g.answered().is_some_and(|m| m != first));
    }

    #[test]
    fn lite_mode_takes_the_lightest_model_and_thinks_less() {
        let (bed, g) = bed();
        bed.core.config.set("model_steps", "gemini-3.8-flash".into()).unwrap();
        bed.core.config.set("lite_mode", true.into()).unwrap();
        says(&bed, FAST[0], "{}");
        for ask in [Ask::steps("q"), Ask::plan("q")] {
            assert_eq!(g.json(&ask), Some(json!({})));
        }
        let Body::Json(body) = bed.net.sent.lock()[0].body.clone() else { panic!() };
        assert_eq!(body["generationConfig"]["thinkingConfig"]["thinkingLevel"], "low");
        assert_eq!(asked(&bed), [FAST[0], FAST[0]]);
    }

    #[test]
    fn only_a_quota_that_is_used_up_is_told() {
        let (bed, g) = bed();
        let told = |bed: &TestBed| bed.seen(EventKind::QuotaUsedUp).len();
        fails(&bed, FAST, 503, "{}");
        text(&g);
        bed.time.advance(200.0);
        fails(&bed, FAST, 429, "{}");
        g.search("q", 20.0); // it has a quota of its own
        assert_eq!(told(&bed), 0);
        text(&g);
        assert_eq!(told(&bed), 1);
    }

    #[test]
    fn json_asks_for_json_and_tolerates_fences() {
        let (bed, g) = bed();
        says(&bed, FAST[0], "Sure:\n```json\n{\"a\": [1, 2]}\n```");
        assert_eq!(g.json(&Ask::fast("q")), Some(json!({"a": [1, 2]})));
        let Body::Json(body) = &bed.net.sent.lock()[0].body else { panic!() };
        assert_eq!(body["generationConfig"], json!({"responseMimeType": "application/json"}));
        for (raw, want) in [
            ("[1, 2]", json!([1, 2])),
            (r#"[1, {"a": 1}]"#, json!([1, {"a": 1}])),
            (r#"Here: [{"a": 1}, {"b": 2}] done"#, json!([{"a": 1}, {"b": 2}])),
            (r#"{"a": [1, 2]} and a stray ]"#, json!({"a": [1, 2]})),
            (r#"{"do": "done"}}"#, json!({"do": "done"})), // seen live: it ended a job
            (r#"{"do": "a"} {"do": "b"}"#, json!({"do": "a"})),
            (r#"see [note] {"do": "a"}"#, json!({"do": "a"})),
        ] {
            assert_eq!(parse_json(raw), Some(want));
        }
        assert!(["no json here", "{broken", "} é {", ""].iter().all(|raw| parse_json(raw).is_none()));
    }

    #[test]
    fn search_grounds_and_the_breaker_opens_for_15_minutes() {
        let (bed, g) = bed();
        says(&bed, SEARCH[0], "grounded");
        assert_eq!(g.search("news", 20.0).as_deref(), Some("grounded"));
        let Body::Json(body) = bed.net.sent.lock()[0].body.clone() else { panic!() };
        assert_eq!(body["tools"], json!([{"google_search": {}}]));
        asked(&bed);
        fails(&bed, SEARCH, 429, "RESOURCE_EXHAUSTED");
        assert_eq!(g.search("news", 20.0), None);
        assert_eq!(asked(&bed), SEARCH[..1], "the others are not asked");
        assert_eq!(g.search("news", 20.0), None);
        assert!(asked(&bed).is_empty()); // no call at all
        g.limits.lock().trouble = None; // a good answer to something else came in between
        assert_eq!(g.search("news", 20.0), None);
        let said = "The Gemini quota is used up for the moment. Try again in about 15 minutes.";
        assert_eq!(g.trouble().as_deref(), Some(said));
        says(&bed, FAST[0], "plain"); // grounding's quota does not rest the text ladder
        assert_eq!(text(&g).as_deref(), Some("plain"));
        assert_eq!(asked(&bed), FAST[..1]);
        bed.time.advance(SEARCH_BREAKER_S + 1.0);
        says(&bed, SEARCH[0], "again");
        assert_eq!(g.search("news", 20.0).as_deref(), Some("again"));
    }

    #[test]
    fn the_search_pause_doubles_and_every_process_knows() {
        let (bed, g) = bed();
        fails(&bed, SEARCH, 429, "{}");
        for minutes in [15.0, 30.0, 60.0, 120.0, 240.0, 360.0, 360.0] {
            assert!(!g.search_closed());
            assert_eq!((g.search("x", 20.0), asked(&bed).len()), (None, 1));
            let other = Gemini::new(&bed.core); // a restart
            assert_eq!((other.search("x", 20.0), asked(&bed).len()), (None, 0));
            assert!(other.trouble().is_some() && other.search_closed());
            bed.time.advance(minutes * 60.0 - 1.0);
            assert!(g.search_closed(), "{minutes}");
            bed.time.advance(2.0);
        }
        SEARCH.iter().for_each(|m| says(&bed, m, "ok"));
        assert!(g.search("x", 20.0).is_some());
        fails(&bed, SEARCH, 429, "{}");
        g.search("x", 20.0);
        bed.time.advance(SEARCH_BREAKER_S + 1.0);
        assert!(!g.search_closed(), "a success starts the count anew");
        g.search("x", 20.0);
        assert!(g.search_closed());
        let saved = std::fs::read_to_string(bed.core.paths.store_file(SEARCH_PAUSE)).unwrap();
        assert!(!saved.contains("test-key"));
        bed.core.config.set("gemini_api_key", "another-key".into()).unwrap();
        assert!(!g.search_closed());
    }

    #[test]
    fn a_full_minute_of_one_model_does_not_close_the_search() {
        let (bed, g) = bed();
        let minute = r#"{"error": {"details": [{"violations": [{"quotaId": "GenerateRequestsPerMinutePerProject"}]}]}}"#;
        fails(&bed, &SEARCH[..1], 429, minute);
        says(&bed, SEARCH[1], "ok");
        assert_eq!((g.search("x", 20.0).as_deref(), g.search_closed()), (Some("ok"), false));
        assert_eq!(asked(&bed), SEARCH[..2]);
    }

    #[test]
    fn two_searches_at_once_are_refused_once() {
        struct Slow(Arc<dyn Net>);
        impl Net for Slow {
            fn send(&self, req: &Req) -> Res<Resp> {
                std::thread::sleep(Duration::from_millis(50));
                self.0.send(req)
            }
        }
        let (bed, mut g) = bed();
        fails(&bed, SEARCH, 429, "{}");
        g.net = Arc::new(Slow(bed.net.clone()));
        std::thread::scope(|t| {
            for _ in 0..2 {
                t.spawn(|| assert_eq!(g.search("x", 20.0), None));
            }
        });
        assert_eq!(asked(&bed), SEARCH[..1]);
    }

    #[test]
    fn light_steps_think_too_but_spare_the_best_model() {
        let (bed, g) = bed();
        says(&bed, FAST[0], "{}");
        assert_eq!(g.json(&Ask::light_steps("q")), Some(json!({})));
        let sent = bed.net.sent.lock()[0].clone();
        let Body::Json(body) = sent.body else { panic!() };
        assert_eq!(body["generationConfig"]["thinkingConfig"], json!({"thinkingLevel": "medium"}));
        assert_eq!((asked(&bed), sent.timeout_s), (own(&FAST[..1]), STEP_TIMEOUT_S));
        says(&bed, "picked", "{}");
        bed.core.config.set("model_steps", "picked".into()).unwrap();
        g.json(&Ask::light_steps("q"));
        assert_eq!(asked(&bed), ["picked"]);
    }

    #[test]
    fn a_grounded_answer_names_its_pages() {
        let (bed, g) = bed();
        let chunks = json!([{"web": {"uri": "https://g.test/r/1", "title": "a.test"}}, {"maps": {}}]);
        let reply = json!({"content": {"parts": [{"text": "At 9."}]}, "groundingMetadata": {"groundingChunks": chunks}});
        bed.net.on_json(SEARCH[0], json!({"candidates": [reply]}));
        let pages = vec![("a.test".to_owned(), "https://g.test/r/1".to_owned())];
        assert_eq!(g.search_pages("hours", 20.0), Some(("At 9.".into(), pages)));
    }

    #[test]
    fn a_search_that_failed_otherwise_leaves_the_breaker_closed() {
        let (bed, g) = bed();
        fails(&bed, SEARCH, 500, "{}");
        for _ in 0..2 {
            assert_eq!((g.search("x", 20.0), g.search_closed()), (None, false));
            assert_eq!(asked(&bed), SEARCH);
        }
    }

    #[test]
    fn an_overload_does_not_close_the_search() {
        let (bed, g) = bed();
        fails(&bed, SEARCH, 503, "{}");
        assert_eq!((g.search("x", 20.0), asked(&bed).len()), (None, SEARCH.len()));
        bed.time.advance(5.0);
        assert_eq!((g.search("x", 20.0), asked(&bed).len()), (None, 0));
        assert!(g.trouble().is_some_and(|t| t.contains("overloaded")));
        bed.time.advance(30.0);
        says(&bed, SEARCH[0], "back");
        assert_eq!(g.search("x", 20.0).as_deref(), Some("back"));
    }

    #[test]
    fn text_quota_also_skips_that_model_for_search() {
        let (bed, g) = bed();
        fails(&bed, &FAST[..1], 429, "{}");
        says(&bed, FAST[1], "ok");
        text(&g);
        asked(&bed);
        assert_eq!(g.search("news", 20.0).as_deref(), Some("ok"));
        assert_eq!(asked(&bed), SEARCH[1..2]);
    }

    #[test]
    fn a_key_is_checked_with_one_small_call() {
        let (bed, g) = bed();
        fails(&bed, &FAST[..1], 400, r#"{"error": {"details": [{"reason": "API_KEY_INVALID"}]}}"#);
        assert_eq!(g.check_key("typed-key"), KeyCheck::Wrong);
        let sent = bed.net.sent.lock()[0].clone();
        assert_eq!(sent.headers, [("x-goog-api-key".to_owned(), "typed-key".to_owned())]);
        assert_eq!(asked(&bed), FAST[..1], "no backup is asked");
        bed.net.on_error(FAST[0], "I could not reach it.");
        assert_eq!(g.check_key("typed-key"), KeyCheck::NoAnswer);
        says(&bed, FAST[0], "ok");
        assert_eq!((g.check_key("k"), text(&g).as_deref()), (KeyCheck::Works, Some("ok")), "nothing rests");
    }

    #[test]
    fn no_key_means_no_call() {
        let bed = TestBed::new();
        let g = Gemini::new(&bed.core);
        assert_eq!((text(&g), g.search("q", 20.0)), (None, None));
        assert!(bed.net.sent.lock().is_empty());
    }
}
