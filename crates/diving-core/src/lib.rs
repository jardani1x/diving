//! OS-neutral core of Diving: everything that decides, as opposed to the
//! Windows calls that observe and act. No `unsafe`, no OS calls, so all of it
//! is tested on any OS.
#![forbid(unsafe_code)]

pub mod audit;
pub mod config;
pub mod engine;
pub mod error;
pub mod fake;
pub mod framework;
pub mod geometry;
pub mod image;
pub mod keys;
pub mod platform;
pub mod policy;
pub mod refs;
pub mod safety;
pub mod tools;
pub mod tree;

pub use engine::{AGENT_GUIDE, CancelToken, EncodedImage, Engine, ToolOutput};
