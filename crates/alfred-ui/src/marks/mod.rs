//! Marks over all apps: `scene` what is up now, `cards` the cards and what the mouse does to them,
//! `sheets` what is on a card, `flow` the layout of a diagram, `draw` shapes as square cells, `mac` the
//! panels, `mac_cards` those of the cards, `mac_demo` the demo of the cards, `orb` the
//! orb beside the pointer, `jobs` the running jobs, `mac_orb` the panels of both, `mac_orb_demo` their demo,
//! `notch` the capsule at the notch, `mac_notch` its panel, `mac_notch_demo` its demo,
//! `helper` the card beside System Settings, `mac_helper` its panel and its demo,
//! `ask` screen mode and the box to type in.
#[cfg(target_os = "macos")]
pub(crate) mod ask;
mod cards;
mod draw;
mod flow;
mod helper;
mod jobs;
#[cfg(target_os = "macos")]
pub(crate) mod mac;
#[cfg(target_os = "macos")]
mod mac_cards;
#[cfg(target_os = "macos")]
mod mac_demo;
#[cfg(target_os = "macos")]
pub(crate) mod mac_helper;
#[cfg(target_os = "macos")]
pub(crate) mod mac_notch;
#[cfg(target_os = "macos")]
pub(crate) mod mac_notch_demo;
#[cfg(target_os = "macos")]
mod mac_orb;
#[cfg(target_os = "macos")]
mod mac_orb_demo;
mod notch;
mod orb;
mod scene;
mod sheets;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_cards;
#[cfg(test)]
mod tests_notch;
#[cfg(test)]
mod tests_orb;
