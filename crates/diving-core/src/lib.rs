//! OS-neutral core of Diving: everything that decides, as opposed to the
//! Windows calls that observe and act. No `unsafe`, no OS calls, so all of it
//! is tested on any OS.
#![forbid(unsafe_code)]
// In `diving mcp`, stdout carries the MCP protocol: a stray print would
// corrupt it. Write diagnostics to stderr or the audit log.
#![cfg_attr(not(test), deny(clippy::print_stdout))]

pub mod audit;
pub mod config;
pub mod engine;
pub mod error;
pub mod fake;
pub mod framework;
pub mod geometry;
pub mod guard;
pub mod image;
pub mod keys;
pub mod platform;
pub mod policy;
pub mod refs;
pub mod safety;
pub mod text;
pub mod tools;
pub mod tree;

pub use engine::{AGENT_GUIDE, Caller, CancelToken, EncodedImage, Engine, ToolOutput};
