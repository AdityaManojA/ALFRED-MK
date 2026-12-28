//! Stands in for the session bus on macOS and Windows, where the Linux platform is only compiled and tested.
use std::sync::Arc;

use alfred_core::platform::Guarded;
use alfred_core::{AlfredError, Core, Res};

use super::Act;

pub struct Bus;
impl Bus {
    pub fn new(_: &Arc<Core>) -> Self {
        Self
    }
    pub fn has_kwin(&self) -> bool {
        false
    }
    pub fn script(&self, _: &str) -> Res<String> {
        Err(AlfredError::unsupported())
    }
    pub fn watch(_: &Arc<Self>, _: &str, _: Box<dyn Fn(String) + Send>) -> Guarded {
        Guarded { undo: None }
    }
    pub fn send(self: &Arc<Self>, _: &[Act]) -> Res<()> {
        Err(AlfredError::unsupported())
    }
}
pub fn clipboard_get(_: &Core) -> Res<(String, bool)> {
    Err(AlfredError::unsupported())
}
pub fn clipboard_set(_: &str, _: bool) -> Res<()> {
    Err(AlfredError::unsupported())
}
