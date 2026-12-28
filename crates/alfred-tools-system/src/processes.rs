//! process_manager, and the only way a process is ended.
use alfred_core::tool::{integer, string};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, bail};

use crate::status::{Probe, Process, Reading};

/// Ending one of these takes the desktop session down with it.
const PROTECTED: &[&str] = &[
    "kernel_task",
    "launchd",
    "windowserver",
    "loginwindow",
    "systemd",
    "init",
    "kthreadd",
    "system",
    "system idle process",
    "registry",
    "smss",
    "csrss",
    "wininit",
    "winlogon",
    "services",
    "lsass",
    "svchost",
    "dwm",
    "explorer",
    // Plasma; Linux cuts a name after 15 characters
    "kwin_wayland",
    "kwin_wayland_wr",
    "startplasma-way",
    "plasmashell",
    "ksmserver",
    "sddm",
    "sddm-helper",
    "dbus-daemon",
    "dbus-broker",
    "xwayland",
    "pipewire",
    "wireplumber",
];
const NO_RESTART: &str = "Restarting, pausing and resuming a process are not supported. I can end one.";

fn base(name: &str) -> String {
    let n = name.trim().to_lowercase();
    n.strip_suffix(".exe").or_else(|| n.strip_suffix(".app")).unwrap_or(&n).to_owned()
}

pub fn line(r: &Process) -> String {
    format!("{} (pid {}): {:.0} percent of a core, {:.0} MB", r.name, r.pid, r.cpu, r.mb)
}

/// The canonical action for a spoken one; the table pairs (alias, canonical).
pub fn parse_action(args: &Args, aliases: &[(&str, &'static str)], default: &str) -> Res<&'static str> {
    let raw = args.str_or("action", default).to_lowercase().replace([' ', '-'], "_");
    if let Some(hit) = aliases.iter().find(|a| a.0 == raw) {
        return Ok(hit.1);
    }
    let mut names: Vec<&str> = vec![];
    for (_, name) in aliases {
        if !names.contains(name) {
            names.push(name);
        }
    }
    bail!("Unknown action '{raw}'. Use one of: {}.", names.join(" | "))
}

/// On-screen confirmation, then the platform.
pub fn kill(ctx: &ToolCtx, reading: &Reading, pid: i64) -> Res<String> {
    if pid <= 1 || pid == i64::from(reading.me) || pid == i64::from(reading.parent) {
        bail!("I will not end that process.")
    }
    let found = reading.processes.iter().find(|p| i64::from(p.pid) == pid);
    let (Some(found), Ok(id)) = (found, i32::try_from(pid)) else {
        bail!("There is no process with id {pid}.")
    };
    let name = found.name.clone();
    if PROTECTED.contains(&base(&name).as_str()) {
        bail!("{name} is a system process. I will not end it.")
    }
    let platform = ctx.platform.clone();
    Ok(ctx.confirm(
        &format!("terminate_proc_{pid}"),
        &format!("End {name}"),
        &format!("Process {pid} will be closed. Unsaved work in it is lost."),
        move || {
            platform.kill_process(id)?;
            Ok(format!("Ended {name}."))
        },
    ))
}

const ACTIONS: &[(&str, &str)] = &[
    ("list_heavy", "list"),
    ("top", "list"),
    ("what_is_heavy", "list"),
    ("cpu_hogs", "list"),
    ("ram_hogs", "list"),
    ("find", "find"),
    ("search", "find"),
    ("is_running", "find"),
    ("kill", "kill"),
    ("terminate", "kill"),
    ("end", "kill"),
    ("close_process", "kill"),
    ("restart", "no"),
    ("suspend", "no"),
    ("pause_process", "no"),
    ("resume_process", "no"),
    ("unpause_process", "no"),
];

fn manage(args: &Args, ctx: &ToolCtx, probe: &Probe) -> Res<String> {
    let action = parse_action(args, ACTIONS, "list_heavy")?;
    if action == "no" {
        return Ok(NO_RESTART.into());
    }
    if action == "kill" && args.has("pid") {
        let pid = args.int("pid", 0)?;
        return kill(ctx, &probe(ctx)?, pid);
    }
    let name = args.str("name");
    if action != "list" && name.is_empty() {
        return Ok("Which process do you mean?".into());
    }
    let reading = probe(ctx)?;
    let mut rows = reading.processes.clone();
    if action == "list" {
        let by_ram = matches!(args.str("sort_by").to_lowercase().as_str(), "ram" | "memory" | "mem")
            || args.str("action").to_lowercase() == "ram_hogs";
        rows.sort_by(|a, b| if by_ram { b.mb.total_cmp(&a.mb) } else { b.cpu.total_cmp(&a.cpu) });
        let top: Vec<String> = rows.iter().take(8).map(line).collect();
        let order = if by_ram { "memory" } else { "CPU" };
        return Ok(format!("Heaviest by {order}: {}", top.join("; ")));
    }
    rows.sort_by_key(|r| r.pid);
    let wanted = base(&name);
    let hits: Vec<&Process> =
        rows.iter().filter(|r| base(&r.name) == wanted && r.pid != reading.me).collect();
    let Some(first) = hits.first() else {
        let mut close: Vec<&str> =
            rows.iter().filter(|r| base(&r.name).contains(&wanted)).map(|r| r.name.as_str()).collect();
        close.sort_unstable();
        close.dedup();
        close.truncate(5);
        let hint =
            if close.is_empty() { String::new() } else { format!(" Similar names: {}.", close.join(", ")) };
        return Ok(format!("Nothing called exactly {name} is running.{hint}"));
    };
    if action == "find" {
        let lines: Vec<String> = hits.iter().take(8).map(|r| line(r)).collect();
        return Ok(format!("{name} is running: {}", lines.join("; ")));
    }
    if hits.len() > 1 {
        let ids: Vec<String> = hits.iter().take(10).map(|r| r.pid.to_string()).collect();
        return Ok(format!(
            "{} processes are called {name}: pids {}. Which pid should I end?",
            hits.len(),
            ids.join(", ")
        ));
    }
    kill(ctx, &reading, i64::from(first.pid))
}

pub fn register(reg: &mut Registry, probe: Probe) {
    reg.add(
        Tool::new(
            "process_manager",
            "Lists the heaviest running processes, checks whether a program is running, or ends \
             one by exact name or pid after an on-screen confirmation.",
            move |args, ctx| manage(args, ctx, &probe),
        )
        .param("action", string("list_heavy | find | kill | restart | suspend | resume_process"))
        .param("name", string("Exact process name, for example 'Spotify'"))
        .param("pid", integer("Process id; more precise than a name"))
        .param("sort_by", string("cpu | ram: order for list_heavy (default cpu)"))
        .required(&["action"]),
    );
}

#[cfg(test)]
mod tests {
    use alfred_core::testkit::TestBed;
    use alfred_core::{AlfredError, EventKind, Value, json};

    use crate::status::tests::bed;

    fn call(bed: &TestBed, args: Value) -> String {
        bed.call("process_manager", args)
    }

    #[test]
    fn lists_and_finds_exactly() {
        let bed = bed();
        let heavy = call(&bed, json!({"action": "list_heavy"}));
        assert!(
            heavy.starts_with("Heaviest by CPU: Blender (pid 88): 180 percent of a core, 2000 MB"),
            "{heavy}"
        );
        assert!(call(&bed, json!({"action": "ram_hogs"})).starts_with("Heaviest by memory: Blender"));
        assert!(
            call(&bed, json!({"action": "find", "name": "spotify"}))
                .starts_with("spotify is running: Spotify (pid 77)")
        );
        assert_eq!(
            call(&bed, json!({"action": "find", "name": "Spot"})),
            "Nothing called exactly Spot is running. Similar names: Spotify."
        );
        assert_eq!(call(&bed, json!({"action": "find"})), "Which process do you mean?");
        for action in ["restart", "suspend", "resume_process"] {
            assert!(call(&bed, json!({"action": action, "name": "Spotify"})).contains("not supported"));
        }
    }

    #[test]
    fn ending_waits_for_the_click() {
        let bed = bed();
        let out = call(&bed, json!({"action": "kill", "name": "Spotify"}));
        assert!(out.starts_with("[CONFIRMATION_PENDING]"), "{out}");
        assert!(bed.platform.called().is_empty());
        assert_eq!(bed.answer(true), "Ended Spotify.");
        assert_eq!(bed.platform.called(), ["kill_process 77"]);
        bed.call("system_monitor", json!({"action": "terminate", "pid": 88}));
        bed.answer(false);
        assert_eq!(bed.platform.called().len(), 1);
        *bed.platform.fail.lock() = Some(AlfredError::user("I could not stop process 77."));
        call(&bed, json!({"action": "kill", "pid": 77}));
        assert!(bed.answer(true).contains("I could not stop process 77."));
    }

    #[test]
    fn refusals_never_ask() {
        let bed = bed();
        for pid in [1000, 999, 1, 0, -5] {
            assert_eq!(call(&bed, json!({"action": "kill", "pid": pid})), "I will not end that process.");
        }
        assert!(call(&bed, json!({"action": "kill", "name": "Alfred"})).starts_with("Nothing called"));
        assert_eq!(
            call(&bed, json!({"action": "kill", "pid": 55})),
            "launchd is a system process. I will not end it."
        );
        assert_eq!(call(&bed, json!({"action": "kill", "pid": 4040})), "There is no process with id 4040.");
        assert!(call(&bed, json!({"action": "kill", "name": "python"})).contains("pids 90, 91"));
        assert_eq!(
            bed.call("system_monitor", json!({"action": "terminate"})),
            "Which process id should I end?"
        );
        assert!(bed.seen(EventKind::ConfirmRequested).is_empty() && bed.platform.called().is_empty());
    }
}
