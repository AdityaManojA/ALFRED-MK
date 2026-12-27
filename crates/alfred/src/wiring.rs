//! Builds everything in boot order. Nothing here starts, opens or connects anything.
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use alfred_core::bus::Level;
use alfred_core::cache::Cache;
use alfred_core::config::Config;
use alfred_core::confirm::Confirm;
use alfred_core::guard::Guard;
use alfred_core::net::RealNet;
use alfred_core::paths::Paths;
use alfred_core::platform::Platform;
use alfred_core::proc::Proc;
use alfred_core::services::Prompt;
use alfred_core::store::Store;
use alfred_core::time::{RealClock, RealTimers, RealWorkers};
use alfred_core::{Boot, Bus, Core, Event, Registry, Res, Services, Tunables, logging};

type Install = fn(&mut Boot) -> Res<()>;
/// In boot order.
const PARTS: [(&str, Install); 18] = [
    ("gemini", alfred_gemini::install),
    ("audio", alfred_audio::install),
    ("wake", alfred_wake::install),
    ("vision", alfred_vision::install),
    ("media", alfred_media::install),
    ("music", alfred_music::install),
    ("notes", alfred_tools_notes::install),
    ("everyday", alfred_tools_everyday::install),
    ("files", alfred_tools_files::install),
    ("computer", alfred_tools_computer::install),
    ("agents", alfred_tools_agents::install),
    ("system", alfred_tools_system::install),
    ("web", alfred_tools_web::install),
    ("comms", alfred_tools_comms::install),
    ("money", alfred_tools_money::install),
    ("schedule", alfred_schedule::install),
    ("watch", alfred_watch::install),
    ("phone", alfred_phone::install),
];

/// The real core, with the log and the crash log running.
pub fn core(proc: Arc<dyn Proc>) -> Arc<Core> {
    core_at(Paths::discover(), std::env::var("GEMINI_API_KEY").ok(), proc)
}
/// The same with its files somewhere else. `key` counts when the settings there have none.
pub fn core_at(paths: Paths, key: Option<String>, proc: Arc<dyn Proc>) -> Arc<Core> {
    let (bus, clock) = (Bus::new(), Arc::new(RealClock::default()));
    let config = Arc::new(Config::new(paths.config_file(), key));
    let changed = bus.clone();
    config.on_change(Arc::new(move |keys| changed.publish(Event::ConfigChanged { keys: keys.to_vec() })));

    let kept = config.clone();
    let secrets: logging::Secrets = Arc::new(move || kept.secret_values());
    if let Err(e) = logging::setup(&paths, secrets.clone(), config.flag("debug_timestamps")) {
        eprintln!("no log: {e}");
    }
    let crashed = bus.clone();
    let on_crash = move |summary: &str| crashed.publish(Event::CrashReported { summary: summary.into() });
    logging::install_crash_hook(&paths, secrets, Arc::new(on_crash));
    alfred_core::net::init_tls();

    Arc::new(Core {
        store: Arc::new(Store::new(paths.clone())),
        guard: Guard::new(paths.clone()),
        cache: Cache::new(clock.clone()),
        net: Arc::new(RealNet::new()),
        proc,
        timers: RealTimers::new(),
        workers: Arc::new(RealWorkers),
        meter: Arc::default(),
        tunables: Tunables::default(),
        ask_box: Default::default(),
        paths,
        config,
        bus,
        clock,
    })
}

#[cfg(target_os = "macos")]
pub fn platform(core: &Arc<Core>) -> Arc<dyn Platform> {
    let (page, ax) = alfred_mac_drivers::drivers(core);
    alfred_platform_mac::platform(core, page, ax)
}
#[cfg(windows)]
pub fn platform(core: &Arc<Core>) -> Arc<dyn Platform> {
    alfred_platform_other::windows(core)
}
#[cfg(not(any(target_os = "macos", windows)))]
pub fn platform(core: &Arc<Core>) -> Arc<dyn Platform> {
    alfred_platform_other::linux(core)
}

/// Runs every install(). `services` may hold fakes already: a slot keeps what it got first.
/// Also gives the names of the parts that failed; each costs its features, never the boot.
pub fn build(
    core: Arc<Core>,
    platform: Arc<dyn Platform>,
    services: Arc<Services>,
    rt: tokio::runtime::Handle,
) -> (Boot, Vec<&'static str>) {
    let (talk, bus) = (services.clone(), core.bus.clone());
    let announce = move |text: &str| match talk.session.get() {
        Some(session) => session.say(Prompt::announce(text)),
        None => bus.toast(text, Level::Info),
    };
    let confirm = Confirm::new(
        core.bus.clone(),
        core.timers.clone(),
        core.workers.clone(),
        core.tunables.confirm_timeout_s,
        Arc::new(announce),
    );
    let mut boot =
        Boot { core, services, platform, confirm, registry: Registry::new(), lifecycles: vec![], rt };
    let mut failed = vec![];
    for (name, install) in PARTS {
        match catch_unwind(AssertUnwindSafe(|| install(&mut boot))) {
            Ok(Ok(())) => continue,
            Ok(Err(e)) => log::error!("{name} is unavailable: {e}"),
            Err(_) => log::error!("{name} is unavailable: it panicked"),
        }
        failed.push(name);
    }
    (boot, failed)
}
