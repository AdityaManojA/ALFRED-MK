//! `alfred --drill`: test sentences for the real voice model, over the Live link, with canned tool
//! results. No tool is ever run, and the user is a made-up one: spec/drill/fixture.
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use alfred_core::config::Config;
use alfred_core::link::{ClientMsg, LinkClosed, LinkConn, LinkFactory, LinkSetup, ServerEvent};
use alfred_core::paths::Paths;
use alfred_core::proc::Proc;
use alfred_core::store::JsonExt;
use alfred_core::tool::plain;
use alfred_core::{AlfredError, Boot, Core, Registry, Res, Value, bail, json, user};
use tokio::time::{sleep, timeout};

use crate::wiring;

const SETTINGS: &str = include_str!("../../../spec/drill/fixture/settings.json");
const MEMORY: &str = include_str!("../../../spec/drill/fixture/long_term.json");
/// Between two cases, for the quota.
const PACE: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_secs(30);
/// The longest silence inside a reply.
const QUIET: Duration = Duration::from_secs(30);
/// So long after the end of a turn more may come: its last words, or what he says of a tool's result
/// when he spoke before he had it.
const LATE: Duration = Duration::from_secs(6);
const MAX_CALLS: usize = 4;

#[derive(Debug, Default, PartialEq)]
pub struct Job {
    only: Vec<String>,
    smoke: bool,
    limit: Option<usize>,
    out: Option<PathBuf>,
}
pub fn parse(args: &[&str]) -> Option<Job> {
    let (mut job, mut args) = (Job::default(), args.iter());
    while let Some(flag) = args.next() {
        if *flag == "--smoke" {
            job.smoke = true;
            continue;
        }
        let value = args.next()?;
        match *flag {
            "--only" => job.only = value.split(',').map(|id| id.trim().to_owned()).collect(),
            "--limit" => job.limit = Some(value.parse().ok()?),
            "--out" => job.out = Some(value.into()),
            _ => return None,
        }
    }
    Some(job)
}
impl Job {
    fn wants(&self, case: &Value) -> bool {
        let id = case.s("id");
        let named = |o: &String| id == o || id.rsplit_once('-').is_some_and(|(group, _)| group == o);
        (!self.smoke || case.b("smoke")) && (self.only.is_empty() || self.only.iter().any(named))
    }
}

/// A line about how it goes; not worth a crash when nobody reads it.
macro_rules! note {
    ($($a:tt)*) => { let _ = writeln!(std::io::stderr(), $($a)*); };
}

fn folder() -> PathBuf {
    std::env::temp_dir().join("alfred-drill")
}
/// The app's own core, but for the made-up user: only the key is the real one, and it is not written down.
pub fn core(proc: Arc<dyn Proc>) -> Res<Arc<Core>> {
    let real = Paths::discover();
    let key = Config::new(real.config_file(), std::env::var("GEMINI_API_KEY").ok()).api_key();
    let dir = folder();
    let paths = Paths::new(real.code_root().into(), dir.clone(), dir.join("home"), dir.join("user"));
    for (file, text) in [(paths.config_file(), SETTINGS), (paths.memory_file(), MEMORY)] {
        std::fs::create_dir_all(file.parent().unwrap_or(&dir))?;
        std::fs::write(file, text)?;
    }
    Ok(wiring::core_at(paths, Some(key), proc))
}

fn rows(file: &PathBuf) -> Res<Vec<Value>> {
    let text = std::fs::read_to_string(file).map_err(|e| user!("{}: {e}", file.display()))?;
    let row = |(i, l): (usize, &str)| {
        serde_json::from_str(l).map_err(|e| user!("{} line {}: {e}", file.display(), i + 1))
    };
    text.lines().enumerate().filter(|(_, l)| !l.trim().is_empty()).map(row).collect()
}

/// Asks case after case. Results are written one by one, so a run that stops can go on later.
pub fn run(boot: Boot, job: &Job) -> Res<String> {
    let core = &boot.core;
    let key = core.config.api_key();
    if key.is_empty() {
        bail!("No Gemini key is set.");
    }
    let spec = core.paths.code_root().join("spec/drill");
    let out = job.out.clone().unwrap_or_else(|| {
        folder().join(format!("results-{}.jsonl", core.clock.now().format("%Y%m%d-%H%M%S")))
    });
    let done = if out.exists() { rows(&out)? } else { vec![] };
    let mut cases = rows(&spec.join("cases.jsonl"))?;
    cases.retain(|c| job.wants(c) && !done.iter().any(|d| d["id"] == c["id"]));
    cases.truncate(job.limit.unwrap_or(usize::MAX));

    let link = boot.services.link.need()?;
    // every tool: the cases ask for some that this folder has no sign-in for
    let tools = (boot.registry.declarations(), vec![]);
    let setup = alfred_session::live_setup(core, tools, boot.services.prompt.get(), key);
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&out)?;
    let (all, mut failed) = (cases.len(), None);
    for (i, case) in cases.iter().enumerate() {
        let ask = || boot.rt.block_on(one(link.as_ref(), setup.clone(), &boot.registry, case));
        let row = ask().or_else(|e| {
            if e.quota() {
                return Err(e);
            }
            note!("{}: {}; once more in {} s", case.s("id"), e.0, RETRY.as_secs());
            std::thread::sleep(RETRY);
            ask()
        });
        match row {
            Ok(row) => {
                writeln!(file, "{row}")?;
                note!("{}/{all} {} {} -> {}", i + 1, case.s("id"), row["calls"], row["said"]);
            }
            Err(e) => {
                failed = Some(e.0);
                break; // whatever it is, the next case would meet it too
            }
        }
        if i + 1 < all {
            std::thread::sleep(PACE);
        }
    }
    let judge = format!("python3 {} {}", spec.join("judge.py").display(), out.display());
    match failed {
        None => Ok(format!("{all} cases asked. Now: {judge}\n")),
        Some(e) => Err(user!("Stopped: {e}\nGo on later with --out {}. So far: {judge}", out.display())),
    }
}

/// Why a case has no result.
struct Broken(String);
impl Broken {
    fn quota(&self) -> bool {
        let low = self.0.to_lowercase();
        ["429", "quota", "exhausted"].iter().any(|w| low.contains(w))
    }
}
impl From<LinkClosed> for Broken {
    fn from(c: LinkClosed) -> Self {
        Self(format!("{:?} {}", c.code, c.reason))
    }
}
impl From<AlfredError> for Broken {
    fn from(e: AlfredError) -> Self {
        Self(e.say)
    }
}

/// "U: ..." the user, "A: ..." Alfred, "T: name {args} -> result" a tool he used, as Gemini's turns.
fn history(before: &Value) -> Res<Vec<Value>> {
    let mut turns = vec![];
    for (i, line) in before.as_array().into_iter().flatten().filter_map(Value::as_str).enumerate() {
        let turn = |role: &str, part: Value| json!({"role": role, "parts": [part]});
        match line.split_once(": ") {
            Some(("U", said)) => turns.push(turn("user", json!({"text": said}))),
            Some(("A", said)) => turns.push(turn("model", json!({"text": said}))),
            Some(("T", call)) => {
                let bad = || user!("This tool line is not 'name {{...}} -> result': {line}");
                let (call, result) = call.split_once(" -> ").ok_or_else(bad)?;
                let (name, args) = call.split_once(' ').ok_or_else(bad)?;
                let args: Value = serde_json::from_str(args).map_err(|_| bad())?;
                let id = format!("before-{i}");
                turns.push(turn("model", json!({"functionCall": {"id": id, "name": name, "args": args}})));
                let response = json!({"id": id, "name": name, "response": {"result": result}});
                turns.push(turn("user", json!({"functionResponse": response})));
            }
            _ => bail!("This line is not U, A or T: {line}"),
        }
    }
    Ok(turns)
}

/// One case on a connection of its own: {"id", "calls", "said"}.
async fn one(
    link: &dyn LinkFactory,
    setup: LinkSetup,
    registry: &Registry,
    case: &Value,
) -> Result<Value, Broken> {
    let LinkConn { tx, mut rx } = link.connect(setup).await?;
    let before = history(&case["context"]["before"])?;
    let gone = |_| Broken("the connection broke while sending".into());
    if !before.is_empty() {
        tx.send(ClientMsg::History(before)).await.map_err(gone)?;
    }
    tx.send(ClientMsg::Text(case.s("user_says").into())).await.map_err(gone)?;

    let (mut calls, mut said): (Vec<Value>, String) = (vec![], String::new());
    let mut over = false;
    'talk: loop {
        let event = match timeout(if over { LATE } else { QUIET }, rx.recv()).await {
            Err(_) if over => break,
            Err(_) => return Err(Broken("the model stopped answering".into())),
            Ok(None | Some(Err(_))) if over => break,
            Ok(None) => return Err(Broken("the connection ended".into())),
            Ok(Some(event)) => event?,
        };
        match event {
            ServerEvent::OutputText(text) => said += &text,
            ServerEvent::ToolCalls(asked) => {
                over = false;
                let mut end = false;
                for call in asked {
                    let canned = &case["results"][&call.name];
                    calls.push(json!({"name": call.name, "args": call.args}));
                    if canned.is_null() || calls.len() >= MAX_CALLS {
                        end = true;
                        continue;
                    }
                    // a silent result is {"silent": "..."}
                    let silent = canned.get("silent");
                    let wish = registry.get(&call.name).and_then(|t| t.scheduling).map(|s| s.wire());
                    said.push(' ');
                    let reply = ClientMsg::ToolResponse {
                        id: call.id,
                        name: call.name,
                        text: plain(silent.unwrap_or(canned)),
                        failed: false,
                        scheduling: if silent.is_some() { Some("SILENT") } else { wish },
                    };
                    tx.send(reply).await.map_err(gone)?;
                }
                if end {
                    break 'talk;
                }
            }
            ServerEvent::TurnDone => {
                said.push(' ');
                over = true;
            }
            _ => {}
        }
    }
    let _ = tx.send(ClientMsg::Close).await;
    sleep(Duration::from_millis(200)).await; // the goodbye goes out
    let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
    Ok(json!({"id": case["id"], "calls": calls, "said": said}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::link::{ConnectFuture, ToolCall};
    use alfred_core::testkit::TestBed;
    use parking_lot::Mutex;
    use tokio::sync::mpsc;

    #[test]
    fn arguments() {
        let job = parse(&["--smoke", "--only", "screen, browser-02", "--limit", "3"]).unwrap();
        assert!(job.smoke && job.limit == Some(3));
        let case = |id: &str, smoke: bool| json!({"id": id, "smoke": smoke});
        assert!(job.wants(&case("screen-07", true)) && job.wants(&case("browser-02", true)));
        assert!(!job.wants(&case("screen-07", false)) && !job.wants(&case("browser-03", true)));
        assert_eq!(parse(&[]), Some(Job::default()));
        for bad in [&["--limit"][..], &["--limit", "many"], &["--cases", "x"]] {
            assert!(parse(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn the_shipped_cases_can_be_asked() {
        let spec = concat!(env!("CARGO_MANIFEST_DIR"), "/../../spec/drill/cases.jsonl");
        let cases = rows(&spec.into()).unwrap();
        assert_eq!((cases.len(), cases.iter().filter(|c| c.b("smoke")).count()), (141, 25));
        for case in &cases {
            history(&case["context"]["before"]).unwrap();
            assert!(!case.s("user_says").is_empty() && case["results"].is_object(), "{}", case["id"]);
        }
    }

    #[test]
    fn a_tool_line_becomes_a_call_and_its_answer() {
        let turns =
            history(&json!(["U: weather", "T: w {\"city\":\"X\"} -> 20: warm -> dry", "A: 20."])).unwrap();
        assert_eq!(turns[1]["parts"][0]["functionCall"]["args"], json!({"city": "X"}));
        assert_eq!(turns[2]["parts"][0]["functionResponse"]["response"]["result"], "20: warm -> dry");
        assert_eq!((turns.len(), turns[3]["role"].as_str()), (4, Some("model")));
        assert!(history(&json!(["T: w"])).is_err() && history(&json!(["X: w"])).is_err());
    }

    /// Plays its events at once, then ends; keeps what was sent.
    struct Script(Mutex<Vec<ServerEvent>>, Arc<Mutex<Vec<ClientMsg>>>);
    impl LinkFactory for Script {
        fn connect(&self, _: LinkSetup) -> ConnectFuture {
            let (events, sent) = (std::mem::take(&mut *self.0.lock()), self.1.clone());
            Box::pin(async move {
                let (tx, mut from) = mpsc::channel(64);
                let (to, rx) = mpsc::channel(64);
                for e in events {
                    to.send(Ok(e)).await.unwrap();
                }
                tokio::spawn(async move {
                    while let Some(m) = from.recv().await {
                        sent.lock().push(m);
                    }
                });
                Ok(LinkConn { tx, rx })
            })
        }
    }
    fn ask(events: Vec<ServerEvent>, results: Value) -> (Value, Vec<ClientMsg>) {
        let bed = TestBed::new();
        let sent: Arc<Mutex<Vec<ClientMsg>>> = Arc::default();
        let setup =
            alfred_session::live_setup(&bed.core, (bed.registry.declarations(), vec![]), None, "k".into());
        let case =
            json!({"id": "x-1", "user_says": "hello", "context": {"before": ["U: hi"]}, "results": results});
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let script = Script(Mutex::new(events), sent.clone());
        let row = rt.block_on(one(&script, setup, &bed.registry, &case));
        let row = row.unwrap_or_else(|e| panic!("{}", e.0));
        let sent = sent.lock().clone();
        (row, sent)
    }

    #[test]
    fn a_case_gets_canned_answers_and_ends_at_an_unknown_tool() {
        let call = |name: &str| {
            ServerEvent::ToolCalls(vec![ToolCall {
                id: "1".into(),
                name: name.into(),
                args: Default::default(),
            }])
        };
        let say = |t: &str| ServerEvent::OutputText(t.into());
        let events = vec![
            say("One"),
            say(" moment."),
            call("a"),
            ServerEvent::TurnDone,
            say("It is 5."),
            ServerEvent::TurnDone,
        ];
        let (row, sent) = ask(events, json!({"a": "5"}));
        assert_eq!(
            row,
            json!({"id": "x-1", "calls": [{"name": "a", "args": {}}], "said": "One moment. It is 5."})
        );
        assert!(
            matches!(&sent[..], [ClientMsg::History(_), ClientMsg::Text(t), ClientMsg::ToolResponse { text, scheduling: None, .. }, ClientMsg::Close] if t == "hello" && text == "5")
        );

        let (row, sent) = ask(vec![call("a"), ServerEvent::TurnDone], json!({"a": {"silent": "ok"}}));
        assert_eq!(row["said"], "");
        assert!(
            matches!(&sent[2], ClientMsg::ToolResponse { text, scheduling: Some("SILENT"), .. } if text == "ok")
        );

        let (row, sent) = ask(vec![call("b"), say("no")], json!({}));
        assert_eq!(
            (row["calls"][0]["name"].as_str(), row["said"].as_str(), sent.len()),
            (Some("b"), Some(""), 3)
        );
    }
}
