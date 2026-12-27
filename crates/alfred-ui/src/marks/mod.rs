//! Marks over all apps: `scene` what is up now, `cards` the cards and what the mouse does to them,
//! `sheets` what is on a card, `flow` the layout of a diagram, `draw` shapes as square cells, `mac` the
//! panels, `mac_cards` those of the cards, `mac_demo` the demo of the cards.
mod cards;
mod draw;
mod flow;
#[cfg(target_os = "macos")]
pub(crate) mod mac;
#[cfg(target_os = "macos")]
mod mac_cards;
#[cfg(target_os = "macos")]
mod mac_demo;
mod scene;
mod sheets;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_cards;
