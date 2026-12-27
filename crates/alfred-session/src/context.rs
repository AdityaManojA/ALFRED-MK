//! Makes the ToolCtx of every call.
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use alfred_core::confirm::Confirm;
use alfred_core::link::ToolCall;
use alfred_core::platform::Platform;
use alfred_core::services::Services;
use alfred_core::tool::{CallTool, Cancel};
use alfred_core::{Core, Registry, ToolCtx};
use parking_lot::Mutex;
use tokio::sync::mpsc::UnboundedSender;

use crate::Cmd;
use crate::dispatch::{Dispatcher, OnLate};

pub struct ContextFactory {
    pub core: Arc<Core>,
    pub services: Arc<Services>,
    pub platform: Arc<dyn Platform>,
    pub confirm: Arc<Confirm>,
    pub registry: Arc<Registry>,
    /// The last file the user gave him.
    pub attached: Mutex<Option<PathBuf>>,
    /// The calls made now belong to a question about the screen.
    pub private: AtomicBool,
    pub tx: UnboundedSender<Cmd>,
}

/// The steps of one top-level call: they share one loop guard, one cap and one cancel flag.
struct Nested {
    factory: Arc<ContextFactory>,
    cancel: Cancel,
    guard: OnceLock<Arc<Dispatcher>>,
    steps: AtomicU64,
    private: bool,
}

impl ContextFactory {
    /// For a top-level call.
    pub fn make(self: &Arc<Self>) -> ToolCtx {
        Nested {
            factory: self.clone(),
            cancel: Cancel::default(),
            guard: OnceLock::new(),
            steps: AtomicU64::new(1),
            private: self.private.load(Ordering::Relaxed),
        }
        .ctx()
    }
    /// A result that missed its timeout or its connection is told as soon as the conversation is idle.
    pub fn on_late(&self) -> OnLate {
        let tx = self.tx.clone();
        Arc::new(move |name, result, private| {
            let _ = tx.send(Cmd::Late { name: name.into(), result, private }); // fails only after the session ended
        })
    }
    fn ctx(&self, cancel: Cancel, call_tool: CallTool, private: bool) -> ToolCtx {
        ToolCtx {
            core: self.core.clone(),
            services: self.services.clone(),
            platform: self.platform.clone(),
            gate: self.confirm.clone(),
            cancel,
            attached_file: self.attached.lock().clone(),
            call_tool: Some(call_tool),
            private,
        }
    }
}
impl Nested {
    fn ctx(self) -> ToolCtx {
        Arc::new(self).step_ctx()
    }
    fn step_ctx(self: Arc<Self>) -> ToolCtx {
        let (me, factory, cancel) = (self.clone(), self.factory.clone(), self.cancel.clone());
        factory.ctx(cancel, Arc::new(move |name, args| me.call(name, args)), self.private)
    }
    fn call(self: &Arc<Self>, name: &str, args: alfred_core::Map<String, alfred_core::Value>) -> String {
        let f = &self.factory;
        let guard = self.guard.get_or_init(|| {
            let (me, factory) = (Arc::downgrade(self), f.clone()); // weak: the guard lives in `self`
            Dispatcher::new(
                f.registry.clone(),
                f.core.workers.clone(),
                &f.core.tunables,
                Box::new(move || me.upgrade().map_or_else(|| factory.make(), Self::step_ctx)),
                f.on_late(),
            )
        });
        let id = format!("step-{}", self.steps.fetch_add(1, Ordering::Relaxed));
        guard.run(ToolCall { id, name: name.into(), args }, 0).text
    }
}
