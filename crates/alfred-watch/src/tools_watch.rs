//! manage_monitor, sentry_monitor, screen_monitor.

use std::sync::Arc;

use alfred_core::services::Watch;
use alfred_core::tool::{number, string};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, bail};

use crate::watcher::{DEFAULT_INTERVAL_S, Watcher};

const DEFAULT_GOAL: &str = "the task on screen has finished";

/// The canonical action for what the model sent; legacy accepted many spellings.
pub(crate) fn action(args: &Args, table: &[(&'static str, &[&str])]) -> Res<&'static str> {
    let said = args.str("action").to_lowercase().replace([' ', '-'], "_");
    if let Some((name, _)) = table.iter().find(|(n, aliases)| said == *n || aliases.contains(&&*said)) {
        return Ok(name);
    }
    let names: Vec<&str> = table.iter().map(|(n, _)| *n).collect();
    bail!("Unknown action '{said}'. Use one of: {}.", names.join(", "))
}

const START: &[&str] = &["monitor", "watch"];
const STOP: &[&str] = &["cancel", "off", "halt"];
const STATUS: &[&str] = &["what_are_you_monitoring", "active", "describe"];

fn watcher(ctx: &ToolCtx) -> Res<Arc<Watcher>> {
    ctx.services.watch.need()?;
    ctx.services.ext::<Watcher>()
}

fn manage_monitor(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let act = action(
        args,
        &[("add", &["track", "follow", "monitor"]), ("remove", &["delete", "stop"]), ("list", &["status"])],
    )?;
    let watch = watcher(ctx)?;
    match act {
        "add" => watch.add_topic(&args.str("topic")),
        "remove" => watch.remove_topic(&args.str("topic")),
        _ => {
            let topics = watch.topics()?;
            Ok(if topics.is_empty() {
                "No topics are being monitored.".into()
            } else {
                format!("Monitoring: {}.", topics.join(", "))
            })
        }
    }
}

fn stop_watch(watch: &Watcher, target: &str) -> String {
    let gone = watch.stop_screen(target);
    match (target.is_empty(), gone) {
        (false, 0) => format!("I am not watching for {target}."),
        (false, _) => format!("Stopped watching for {target}."),
        (true, 0) => "No screen watch is running.".into(),
        (true, 1) => "Stopped 1 screen watch.".into(),
        (true, n) => format!("Stopped {n} screen watches."),
    }
}

fn sentry_monitor(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let act = action(
        args,
        &[
            ("start", START),
            ("stop", STOP),
            ("status", STATUS),
            ("remove_target", &["stop_target", "delete_target"]),
            ("quieter", &["quiet", "cooldown_up"]),
            ("louder", &["loud", "cooldown_down"]),
        ],
    )?;
    let watch = watcher(ctx)?;
    let target = args.str("target");
    Ok(match act {
        "start" => watch.watch_screen(&target, args.num("interval_seconds", DEFAULT_INTERVAL_S)?)?,
        "stop" => stop_watch(&watch, &target),
        "remove_target" if target.is_empty() => bail!("Which watch should I stop?"),
        "remove_target" => stop_watch(&watch, &target),
        "status" => watch.summary(),
        other => watch.pace(if other == "quieter" { 2.0 } else { 0.5 }),
    })
}

fn screen_monitor(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let act = action(args, &[("start", START), ("stop", STOP), ("status", STATUS)])?;
    let watch = watcher(ctx)?;
    Ok(match act {
        "start" => {
            let goal = args.str("goal");
            let goal = if goal.is_empty() { DEFAULT_GOAL } else { &goal };
            watch.watch_screen(goal, args.num("interval_seconds", DEFAULT_INTERVAL_S)?)?
        }
        "stop" => stop_watch(&watch, ""),
        _ => watch.summary(),
    })
}

pub(crate) fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "manage_monitor",
            "News topics checked once a day, with a spoken alert when the top headline changes. add \
             for 'monitor X', 'track X', 'follow X'; remove for 'stop monitoring X'; list for 'what \
             are you monitoring'. Not for the screen, an app or a running task: those use \
             sentry_monitor.",
            manage_monitor,
        )
        .param("action", string("add | remove | list"))
        .param("topic", string("The topic to add or remove."))
        .required(&["action"]),
    );
    reg.add(
        Tool::new(
            "sentry_monitor",
            "Watches the screen for something and speaks up when it happens: 'monitor this', 'keep \
             an eye on ...', 'tell me when the build finishes', 'what are you monitoring', 'stop \
             monitoring', 'stop monitoring <target>', 'monitor quieter', 'monitor louder'. Up to \
             three watches at once. It looks at the screen only; it runs no commands.",
            sentry_monitor,
        )
        .param("action", string("start | stop | status | remove_target | quieter | louder"))
        .param("target", string("What to look for on the screen, or the watch to stop."))
        .param("interval_seconds", number("Seconds between looks. Default 60, minimum 30."))
        .required(&["action"]),
    );
    reg.add(
        Tool::new(
            "screen_monitor",
            "Start, stop or inspect a watch on the SCREEN (never the camera). start when the user \
             wants to be told that an on-screen task has finished: an IDE agent, a download, a \
             render, a test run. stop for 'stop monitoring', 'stop watching my screen', 'turn off \
             sentry mode'.",
            screen_monitor,
        )
        .param("action", string("start | stop | status"))
        .param("goal", string("What visible condition should trigger a notification."))
        .param("interval_seconds", number("Seconds between looks. Default 60, minimum 30."))
        .required(&["action"]),
    );
}
