//! Marks over all apps: `scene` what is up now, `cards` the cards and what the mouse does to them,
//! `sheets` what is on a card, `flow` the layout of a diagram, `draw` shapes as square cells, `mac` the
//! panels, `mac_cards` those of the cards, `mac_demo` the demo of the cards, `orb` the
//! orb beside the pointer, `jobs` the running jobs, `mac_orb` the panels of both, `mac_orb_demo` their demo,
//! `notch` the capsule at the notch, `mac_notch` its panel, `mac_notch_demo` its demo,
//! `ask` screen mode and the box to type in, `game` where all goes while a game fills the display, `mac_game`
//! finds that out, `mac_motion_demo` the demo of both and of what moves on and around the cards,
//! `model` molecules and wire models that turn, `mac_model_demo` their demo,
//! `helper` the card beside System Settings, `mac_helper` its panel and its demo.
#[cfg(target_os = "macos")]
pub(crate) mod ask;
mod cards;
mod draw;
mod flow;
mod game;
mod helper;
mod jobs;
#[cfg(target_os = "macos")]
pub(crate) mod mac;
#[cfg(target_os = "macos")]
mod mac_cards;
#[cfg(target_os = "macos")]
mod mac_demo;
#[cfg(target_os = "macos")]
mod mac_game;
#[cfg(target_os = "macos")]
pub(crate) mod mac_helper;
#[cfg(target_os = "macos")]
mod mac_model_demo;
#[cfg(target_os = "macos")]
mod mac_motion_demo;
#[cfg(target_os = "macos")]
pub(crate) mod mac_notch;
#[cfg(target_os = "macos")]
pub(crate) mod mac_notch_demo;
#[cfg(target_os = "macos")]
mod mac_orb;
#[cfg(target_os = "macos")]
mod mac_orb_demo;
mod model;
mod notch;
mod orb;
mod scene;
mod sheets;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_cards;
#[cfg(test)]
mod tests_motion;
#[cfg(test)]
mod tests_notch;
#[cfg(test)]
mod tests_orb;
