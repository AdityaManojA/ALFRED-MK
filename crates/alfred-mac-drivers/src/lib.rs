//! macOS automation: browser pages through AppleScript, native apps through Accessibility.
//! Only the C calls and the entry point need macOS; the logic compiles and is tested anywhere.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod ax;
#[cfg(target_os = "macos")]
mod ax_ffi;
mod osa;
mod page;
mod page_js;

#[cfg(target_os = "macos")]
use std::sync::Arc;

#[cfg(target_os = "macos")]
use alfred_core::{
    Core,
    platform::{AxDriver, PageDriver},
};

/// Loads nothing until first use.
#[cfg(target_os = "macos")]
pub fn drivers(core: &Arc<Core>) -> (Arc<dyn PageDriver>, Arc<dyn AxDriver>) {
    let ax = Arc::new(ax::Ax::new(core.clone(), ax_ffi::Mac));
    let eyes = ax.clone();
    let on_screen = Box::new(move |app: &str, part: &page::Part| eyes.on_screen(app, part));
    (Arc::new(page::Page::new(core.clone(), on_screen)), ax)
}

/// Text in quotes for a sentence, the way the Python remake said it.
fn quoted(s: &str) -> String {
    if s.contains('\'') && !s.contains('"') { format!("\"{s}\"") } else { format!("'{s}'") }
}
/// The first `n` characters.
fn cut(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}
