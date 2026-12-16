//! `diving stop` and `diving status`: the shared stop, from a terminal.
//!
//! There is deliberately no resume command here: resuming needs the user's
//! physical click on Diving's own prompt (docs/HANDOFF.md, invariant 12), so
//! an agent that can run commands cannot undo the user's stop.

#![allow(clippy::print_stdout)]

use std::process::ExitCode;

#[cfg(windows)]
pub fn stop() -> ExitCode {
    match diving_windows::StopBridge::open() {
        Ok(bridge) => {
            bridge.signal("stopped with `diving stop`");
            println!("Stopped every agent that uses Diving.");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("diving: {}", e.summary());
            ExitCode::from(1)
        }
    }
}

#[cfg(windows)]
pub fn status() -> ExitCode {
    let bridge = match diving_windows::StopBridge::open() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("diving: {}", e.summary());
            return ExitCode::from(1);
        }
    };
    if bridge.is_signaled() {
        println!("Stopped: yes ({})", bridge.reason());
    } else {
        println!("Stopped: no");
    }
    match diving_windows::Lease::holder() {
        Some(h) => println!("Acting: {h}"),
        None => println!("Acting: nobody"),
    }
    ExitCode::SUCCESS
}

#[cfg(not(windows))]
pub fn stop() -> ExitCode {
    eprintln!("diving: `diving stop` works on Windows only");
    ExitCode::from(2)
}

#[cfg(not(windows))]
pub fn status() -> ExitCode {
    eprintln!("diving: `diving status` works on Windows only");
    ExitCode::from(2)
}
