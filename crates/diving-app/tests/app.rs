//! `diving-app.exe` on the real desktop: it shows the tray icon, runs once
//! per session, its Stop item reaches the session's stop event, and Quit
//! ends it. Only when asked, on the CI runner:
//! cargo test -p diving-app --test app -- --ignored --test-threads=1
#![cfg(windows)]

use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::{
    EVENT_MODIFY_STATE, OpenEventW, ResetEvent, SYNCHRONIZATION_SYNCHRONIZE, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetWindowTextW, GetWindowThreadProcessId, PostMessageW, WM_COMMAND,
};
use windows::core::{PCWSTR, w};

/// As in diving-windows: the tray's menu commands and the stop event.
const ID_STOP: usize = 101;
const ID_QUIT: usize = 107;
const STOP_EVENT: PCWSTR = w!(r"Local\Diving.Stop.v1");

struct Home(PathBuf);

impl Home {
    fn new(name: &str, config: &str) -> Home {
        let dir = std::env::temp_dir().join(format!("diving-app-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.toml"), config).unwrap();
        Home(dir)
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn app(home: &Home, args: &[&str]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_diving-app"))
        .args(args)
        .env("DIVING_HOME", &home.0)
        .spawn()
        .unwrap()
}

/// Kills the app if a check fails, so the runner is left as it was.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_exit(child: &mut Child, within: Duration) -> Option<i32> {
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        if let Some(s) = child.try_wait().unwrap() {
            return s.code();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

/// The tray window of process `pid` and its text.
fn tray_window(pid: u32) -> Option<(HWND, String)> {
    let mut after = None;
    for _ in 0..500 {
        // SAFETY: plain queries.
        let h = unsafe { FindWindowExW(None, after, w!("Diving.Tray"), PCWSTR::null()) }.ok()?;
        let mut owner = 0u32;
        // SAFETY: a plain query with a valid out pointer.
        unsafe { GetWindowThreadProcessId(h, Some(&mut owner)) };
        if owner == pid {
            let mut buf = [0u16; 256];
            // SAFETY: a plain query with a valid buffer.
            let n = unsafe { GetWindowTextW(h, &mut buf) }.max(0) as usize;
            return Some((h, String::from_utf16_lossy(&buf[..n])));
        }
        after = Some(h);
    }
    None
}

fn wait_tray(pid: u32) -> (HWND, String) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(t) = tray_window(pid).filter(|(_, text)| !text.is_empty()) {
            return t;
        }
        assert!(Instant::now() < deadline, "no tray window from diving-app");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn command(h: HWND, id: usize) {
    // SAFETY: posts a command to a window of the app under test.
    unsafe { PostMessageW(Some(h), WM_COMMAND, WPARAM(id), LPARAM(0)) }.unwrap();
}

#[test]
#[ignore = "shows a tray icon on the real desktop"]
fn the_app_shows_the_tray_once_stops_agents_and_quits() {
    let home = Home::new("tray", "");
    let mut first = Running(app(&home, &[]));
    let (tray, text) = wait_tray(first.0.id());
    assert!(
        text == "Diving tray: showing the icon"
            || text == "Diving tray: owner, waiting for the taskbar",
        "{text}"
    );
    // One per session: a second one, started at sign-in, leaves quietly.
    let mut second = app(&home, &["--at-login"]);
    assert_eq!(wait_exit(&mut second, Duration::from_secs(10)), Some(0));

    // Its Stop item stops every agent: the session's stop event.
    command(tray, ID_STOP);
    // SAFETY: opens the named event the app created.
    let event = unsafe {
        OpenEventW(
            EVENT_MODIFY_STATE | SYNCHRONIZATION_SYNCHRONIZE,
            false,
            STOP_EVENT,
        )
    }
    .expect("the app keeps the stop event alive");
    let deadline = Instant::now() + Duration::from_secs(5);
    // SAFETY: zero-timeout waits on a valid handle.
    while unsafe { WaitForSingleObject(event, 0) }.0 != 0 {
        assert!(Instant::now() < deadline, "the Stop item did not stop");
        std::thread::sleep(Duration::from_millis(50));
    }
    // Leave the runner unstopped (resuming otherwise takes the user's own
    // press).
    // SAFETY: a valid event handle.
    unsafe { ResetEvent(event) }.unwrap();

    command(tray, ID_QUIT);
    assert_eq!(wait_exit(&mut first.0, Duration::from_secs(10)), Some(0));
    assert!(tray_window(first.0.id()).is_none());
}

#[test]
#[ignore = "starts diving-app on the real desktop"]
fn at_sign_in_the_app_says_nothing_when_the_icon_is_off() {
    let home = Home::new("off", "[ui]\ntray_icon = false\n");
    let mut child = Running(app(&home, &["--at-login"]));
    assert_eq!(wait_exit(&mut child.0, Duration::from_secs(10)), Some(0));
}
