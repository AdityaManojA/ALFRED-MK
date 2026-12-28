//! system_status, system_monitor, and the one place that reads the machine (sysinfo).
use std::path::Path;
use std::sync::Arc;

use alfred_core::proc::Cmd;
use alfred_core::tool::{boolean, integer, number, string};
use alfred_core::{Args, Event, Registry, Res, Tool, ToolCtx, bail};
use sysinfo::{Components, Disks, Networks, ProcessesToUpdate, System};

use crate::processes::{kill, line, parse_action};

const NO_PRIORITY: &str =
    "Pausing a process or changing its priority is not supported. I can end a process instead.";
const NO_SOCKETS: &str = "Scanning network connections is not supported.";

#[derive(Clone, Debug, Default)]
pub struct Process {
    pub pid: u32,
    pub name: String,
    /// Percent of one core.
    pub cpu: f64,
    pub mb: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Reading {
    pub cpu: f64,
    pub ram_used: u64,
    pub ram_total: u64,
    pub disk_free: u64,
    pub disk_total: u64,
    pub uptime_s: u64,
    /// This app's pid and its parent's.
    pub me: u32,
    pub parent: u32,
    pub processes: Vec<Process>,
    pub temperature: Option<f64>,
    /// (percent, plugged in), where it is read without a program: on Linux.
    pub battery: Option<(u8, bool)>,
    /// Bytes received and sent since the computer started.
    pub network: Option<(u64, u64)>,
}

pub type Probe = Arc<dyn Fn(&ToolCtx) -> Res<Reading> + Send + Sync>;

/// One reading of the machine; CPU load needs two looks 0.2 s apart.
pub fn sample(ctx: &ToolCtx) -> Res<Reading> {
    let Ok(mut sys) = System::new() else { bail!("I could not read this computer's health.") };
    sys.refresh_cpu_usage();
    sys.refresh_processes(ProcessesToUpdate::All, true);
    if ctx.wait(0.2) {
        bail!("Cancelled.");
    }
    sys.refresh_cpu_usage();
    sys.refresh_processes(ProcessesToUpdate::All, true);
    sys.refresh_memory();

    let processes = sys
        .processes()
        .values()
        .filter(|p| p.thread_kind().is_none())
        .map(|p| Process {
            pid: p.pid().as_u32(),
            name: p.name().to_string_lossy().into_owned(),
            cpu: f64::from(p.cpu_usage()),
            mb: p.memory() as f64 / 1e6,
        })
        .collect();
    let disks = Disks::new_with_refreshed_list().ok();
    let home: &Path = ctx.core.paths.user_home();
    let all = || disks.iter().flat_map(|d| d.iter());
    let disk = all()
        .filter(|d| home.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .or_else(|| all().next());
    let components = Components::new_with_refreshed_list().ok();
    let temperature = components
        .iter()
        .flat_map(|c| c.iter())
        .filter_map(|c| c.temperature())
        .filter(|t| t.is_finite() && *t > 0.0)
        .map(f64::from)
        .reduce(f64::max);
    let networks = Networks::new_with_refreshed_list().ok();
    let network = networks
        .iter()
        .flat_map(|n| n.iter())
        .filter(|(name, _)| !name.to_string_lossy().starts_with("lo"))
        .map(|(_, n)| (n.total_received(), n.total_transmitted()))
        .reduce(|a, b| (a.0.saturating_add(b.0), a.1.saturating_add(b.1)));
    #[cfg(unix)]
    let parent = std::os::unix::process::parent_id();
    #[cfg(not(unix))]
    let parent = 0;
    Ok(Reading {
        cpu: f64::from(sys.global_cpu_usage()),
        ram_used: sys.used_memory(),
        ram_total: sys.total_memory(),
        disk_free: disk.map_or(0, |d| d.available_space()),
        disk_total: disk.map_or(0, |d| d.total_space()),
        uptime_s: System::uptime().unwrap_or(0),
        me: std::process::id(),
        parent,
        processes,
        temperature,
        battery: if cfg!(target_os = "linux") {
            linux_battery(Path::new("/sys/class/power_supply"))
        } else {
            None
        },
        network,
    })
}

/// (percent, plugged in) of the computer's own battery; a mouse or headset has the scope "Device".
fn linux_battery(folder: &Path) -> Option<(u8, bool)> {
    let mut supplies: Vec<_> = std::fs::read_dir(folder).ok()?.flatten().map(|e| e.path()).collect();
    supplies.sort();
    supplies.iter().find_map(|supply| {
        let read = |name: &str| std::fs::read_to_string(supply.join(name)).unwrap_or_default();
        if read("type").trim() != "Battery" || read("scope").trim() == "Device" {
            return None;
        }
        let percent: u8 = read("capacity").trim().parse().ok()?;
        Some((percent.min(100), read("status").trim() != "Discharging"))
    })
}

/// (percent, plugged in) from `pmset -g batt`; None without a battery.
fn parse_battery(text: &str) -> Option<(u8, bool)> {
    let line = text.lines().find(|l| l.contains("InternalBattery"))?;
    let before = line.split('%').next()?;
    let digits = before.len() - before.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let percent = before.get(before.len() - digits..)?.parse().ok()?;
    Some((percent, text.contains("'AC Power'")))
}

/// "percent status" from Win32_Battery; 1, 4 and 5 mean on battery. None without a battery.
fn parse_windows_battery(text: &str) -> Option<(u8, bool)> {
    let mut n = text.split_whitespace().map(|n| n.parse::<u8>().ok());
    let (percent, status) = (n.next()??, n.next()??);
    Some((percent.min(100), ![1, 4, 5].contains(&status)))
}

fn battery(ctx: &ToolCtx) -> Option<(u8, bool)> {
    if cfg!(windows) {
        let script = "$b = Get-CimInstance Win32_Battery | Select-Object -First 1; \
                      if ($b) { \"$($b.EstimatedChargeRemaining) $($b.BatteryStatus)\" }";
        let argv = ["powershell", "-NoProfile", "-NonInteractive", "-Command", script];
        let out = ctx.core.proc.run(&Cmd::new(argv).timeout(10.0));
        return if out.ok() { parse_windows_battery(&out.text()) } else { None };
    }
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = ctx.core.proc.run(&Cmd::new(["pmset", "-g", "batt"]).timeout(5.0));
    if out.ok() { parse_battery(&out.text()) } else { None }
}

/// One decimal, without a trailing ".0".
fn short(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

fn percent(part: u64, whole: u64) -> f64 {
    if whole == 0 { 0.0 } else { short(part as f64 * 100.0 / whole as f64) }
}

fn health(ctx: &ToolCtx, probe: &Probe) -> Res<String> {
    let r = probe(ctx)?;
    let gb = |bytes: u64| short(bytes as f64 / 1e9);
    let mut parts = vec![
        format!("CPU is at {} percent.", short(r.cpu)),
        format!(
            "Memory: {} of {} GB used, {} percent.",
            gb(r.ram_used),
            gb(r.ram_total),
            percent(r.ram_used, r.ram_total)
        ),
        format!(
            "Disk: {} percent used, {} GB free.",
            percent(r.disk_total.saturating_sub(r.disk_free), r.disk_total),
            gb(r.disk_free)
        ),
    ];
    if let Some((level, plugged)) = r.battery.or_else(|| battery(ctx)) {
        let power = if plugged { "plugged in" } else { "on battery" };
        parts.push(format!("Battery: {level} percent, {power}."));
    }
    if let Some(t) = r.temperature {
        parts.push(format!("Hottest sensor: {} degrees Celsius.", t.round()));
    }
    if let Some((down, up)) = r.network {
        parts.push(format!("Network since start: {} GB received, {} GB sent.", gb(down), gb(up)));
    }
    let minutes = r.uptime_s / 60;
    parts.push(format!("Up for {}h {}m with {} processes.", minutes / 60, minutes % 60, r.processes.len()));
    let mine = r.processes.iter().find(|p| p.pid == r.me);
    parts.push(format!(
        "This app uses {} percent of a core and {} MB.",
        mine.map_or(0.0, |p| short(p.cpu)),
        mine.map_or(0.0, |p| p.mb.round())
    ));
    Ok(parts.join(" "))
}

fn missing_permissions(ctx: &ToolCtx) -> String {
    let all = ctx.platform.permissions();
    all.iter().filter(|(_, g)| g.is_missing()).map(|(p, _)| p.label()).collect::<Vec<_>>().join(", ")
}

/// Version, plus anything that is missing; said only by system_status.
fn app_state(ctx: &ToolCtx) -> String {
    let mut out = format!("Alfred version {}.", env!("CARGO_PKG_VERSION"));
    let missing = missing_permissions(ctx);
    if !missing.is_empty() {
        out += &format!(" Missing permissions: {missing}.");
    }
    let down: Vec<String> =
        ctx.services.loaded().iter().filter(|s| !s.1).map(|s| s.0.replace('_', " ")).collect();
    if !down.is_empty() {
        out += &format!(" Services not running: {}.", down.join(", "));
    }
    out
}

const ACTIONS: &[(&str, &str)] = &[
    ("status", "status"),
    ("metrics", "status"),
    ("watch", "watch"),
    ("process_tree", "watch"),
    ("processes", "watch"),
    ("throttle", "throttle"),
    ("lower_priority", "throttle"),
    ("resume", "throttle"),
    ("terminate", "terminate"),
    ("kill", "terminate"),
    ("sockets", "sockets"),
    ("connections", "sockets"),
    ("permissions", "permissions"),
];

fn monitor(args: &Args, ctx: &ToolCtx, probe: &Probe) -> Res<String> {
    match parse_action(args, ACTIONS, "status")? {
        "status" => health(ctx, probe),
        "throttle" => Ok(NO_PRIORITY.into()),
        "sockets" => Ok(NO_SOCKETS.into()),
        "permissions" if !cfg!(target_os = "macos") => {
            Ok("This system has no permissions for me to check.".into())
        }
        "permissions" => {
            ctx.core.bus.publish(Event::OpenPermissions { row: None });
            let missing = missing_permissions(ctx);
            Ok(if missing.is_empty() {
                "I opened my Permissions panel. Nothing is refused.".into()
            } else {
                format!("I opened my Permissions panel. Not working: {missing}.")
            })
        }
        "terminate" => {
            if !args.has("pid") {
                return Ok("Which process id should I end?".into());
            }
            let pid = args.int("pid", 0)?;
            kill(ctx, &probe(ctx)?, pid)
        }
        _ => {
            let limit = args.num("cpu_threshold", 90.0)?;
            let mut rows = probe(ctx)?.processes;
            rows.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
            let heavy: Vec<String> = rows.iter().filter(|r| r.cpu >= limit).take(8).map(line).collect();
            Ok(if heavy.is_empty() {
                let top: Vec<String> = rows.iter().take(3).map(line).collect();
                format!("Nothing is above {limit} percent of a core right now. Heaviest: {}", top.join("; "))
            } else {
                format!("Above {limit} percent of a core right now: {}", heavy.join("; "))
            })
        }
    }
}

pub fn register(reg: &mut Registry, probe: Probe) {
    let p = probe.clone();
    reg.add(
        Tool::new(
            "system_status",
            "Reads the computer's health right now: CPU, memory, disk, battery, uptime, process \
             count and this app's own CPU and memory use. Use only when the user asks about \
             performance, memory, battery or resource usage.",
            move |_, ctx| Ok(format!("{} {}", health(ctx, &p)?, app_state(ctx))),
        )
        .once_per_request(),
    );
    reg.add(
        Tool::new(
            "system_monitor",
            "Inspects system load and runaway processes. status gives the health reading, watch \
             lists processes above the CPU threshold, terminate ends a process by pid after an \
             on-screen confirmation, permissions checks what this system lets you do ('check your \
             permissions') and opens the Permissions panel.",
            move |args, ctx| monitor(args, ctx, &probe),
        )
        .param("action", string("status | watch | throttle | resume | terminate | sockets | permissions"))
        .param("pid", integer("Process id to terminate"))
        .param("pause", boolean("Unused; pausing is not supported"))
        .param("cpu_threshold", number("CPU percent of one core that counts as heavy (default 90)"))
        .param("duration", number("Unused; the reading is taken once"))
        .required(&["action"]),
    );
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use alfred_core::json;
    use alfred_core::testkit::TestBed;

    fn proc(pid: u32, name: &str, cpu: f64, mb: f64) -> Process {
        Process { pid, name: name.into(), cpu, mb }
    }

    pub fn reading() -> Reading {
        Reading {
            cpu: 37.5,
            ram_used: 8_000_000_000,
            ram_total: 16_000_000_000,
            disk_free: 120_000_000_000,
            disk_total: 400_000_000_000,
            uptime_s: 3700,
            me: 1000,
            parent: 999,
            processes: vec![
                proc(1000, "Alfred", 3.0, 300.0),
                proc(999, "zsh", 0.0, 5.0),
                proc(77, "Spotify", 12.0, 400.0),
                proc(88, "Blender", 180.0, 2000.0),
                proc(90, "python", 1.0, 10.0),
                proc(91, "python", 2.0, 10.0),
                proc(55, "launchd", 0.0, 10.0),
            ],
            temperature: Some(51.4),
            battery: cfg!(target_os = "linux").then_some((81, false)),
            network: Some((2_000_000_000, 500_000_000)),
        }
    }

    pub fn bed() -> TestBed {
        TestBed::with(|r| crate::register_with(r, Arc::new(|_| Ok(reading()))))
    }

    const PMSET: &str =
        "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1)\t81%; discharging; 3:00 remaining\n";

    #[test]
    fn reads_health_with_and_without_a_battery() {
        let bed = bed();
        bed.proc.on(&["pmset", "-g", "batt"], PMSET);
        bed.proc.on(&["powershell"], "81 1\r\n");
        let out = bed.call("system_monitor", json!({"action": "metrics"}));
        assert_eq!(
            out,
            "CPU is at 37.5 percent. Memory: 8 of 16 GB used, 50 percent. Disk: 70 percent used, \
             120 GB free. Battery: 81 percent, on battery. Hottest sensor: 51 degrees Celsius. \
             Network since start: 2 GB received, 0.5 GB sent. Up for 1h 1m with 7 processes. \
             This app uses 3 percent of a core and 300 MB."
        );
        let status = bed.call("system_status", json!({}));
        assert!(status.starts_with(&out), "{status}");
        assert!(status.contains("Alfred version") && status.contains("Services not running:"));
        let without = Reading { battery: None, ..reading() };
        let bed = TestBed::with(|r| crate::register_with(r, Arc::new(move |_| Ok(without.clone()))));
        bed.proc.on(&["pmset"], "Now drawing from 'AC Power'\n");
        bed.proc.on(&["powershell"], "");
        assert!(!bed.call("system_monitor", json!({"action": "status"})).contains("Battery:"));
        assert_eq!(parse_battery("'AC Power'\n -InternalBattery-0\t100%;"), Some((100, true)));
        assert_eq!(parse_battery(" -InternalBattery-0\t%"), None);
        assert_eq!(parse_windows_battery("80 1\r\n"), Some((80, false)));
        assert_eq!(parse_windows_battery("100 2"), Some((100, true)));
        assert_eq!(parse_windows_battery(""), None);
    }

    #[test]
    fn the_linux_battery_is_the_computers_own() {
        let bed = TestBed::new();
        let folder = bed.dir.join("power_supply");
        let put = |supply: &str, files: &[(&str, &str)]| {
            std::fs::create_dir_all(folder.join(supply)).unwrap();
            for (name, text) in files {
                std::fs::write(folder.join(supply).join(name), format!("{text}\n")).unwrap();
            }
        };
        assert_eq!(linux_battery(&folder), None);
        put("AC", &[("type", "Mains"), ("online", "1")]);
        let mouse = [("type", "Battery"), ("scope", "Device"), ("capacity", "5"), ("status", "Discharging")];
        put("A_mouse", &mouse);
        assert_eq!(linux_battery(&folder), None);
        put("BAT0", &[("type", "Battery"), ("capacity", "81"), ("status", "Discharging")]);
        assert_eq!(linux_battery(&folder), Some((81, false)));
        put("BAT0", &[("status", "Not charging")]);
        assert_eq!(linux_battery(&folder), Some((81, true)));
    }

    #[test]
    fn watch_and_unsupported() {
        let bed = bed();
        let watch = bed.call("system_monitor", json!({"action": "watch"}));
        assert!(watch.starts_with("Above 90 percent") && watch.contains("Blender"));
        assert!(!watch.contains("Spotify"));
        let none = bed.call("system_monitor", json!({"action": "watch", "cpu_threshold": 500}));
        assert!(none.starts_with("Nothing is above 500 percent"), "{none}");
        for action in ["throttle", "resume"] {
            assert_eq!(bed.call("system_monitor", json!({"action": action})), NO_PRIORITY);
        }
        assert_eq!(bed.call("system_monitor", json!({"action": "sockets"})), NO_SOCKETS);
        assert!(bed.call("system_monitor", json!({"action": "dance"})).starts_with("Unknown action 'dance'"));
    }

    #[test]
    fn permissions_open_the_panel() {
        use alfred_core::platform::{Grant, Perm};
        let bed = bed();
        let ask = || bed.call("system_monitor", json!({"action": "permissions"}));
        if !cfg!(target_os = "macos") {
            assert_eq!(ask(), "This system has no permissions for me to check.");
            return;
        }
        assert!(ask().ends_with("Nothing is refused."));
        *bed.platform.grants.lock() = vec![
            (Perm::Accessibility, Grant::Denied),
            (Perm::Screen, Grant::NotWorking),
            (Perm::Camera, Grant::NotAsked),
            (Perm::Browser, Grant::Unknown),
        ];
        assert!(ask().ends_with("Not working: Accessibility, Screen Recording."));
        let opened = bed.seen(alfred_core::EventKind::OpenPermissions);
        assert_eq!(opened, vec![Event::OpenPermissions { row: None }; 2]);
        bed.proc.on(&["pmset"], "");
        let status = bed.call("system_status", json!({}));
        assert!(status.contains("Missing permissions: Accessibility, Screen Recording."), "{status}");
    }

    #[test]
    fn the_real_probe_reads_this_machine() {
        let bed = TestBed::new();
        let r = sample(&bed.ctx()).unwrap();
        assert!(r.ram_total > 0 && r.processes.iter().any(|p| p.pid == r.me));
        let cancelled = bed.ctx();
        cancelled.cancel.set();
        assert_eq!(sample(&cancelled).unwrap_err().say, "Cancelled.");
    }
}
