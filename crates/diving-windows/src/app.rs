//! `diving-app`: Diving's tray icon on its own, for the Start menu and for
//! login, so the icon (and its Stop item) is there before any agent starts
//! Diving. It shows no other window and acts on nothing.
//!
//! While it runs it also keeps the session's stop event alive: a stop
//! pressed while no agent runs still holds when the next one starts, until
//! the user resumes from the tray (otherwise the event, and the stop with
//! it, would end with the last Diving process).

use crate::platform::stop_keys;
use crate::stop::StopBridge;
use crate::tray::TrayInfo;
use crate::ui::{Settings, Ui};
use crate::util::{Handle, wide};
use diving_core::config::{Config, Paths};
use diving_core::keys::parse_combo;
use diving_core::safety::SafetyState;
use std::sync::Arc;
use std::time::Duration;
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MESSAGEBOX_STYLE, MessageBoxW,
};
use windows::core::{PCWSTR, w};

/// Held while a `diving-app` runs in this session: a second one quits.
pub const APP_MUTEX: &str = r"Local\Diving.App.v1";

/// Run until the user chooses Quit. `at_login`: started by Windows at
/// sign-in, so say nothing when there is nothing to show. Returns the exit
/// code.
pub fn run(at_login: bool) -> i32 {
    let Some(_running) = single_instance() else {
        if !at_login {
            message(
                "Diving's tray icon is already running: look for it in the notification area (it may be under the ^ arrow).",
                MB_ICONINFORMATION,
            );
        }
        return 0;
    };
    let paths = Paths::current();
    let file = paths.config_file();
    let config = if file.exists() {
        match Config::load(&file) {
            Ok(c) => c,
            Err(e) => {
                // The icon still works with the defaults; agents will not
                // connect until the file is corrected.
                message(
                    &format!(
                        "Diving's settings cannot be read, so the tray uses the defaults:\n\n{e}\n\nChoose Open settings in the tray menu to correct the file."
                    ),
                    MB_ICONWARNING,
                );
                Config::default()
            }
        }
    } else {
        Config::default()
    };
    if !config.ui.tray_icon {
        if !at_login {
            message(
                &format!(
                    "The tray icon is turned off (ui.tray_icon = false in {}).",
                    file.display()
                ),
                MB_ICONINFORMATION,
            );
        }
        return 0;
    }
    let hotkey = match config.stop.hotkey.trim() {
        "" => None,
        hk => parse_combo(hk).ok(),
    };
    let safety = Arc::new(SafetyState::new());
    let bridge = match StopBridge::open() {
        Ok(b) => b,
        Err(e) => {
            message(
                &format!("Diving's tray cannot start: {}", e.message),
                MB_ICONWARNING,
            );
            return 1;
        }
    };
    let watcher = bridge.attach(&safety).ok();
    // "Run doctor" needs diving.exe, installed next to this program.
    let doctor = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("diving.exe")))
        .filter(|p| p.is_file());
    let info = TrayInfo {
        logs_dir: paths.logs_dir(),
        config_file: file,
        stop_keys: stop_keys(config.stop.double_escape, hotkey.as_ref()),
        doctor,
        quit: true,
    };
    let settings = Settings {
        pill: false,
        outline: false,
        tray: Some(info),
    };
    let ui = match Ui::start(safety.clone(), settings) {
        Ok(ui) => ui,
        Err(e) => {
            message(&format!("Diving's tray cannot start: {e}"), MB_ICONWARNING);
            bridge.shut_down();
            return 1;
        }
    };
    // The UI thread ends on Quit (or when Windows ends the session).
    while ui.is_running() {
        std::thread::sleep(Duration::from_millis(500));
    }
    let _ = ui.close();
    bridge.shut_down();
    safety.set_listener(None);
    if let Some(w) = watcher {
        let _ = w.join();
    }
    0
}

/// The app's mutex, or None when another `diving-app` holds it.
fn single_instance() -> Option<Handle> {
    let name = wide(APP_MUTEX);
    // SAFETY: creates or opens a named mutex; the name is NUL-terminated.
    let h = unsafe { CreateMutexW(None, true, PCWSTR(name.as_ptr())) }.ok()?;
    // SAFETY: reads this thread's last error, set by CreateMutexW.
    let existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let h = Handle(h);
    (!existed).then_some(h)
}

fn message(text: &str, icon: MESSAGEBOX_STYLE) {
    let text = wide(text);
    // SAFETY: a modal box with no owner; the strings outlive it.
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            w!("Diving"),
            MB_OK | icon | MB_SETFOREGROUND,
        );
    }
}
