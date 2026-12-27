//! alfred-core: every contract the other crates code against. No third-party type leaks
//! out of here except serde_json::Value, chrono dates and tokio's mpsc.
#![recursion_limit = "256"] // the json! table of the defaults is that long

pub mod audio;
pub mod boot;
pub mod bus;
pub mod cache;
pub mod claude;
pub mod config;
pub mod confirm;
pub mod error;
pub mod geo;
pub mod guard;
pub mod job;
pub mod keys;
pub mod link;
pub mod logging;
pub mod marks;
pub mod net;
pub mod paths;
pub mod platform;
pub mod proc;
pub mod services;
pub mod setup;
pub mod skills;
pub mod store;
#[cfg(feature = "testkit")]
pub mod testkit;
pub mod text;
pub mod time;
pub mod tool;
pub mod tunables;
pub mod ui;

pub use boot::{AskBox, Boot, Core, Lifecycle};
pub use bus::{Bus, Event, EventKind, Meter, State};
pub use error::{AlfredError, ErrorKind, Res};
pub use serde_json::{Map, Value, json};
pub use services::Services;
pub use tool::{Args, Registry, Tool, ToolCtx, ToolOut, ToolResult};
pub use tunables::Tunables;
