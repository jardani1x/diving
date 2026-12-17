//! `diving.exe` carries the application manifest from build.rs, which
//! Windows applies when the process starts. Without it the confirmation
//! dialog cannot be shown (it needs Common Controls 6), and Windows would
//! scale the coordinates Diving reads and clicks (DPI virtualization).
#![cfg(windows)]

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::io::AsRawHandle;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::Home;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::UI::HiDpi::{
    AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    GetDpiAwarenessContextForProcess,
};

#[test]
fn diving_exe_embeds_its_manifest() {
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_diving"));
    let xml = diving_windows::embedded_manifest(exe).expect("a manifest resource");
    // Windows reads these names and values without regard to case.
    let lower = xml.to_ascii_lowercase();
    for part in [
        r#"name="microsoft.windows.common-controls""#,
        r#"version="6.0.0.0""#,
        ">permonitorv2<",
        r#"level="asinvoker""#,
    ] {
        assert!(lower.contains(part), "{part} missing from:\n{xml}");
    }
}

/// What Windows applied, not only what the resource says. With `--fake`
/// Diving never sets its own DPI awareness, so only the manifest can make
/// the process per-monitor aware (v2).
#[test]
fn windows_runs_diving_per_monitor_dpi_aware() {
    let home = Home::new("dpi");
    let mut child = Command::new(env!("CARGO_BIN_EXE_diving"))
        .args(["mcp", "--fake"])
        .env("DIVING_HOME", &home.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start diving.exe");

    // An answer to `initialize` shows the process is running its own code,
    // so Windows has finished starting it.
    let output = child.stdout.take().expect("stdout");
    let (answer, answered) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = BufReader::new(output).read_line(&mut line);
        let _ = answer.send(line);
    });
    let mut input = child.stdin.take().expect("stdin");
    let _ = writeln!(
        input,
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18","capabilities":{{}},"clientInfo":{{"name":"diving-test","version":"1.0"}}}}}}"#
    );
    let line = answered
        .recv_timeout(Duration::from_secs(30))
        .unwrap_or_default();

    // SAFETY: the handle stays open while `child` lives; neither call
    // keeps it.
    let per_monitor_v2 = unsafe {
        let context = GetDpiAwarenessContextForProcess(HANDLE(child.as_raw_handle()));
        AreDpiAwarenessContextsEqual(context, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).as_bool()
    };

    drop(input); // the end of input ends the session
    let errors = end(child);
    assert!(
        line.contains(r#""id":1"#),
        "diving.exe did not answer initialize: {line:?}\nstderr: {errors}"
    );
    assert!(
        per_monitor_v2,
        "diving.exe is not per-monitor DPI aware (v2)\nstderr: {errors}"
    );
}

/// Wait up to 10 s for `child` to exit, kill it if it has not, and return
/// what it wrote to stderr.
fn end(mut child: Child) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !matches!(child.try_wait(), Ok(Some(_))) {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut errors = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut errors);
    }
    errors
}
