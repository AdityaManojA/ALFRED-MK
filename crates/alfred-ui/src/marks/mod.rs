//! Marks over all apps: `scene` what is up now, `draw` shapes as square cells, `mac` the panels.
#[cfg(target_os = "macos")]
pub(crate) mod ask;
mod draw;
#[cfg(target_os = "macos")]
pub(crate) mod mac;
mod scene;
#[cfg(test)]
mod tests;
