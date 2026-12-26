//! News and screen watches, and focus sessions.
mod focus;
mod tools_focus;
mod tools_watch;
mod watcher;

use std::sync::Arc;

use alfred_core::{Boot, Lifecycle, Registry, Res};

/// Adds this crate's tools; called by install() and by the schema test.
pub fn register(reg: &mut Registry) {
    tools_watch::register(reg);
    tools_focus::register(reg);
}

impl Lifecycle for watcher::Watcher {
    fn name(&self) -> &'static str {
        "watch"
    }
    fn start(&self) {
        watcher::Watcher::start(self);
    }
    fn stop(&self) {
        watcher::Watcher::stop(self);
    }
}

impl Lifecycle for focus::FocusSessions {
    fn name(&self) -> &'static str {
        "focus"
    }
    fn start(&self) {
        focus::FocusSessions::start(self);
    }
    fn stop(&self) {
        focus::FocusSessions::stop(self);
    }
}

pub fn install(boot: &mut Boot) -> Res<()> {
    let watch = watcher::Watcher::new(boot.core.clone(), boot.services.clone());
    let focus = focus::FocusSessions::new(boot.core.clone(), boot.services.clone(), boot.platform.clone());
    boot.services.watch.set(watch.clone());
    boot.services.focus.set(focus.clone());
    boot.services.put_ext(watch.clone());
    boot.services.put_ext(focus.clone());
    boot.lifecycles.push(Arc::clone(&watch) as Arc<dyn Lifecycle>);
    boot.lifecycles.push(focus as Arc<dyn Lifecycle>);
    register(&mut boot.registry);
    Ok(())
}

#[cfg(test)]
mod fakes;
#[cfg(test)]
mod tests;
