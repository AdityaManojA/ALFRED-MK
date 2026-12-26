//! The shared objects, and what a crate's install() gets.
use std::sync::Arc;

use crate::bus::{Bus, Meter};
use crate::cache::Cache;
use crate::config::Config;
use crate::confirm::Confirm;
use crate::guard::Guard;
use crate::net::Net;
use crate::paths::Paths;
use crate::platform::Platform;
use crate::proc::Proc;
use crate::services::Services;
use crate::store::Store;
use crate::time::{Clock, Timers, Workers};
use crate::tool::Registry;
use crate::tunables::Tunables;

/// One Arc<Core> per app (and per test): there are no process globals.
pub struct Core {
    pub paths: Paths,
    pub config: Arc<Config>,
    pub store: Arc<Store>,
    pub bus: Bus,
    pub net: Arc<dyn Net>,
    pub proc: Arc<dyn Proc>,
    pub clock: Arc<dyn Clock>,
    pub timers: Arc<dyn Timers>,
    pub workers: Arc<dyn Workers>,
    pub cache: Cache,
    pub meter: Arc<Meter>,
    pub guard: Guard,
    pub tunables: Tunables,
}

/// Started after every install() has run, in order; stopped in reverse order.
pub trait Lifecycle: Send + Sync {
    fn name(&self) -> &'static str;
    fn start(&self) {}
    /// At most 1 s.
    fn stop(&self) {}
}

/// Every feature crate exposes `pub fn install(boot: &mut Boot) -> Res<()>`: build the services,
/// set the slots, push lifecycles, register the tools. It starts nothing, opens no device and
/// uses no network. An Err (or a panic) costs that feature and never the boot.
pub struct Boot {
    pub core: Arc<Core>,
    pub services: Arc<Services>,
    pub platform: Arc<dyn Platform>,
    pub confirm: Arc<Confirm>,
    pub registry: Registry,
    pub lifecycles: Vec<Arc<dyn Lifecycle>>,
    /// The tokio runtime, for crates that own async work (link, phone).
    pub rt: tokio::runtime::Handle,
}
