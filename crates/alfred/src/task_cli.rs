//! `alfred --browser-task`, `alfred --delegate` and `alfred --point`: one job from the shell, with the real services.
use std::sync::Arc;

use alfred_core::bus::{Event, EventKind};
use alfred_core::marks::{Area, Mark, MarkOp, Spot};
use alfred_core::proc::{Cmd, Proc, ProcResult, RealProc};
use alfred_core::tool::Cancel;
use alfred_core::{Boot, Map, Res, ToolCtx, Value, json, logging};
use parking_lot::Mutex;

/// The tool's arguments and the window it must stay in, or None when `args` do not fit the usage.
pub fn parse(args: &[&str]) -> Option<(Map<String, Value>, Option<u64>)> {
    let ([goal], options) = args.split_first_chunk()?;
    let (mut job, mut window) = (Map::new(), None);
    job.insert("goal".into(), (*goal).into());
    for pair in options.chunks(2) {
        let [flag, value] = pair else { return None };
        match *flag {
            "--window" => window = Some(value.parse().ok()?),
            "--tab" => drop(job.insert("tab".into(), (*value).into())),
            "--start-url" => drop(job.insert("start_url".into(), (*value).into())),
            "--browser" => drop(job.insert("browser".into(), (*value).into())),
            _ => return None,
        }
    }
    Some((job, window))
}

/// The trace goes to stderr as well as to the log.
fn trace(boot: &Boot) {
    let config = boot.core.config.clone();
    if let Err(e) = logging::setup(&boot.core.paths, Arc::new(move || config.secret_values()), true) {
        log::warn!("no trace on stderr: {e}");
    }
}
/// One delegate_task, or only its plan. No window is open, so what needs a Yes is refused.
pub fn delegate(boot: Boot, goal: &str, plan_only: bool) -> Res<String> {
    trace(&boot);
    let ctx = ctx(&boot);
    if plan_only {
        return alfred_tools_agents::plan_text(&ctx, goal);
    }
    let tools = Arc::new(boot.registry);
    ctx.services.tools.set(tools.clone());
    let said = tools.call("delegate_task", json!({"goal": goal}), &ctx, ctx.core.tunables.result_cap_chars);
    if said.failed { Err(alfred_core::AlfredError::user(said.text)) } else { Ok(said.text) }
}
/// Runs the job on this thread.
pub fn run(boot: Boot, job: Map<String, Value>) -> String {
    trace(&boot);
    let core = &boot.core;
    boot.registry.call("browser_task", Value::Object(job), &ctx(&boot), core.tunables.result_cap_chars).text
}
fn ctx(boot: &Boot) -> ToolCtx {
    ToolCtx {
        core: boot.core.clone(),
        services: boot.services.clone(),
        platform: boot.platform.clone(),
        gate: boot.confirm.clone(),
        cancel: Cancel::default(),
        attached_file: None,
        call_tool: None,
        private: false,
    }
}

#[derive(Debug, PartialEq)]
pub struct Point {
    target: String,
    said: String,
    style: String,
    hold: f64,
    /// The way browser_task finds its next control, not the one of show_on_screen.
    page: bool,
    pub window: Option<u64>,
}
pub fn parse_point(args: &[&str]) -> Option<Point> {
    let ([target], options) = args.split_first_chunk()?;
    let mut p = Point {
        target: (*target).into(),
        said: String::new(),
        style: "ring".into(),
        hold: 2.0,
        page: false,
        window: None,
    };
    for pair in options.chunks(2) {
        let [flag, value] = pair else { return None };
        match *flag {
            "--say" => p.said = (*value).into(),
            "--style" => p.style = (*value).into(),
            "--hold" => p.hold = value.parse().ok().filter(|s| (0.0..=60.0).contains(s))?,
            "--from" if *value == "page" => p.page = true,
            "--window" => p.window = Some(value.parse().ok()?),
            _ => return None,
        }
    }
    Some(p)
}

fn rect(at: &Area) -> Value {
    json!({"x": at.x, "y": at.y, "w": at.w, "h": at.h})
}
fn spot(s: &Spot) -> Value {
    json!({"label": s.name, "role": s.kind, "from": s.from, "via": s.via, "rect": rect(&s.at)})
}
/// One show_on_screen point on the app in front, with the marks up; main thread. `chosen` is null when
/// nothing was ringed, and `said` tells why.
pub fn point(boot: Boot, job: Point) -> Res<Value> {
    let (core, found) = (boot.core.clone(), Arc::new(Mutex::new(Value::Null)));
    let out = found.clone();
    let work = move || {
        let (ctx, put) = (ctx(&boot), Arc::new(Mutex::new(vec![])));
        let seen = put.clone();
        let _sub = ctx.core.bus.subscribe(
            &[EventKind::Marks],
            Arc::new(move |e| {
                if let Event::Marks { op: MarkOp::Put { id, mark, .. } } = e {
                    seen.lock().push((id.clone(), mark.clone()));
                }
            }),
        );
        let start = ctx.core.clock.mono();
        let app = ctx.platform.frontmost().0;
        let (said, took);
        let all: Vec<Value>;
        if job.page {
            let found = alfred_tools_agents::ring_in_page(&ctx, &app, &job.target);
            took = ctx.core.clock.mono() - start;
            said = found.as_ref().map_or_else(|e| e.say.clone(), |s| s.name.clone());
            all = found.iter().map(spot).collect();
        } else {
            let args =
                json!({"action": "point", "target": job.target, "request": job.said, "style": job.style});
            said = boot.registry.call("show_on_screen", args, &ctx, 4000).text;
            took = ctx.core.clock.mono() - start;
            all = alfred_tools_agents::candidates(&ctx, &app, &job.target, &job.said);
        }
        let put = put.lock();
        let chosen =
            put.iter().find(|(id, _)| id == "show/mark").and_then(|(_, m)| place(m)).map(|at| rect(&at));
        let numbered: Vec<Value> = put
            .iter()
            .filter_map(|(_, m)| match m {
                Mark::Number { at, n } => Some(json!({"n": n, "rect": rect(at)})),
                _ => None,
            })
            .collect();
        let chosen = chosen.map(|r| json!({"rect": r}));
        *out.lock() = json!({"app": app, "said": said, "secs": took, "chosen": chosen, "numbered": numbered, "candidates": all});
    };
    alfred_ui::marks_during(&core, job.hold, Box::new(work))?;
    let found = found.lock().take();
    Ok(found)
}
fn place(mark: &Mark) -> Option<Area> {
    match mark {
        Mark::Ring { at, .. }
        | Mark::Hover { at, .. }
        | Mark::Frame { at, .. }
        | Mark::Underline { at }
        | Mark::Highlight { at }
        | Mark::Spotlight { at }
        | Mark::Arrow { at } => Some(*at),
        _ => None,
    }
}

/// Keeps the browser scripts of alfred-mac-drivers inside the first tab of one window, so that a
/// test run cannot read, change or close the user's own tabs, whatever they bring to the front.
/// shortcut: a second tab in that window ends the run, tell page pop-ups from the user's tabs if a
/// test needs them
pub struct OneWindow {
    pub real: RealProc,
    pub id: u64,
}
impl OneWindow {
    fn inside(&self, script: &str) -> String {
        let window = format!("window id {}", self.id);
        let raise = format!("set index of {window} to 1\nactivate");
        let app = script.split("tell application \"").nth(1).and_then(|s| s.split('"').next());
        let guard = format!(
            "on run argv\ntell application \"{}\" to if (count of tabs of {window}) is not 1 then \
             error \"The test window has another tab.\"",
            app.unwrap_or_default()
        );
        let mut out = String::new();
        for line in script.lines() {
            let line = match line {
                "on run argv" => guard.clone(),
                "activate" => raise.clone(),
                _ if line.contains("make new tab") => continue, // the job works in the one test tab
                // a key press goes to whatever is in front, so make sure of it
                _ if line.ends_with(" to activate") => {
                    let app = line.trim_end_matches(" to activate");
                    format!(
                        "{app}\n{raise}\ndelay 0.2\nif not frontmost or id of front window as text is not \
                         \"{}\" then error \"The test window is not in front.\"\nend tell",
                        self.id
                    )
                }
                _ => line
                    .replace("active tab of front window", "tab 1 of front window")
                    .replace("current tab of front window", "tab 1 of front window")
                    .replace("front window", &window)
                    .replace("(get windows)", &format!("{{{window}}}"))
                    .replace("from 1 to (count of windows)", "from 1 to 1")
                    .replace("to window k", &format!("to {window}")),
            };
            out += &line;
            out.push('\n');
        }
        out
    }
}
impl Proc for OneWindow {
    fn run(&self, cmd: &Cmd) -> ProcResult {
        if cmd.argv.first().is_none_or(|p| p != "osascript") {
            return self.real.run(cmd);
        }
        let script = self.inside(&String::from_utf8_lossy(&cmd.stdin));
        self.real.run(&cmd.clone().stdin(script))
    }
    fn spawn(&self, cmd: &Cmd) -> u32 {
        self.real.spawn(cmd)
    }
    fn which(&self, name: &str) -> Option<String> {
        self.real.which(name)
    }
    fn launches(&self) -> u64 {
        self.real.launches()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::json;

    #[test]
    fn arguments() {
        let (job, window) =
            parse(&["find it", "--tab", "current", "--window", "7", "--browser", "brave"]).unwrap();
        assert_eq!(Value::Object(job), json!({"goal": "find it", "tab": "current", "browser": "brave"}));
        assert_eq!(window, Some(7));
        for bad in [&[][..], &["x", "--tab"], &["x", "--what", "y"], &["x", "--window", "front"]] {
            assert!(parse(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn point_arguments() {
        let p = parse_point(&["Save", "--say", "where is save", "--hold", "3", "--window", "7"]).unwrap();
        assert_eq!(
            (p.target.as_str(), p.said.as_str(), p.hold, p.window),
            ("Save", "where is save", 3.0, Some(7))
        );
        for bad in [&[][..], &["x", "--hold"], &["x", "--hold", "NaN"], &["x", "--what", "y"]] {
            assert!(parse_point(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn scripts_stay_in_the_window() {
        let pin = OneWindow { real: RealProc::new(), id: 7 };
        let out = pin.inside(
            "activate\nset URL of active tab of front window to (item 1 of argv)\n\
             make new tab at end of tabs of front window\nrepeat with k from 1 to (count of windows)\nset w to window k\n\
             repeat with w in (get windows)\n",
        );
        assert_eq!(
            out,
            "set index of window id 7 to 1\nactivate\nset URL of tab 1 of window id 7 to (item 1 of argv)\n\
             repeat with k from 1 to 1\nset w to window id 7\nrepeat with w in {window id 7}\n"
        );
        let keys = pin.inside("on run argv\ntell application \"Safari\" to activate\ndelay 0.2");
        assert!(keys.starts_with(
            "on run argv\ntell application \"Safari\" to if (count of tabs of window id 7) is not 1 then \
             error \"The test window has another tab.\"\n\
             tell application \"Safari\"\nset index of window id 7 to 1\nactivate\n"
        ));
        assert!(keys.contains("is not \"7\" then error") && keys.ends_with("end tell\ndelay 0.2\n"));
    }
}
