//! Browser, app and coding agents.
mod app_task;
mod browser;
mod browser_task;
mod cards;
mod claude;
mod code;
mod delegate;
mod given;
mod meaning;
mod models;
mod show;
mod skills;

use alfred_core::{Boot, Registry, Res};
pub use delegate::plan_text;
pub use show::{candidates, ring_in_page};

/// Adds this crate's tools; called by install() and by the schema test.
pub fn register(reg: &mut Registry) {
    browser::register(reg);
    browser_task::register(reg);
    app_task::register(reg);
    claude::register(reg);
    code::register(reg);
    show::register(reg);
    skills::register(reg);
    delegate::register(reg);
}

pub fn install(boot: &mut Boot) -> Res<()> {
    register(&mut boot.registry);
    Ok(())
}
