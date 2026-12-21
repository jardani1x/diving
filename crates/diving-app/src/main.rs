//! `diving-app.exe`: Diving's tray icon on its own (see
//! `diving_windows::app`). A GUI program: no console window opens.
//!
//! `diving-app --at-login` is how sign-in starts it: it then says nothing
//! when there is nothing to show (the icon is off, or already running).

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

fn main() -> ExitCode {
    let mut at_login = false;
    for a in std::env::args().skip(1) {
        match a.as_str() {
            "--at-login" => at_login = true,
            "--version" => {
                // A GUI program has no console to print to; the exit code
                // and the version resource are what callers check.
                return ExitCode::SUCCESS;
            }
            _ => return ExitCode::from(2),
        }
    }
    run(at_login)
}

#[cfg(windows)]
fn run(at_login: bool) -> ExitCode {
    ExitCode::from(diving_windows::app::run(at_login).clamp(0, 255) as u8)
}

#[cfg(not(windows))]
fn run(_at_login: bool) -> ExitCode {
    eprintln!("diving-app runs on Windows only");
    ExitCode::from(2)
}
