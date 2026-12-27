//! The shared objects, and what a crate's install() gets.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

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
use crate::tool::{Cancel, Registry};
use crate::tunables::Tunables;
use crate::{Res, bail};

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
    pub ask_box: AskBox,
}
impl Core {
    /// Right before every key, click and turn of the wheel that ALFRED makes himself. The box has the
    /// keyboard while the app behind it still counts as the one in front, and screen mode has the mouse.
    pub fn may_send_input(&self) -> Res<()> {
        // A spoken question closes screen mode, but a moment after the tool it asks for has begun.
        for _ in 0..10 {
            if self.ask_box.closed().is_ok() {
                break;
            }
            self.clock.wait(0.1, &Cancel::default());
        }
        self.ask_box.closed()
    }
}

/// Whether the box to type in, or screen mode, is up. The screen sets it.
#[derive(Clone, Default)]
pub struct AskBox(Arc<AtomicBool>);
impl AskBox {
    pub fn set(&self, open: bool) {
        self.0.store(open, Ordering::SeqCst);
    }
    pub fn closed(&self) -> Res<()> {
        if self.0.load(Ordering::SeqCst) {
            bail!(
                "Your question box or screen mode is open and would get my keys and clicks, so I sent none. Send the question or press Esc first."
            );
        }
        Ok(())
    }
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
