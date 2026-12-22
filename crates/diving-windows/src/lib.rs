//! Windows platform for Diving. Everything here that touches Windows is
//! compiled on Windows only; the OS-neutral decisions live in `diving-core`,
//! and the pure helpers below (argument quoting, pointer coordinates) are
//! compiled and tested everywhere.

// In `diving mcp`, stdout carries the MCP protocol: a stray print would
// corrupt it. (The fixture and probe binaries are separate crates.)
#![cfg_attr(not(test), deny(clippy::print_stdout))]

pub mod cmdline;
pub mod confirm_model;
pub mod coords;
pub mod overlay;
pub mod tray_model;

#[cfg(windows)]
mod acl;
#[cfg(windows)]
pub mod app;
#[cfg(windows)]
mod capture;
#[cfg(windows)]
mod clipboard;
#[cfg(windows)]
pub mod confirm;
#[cfg(windows)]
mod desktop;
#[cfg(windows)]
mod display;
#[cfg(windows)]
pub mod doctor;
#[cfg(windows)]
mod hooks;
#[cfg(windows)]
mod input;
#[cfg(windows)]
mod launch;
#[cfg(windows)]
mod lease;
#[cfg(windows)]
mod manifest;
#[cfg(windows)]
mod ocr;
#[cfg(windows)]
mod platform;
#[cfg(windows)]
mod process;
#[cfg(windows)]
pub mod protect;
#[cfg(windows)]
pub mod resume;
#[cfg(windows)]
pub mod secret;
#[cfg(windows)]
mod shared;
#[cfg(windows)]
mod stop;
#[cfg(windows)]
mod toplevel;
#[cfg(windows)]
pub mod tray;
#[cfg(windows)]
pub mod ui;
#[cfg(windows)]
mod uia;
#[cfg(windows)]
mod util;

#[cfg(windows)]
pub use acl::{acl_entry_count, restrict_to_current_user};
#[cfg(windows)]
pub use lease::{ACTOR_INFO, ACTOR_MUTEX, Lease};
#[cfg(windows)]
pub use manifest::embedded_manifest;
#[cfg(windows)]
pub use platform::WindowsPlatform;
#[cfg(windows)]
pub use stop::{STOP_EVENT, STOP_REASON, StopBridge};
