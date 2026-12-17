//! `diving stop`, `diving resume` and `diving status`: the shared stop,
//! from a terminal.
//!
//! `diving resume` does not resume by itself: it shows Diving's question,
//! and only the user's own click or key press on its Resume button resumes
//! (docs/HANDOFF.md, invariant 12). An agent that can run commands can make
//! the question appear, but cannot answer it.

#![allow(clippy::print_stdout)]

use std::process::ExitCode;
use std::time::Duration;

#[cfg(windows)]
pub fn stop() -> ExitCode {
    match diving_windows::StopBridge::open() {
        Ok(bridge) => {
            bridge.signal("the `diving stop` command");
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

/// Exit codes: 0 if agents can act when it ends, 1 if they stay stopped,
/// 2 if Diving could not ask.
#[cfg(windows)]
pub fn resume(timeout: Duration) -> ExitCode {
    use diving_windows::resume::{self, Resumed};
    let bridge = match diving_windows::StopBridge::open() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("diving: {}", e.summary());
            return ExitCode::from(2);
        }
    };
    if !bridge.is_signaled() {
        println!("Agents are not stopped.");
        return ExitCode::SUCCESS;
    }
    println!("Stopped: {}", bridge.reason());
    println!("Answer Diving's question on the screen to let agents act again.");
    let asked = resume::ask(&*bridge, timeout, &|| false);
    for why in &asked.ignored {
        println!("{}", why.explain());
    }
    let (text, code) = match asked.answer {
        Resumed::Yes => ("Resumed: agents can act again.", 0),
        Resumed::NotStopped => ("Agents are no longer stopped.", 0),
        Resumed::No => ("Agents stay stopped.", 1),
        Resumed::TimedOut => ("No answer in time: agents stay stopped.", 1),
        Resumed::AlreadyAsking => (
            "Diving is already asking whether agents may act again: answer that question.",
            1,
        ),
        Resumed::Ended => ("Agents stay stopped.", 1),
        Resumed::Failed(e) => {
            eprintln!("diving: could not ask whether to resume: {e}");
            return ExitCode::from(2);
        }
    };
    println!("{text}");
    ExitCode::from(code)
}

#[cfg(not(windows))]
pub fn stop() -> ExitCode {
    eprintln!("diving: `diving stop` works on Windows only");
    ExitCode::from(2)
}

#[cfg(not(windows))]
pub fn resume(_timeout: Duration) -> ExitCode {
    eprintln!("diving: `diving resume` works on Windows only");
    ExitCode::from(2)
}

#[cfg(not(windows))]
pub fn status() -> ExitCode {
    eprintln!("diving: `diving status` works on Windows only");
    ExitCode::from(2)
}
