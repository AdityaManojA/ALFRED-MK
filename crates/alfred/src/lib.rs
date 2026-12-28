//! The app: RUST_ARCHITECTURE.md sections 2 and 5. main.rs only reads the arguments.
pub mod check;
pub mod drill_cli;
#[cfg(any(windows, target_os = "linux", test))] // the test also runs on a Mac
pub mod instance;
pub mod lifecycle;
pub mod task_cli;
pub mod wiring;
