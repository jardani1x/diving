//! [`WindowsPlatform`]: the [`Platform`] implementation for Windows.
//!
//! Lazily activated: creating it opens the shared stop event (so a stop
//! pressed anywhere reaches this process) and nothing else; the first tool
//! call installs the input hooks, and the first action starts the UI
//! thread (the activity pill and the target outline).

use crate::confirm::{self, Outcome};
use crate::confirm_model;
use crate::hooks::{HookShared, Hooks};
use crate::input::{self, Input};
use crate::lease::Lease;
use crate::process::{self, IL_HIGH};
use crate::stop::StopBridge;
use crate::tray::TrayInfo;
use crate::ui::{self, Ui};
use crate::uia::Uia;
use crate::{capture, clipboard, desktop, display, launch, ocr, toplevel};
use diving_core::config::Config;
use diving_core::error::{ErrorCode, ToolError, ToolResult};
use diving_core::geometry::{Display, Point, Rect};
use diving_core::image::Image;
use diving_core::keys::{Combo, parse_combo};
use diving_core::platform::{
    Activity, ConfirmAnswer, ConfirmRequest, Confirmed, DesktopState, ElementAction, InputEvent,
    LaunchRequest, Launched, OcrLine, Platform, TreeRequest, WindowAction, WindowId, WindowInfo,
};
use diving_core::safety::SafetyState;
use diving_core::tree::{ElementHandle, ElementNode};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// If this many of Diving's own input records went by without the hooks
/// seeing any of them for this long, Windows has removed the hooks.
const LIVENESS_EVENTS: u64 = 10;
const LIVENESS_TIME: Duration = Duration::from_secs(1);
/// After the UI thread failed to start, actions go on without it and the
/// next try waits this long (a try can take seconds when Windows is busy).
const UI_RETRY: Duration = Duration::from_secs(60);

/// The UI thread, once started.
#[derive(Default)]
struct UiSlot {
    ui: Option<Ui>,
    /// After a failed start: no new try before then.
    retry_at: Option<Instant>,
}

struct Liveness {
    seen_ms: u64,
    acked_sent: u64,
    acked_at: Instant,
}

struct Armed {
    hooks: Hooks,
    shared: Arc<HookShared>,
}

pub struct WindowsPlatform {
    safety: Arc<SafetyState>,
    double_escape: bool,
    hotkey: Option<Combo>,
    own_pid: u32,
    own_il: u32,
    uia: Uia,
    input: Input,
    armed: Mutex<Option<Armed>>,
    liveness: Mutex<Liveness>,
    stop: Arc<StopBridge>,
    watcher: Option<JoinHandle<()>>,
    lease: Lease,
    ui_settings: ui::Settings,
    /// `ui.tray_icon`: show the tray icon once [`WindowsPlatform::with_tray`]
    /// says where the logs and settings are.
    tray_enabled: bool,
    /// Started by the first action, or by activation when there is a tray.
    ui: Mutex<UiSlot>,
    /// [`Platform::close`] ran: the UI never starts again.
    closed: AtomicBool,
    /// The foreground window (and its process) last found not to be
    /// Diving's, by [`WindowsPlatform::check_keyboard_target`].
    keyboard_ok: Mutex<Option<(isize, u32)>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl WindowsPlatform {
    pub fn new(safety: Arc<SafetyState>, config: &Config) -> ToolResult<WindowsPlatform> {
        display::make_dpi_aware();
        // Every thread may then use COM objects without its own setup.
        let _ = windows::core::init_mta();
        let hotkey =
            match config.stop.hotkey.trim() {
                "" => None,
                hk => Some(parse_combo(hk).map_err(|e| {
                    ToolError::invalid(format!("stop.hotkey in the config: {}", e.0))
                })?),
            };
        let stop = StopBridge::open()?;
        let watcher = stop.attach(&safety).ok();
        Ok(WindowsPlatform {
            double_escape: config.stop.double_escape,
            hotkey,
            own_pid: std::process::id(),
            own_il: process::own_integrity(),
            uia: Uia::new(),
            input: Input::default(),
            armed: Mutex::new(None),
            liveness: Mutex::new(Liveness {
                seen_ms: 0,
                acked_sent: 0,
                acked_at: Instant::now(),
            }),
            stop,
            watcher,
            lease: Lease::start()?,
            ui_settings: ui::Settings {
                pill: config.ui.show_overlay,
                outline: config.ui.show_overlay && config.ui.highlight_ms > 0,
                tray: None,
            },
            tray_enabled: config.ui.tray_icon,
            closed: AtomicBool::new(false),
            keyboard_ok: Mutex::new(None),
            ui: Mutex::new(UiSlot::default()),
            safety,
        })
    }

    pub fn safety(&self) -> &Arc<SafetyState> {
        &self.safety
    }

    /// Show the tray icon (if `ui.tray_icon` is on) from the first tool
    /// call: its menu opens these folders and files.
    pub fn with_tray(mut self, logs_dir: PathBuf, config_file: PathBuf) -> WindowsPlatform {
        if self.tray_enabled {
            self.ui_settings.tray = Some(TrayInfo {
                logs_dir,
                config_file,
                stop_keys: stop_keys(self.double_escape, self.hotkey.as_ref()),
                doctor: std::env::current_exe().ok(),
                quit: false,
            });
        }
        self
    }

    /// The UI thread, started if it is not running and may be (tried).
    fn ui_slot(&self) -> MutexGuard<'_, UiSlot> {
        let mut slot = lock(&self.ui);
        if self.closed.load(Ordering::SeqCst) {
            return slot;
        }
        if slot.ui.as_ref().is_none_or(|u| !u.is_running()) {
            slot.ui = None;
            if slot.retry_at.is_none_or(|t| Instant::now() >= t) {
                // Nothing to hide when it cannot start: acting goes on, and
                // the stop keys still work.
                match Ui::start(self.safety.clone(), self.ui_settings.clone()) {
                    Ok(u) => slot.ui = Some(u),
                    Err(_) => slot.retry_at = Some(Instant::now() + UI_RETRY),
                }
            }
        }
        slot
    }

    /// Whether the shared stop event is signaled (for status and tests).
    pub fn stop_signaled(&self) -> bool {
        self.stop.is_signaled()
    }

    /// Where the activity pill shows, if it does (for tests).
    pub fn pill(&self) -> Option<Rect> {
        lock(&self.ui).ui.as_ref().and_then(Ui::pill)
    }

    /// Before Windows is asked what is at `p`, or input goes there: move
    /// any Diving pill (this process's or another's) out of the way, so it
    /// neither hides the target from the policy nor catches the click.
    fn clear_point(&self, p: Point) {
        ui::clear_pills(p);
    }

    /// Keystrokes go to the foreground window, whatever target the engine
    /// resolved: refuse them when that window is Diving's own (invariant 7).
    /// Diving's hidden tray window stays in the foreground after its menu
    /// closes, and a dialog of Diving's must hear only the user.
    fn check_keyboard_target(&self) -> ToolResult<()> {
        let fg = toplevel::foreground();
        if fg.is_invalid() {
            return Ok(());
        }
        // Most keystrokes go to the window checked last: two cheap calls.
        let seen = (fg.0 as isize, toplevel::pid_of(fg));
        if *lock(&self.keyboard_ok) == Some(seen) {
            return Ok(());
        }
        if toplevel::is_diving(fg, self.own_pid) {
            return Err(ToolError::new(
                ErrorCode::DeniedByPolicy,
                "Not allowed: a window of Diving's has the keyboard focus, and agents \
                 cannot act on Diving's own windows.",
            )
            .with_recovery("Give a ref or a window to put the focus in the app first."));
        }
        *lock(&self.keyboard_ok) = Some(seen);
        Ok(())
    }

    /// (Re)install the input hooks.
    fn arm(&self, armed: &mut Option<Armed>) -> ToolResult<()> {
        *armed = None; // removes the old hooks first
        let shared = HookShared::new(self.safety.clone(), self.double_escape, self.hotkey.clone());
        match Hooks::start(shared.clone()) {
            Ok(hooks) => {
                *armed = Some(Armed { hooks, shared });
                *lock(&self.liveness) = Liveness {
                    seen_ms: 0,
                    acked_sent: self.input.sent(),
                    acked_at: Instant::now(),
                };
                self.safety.set_hooks_alive(true);
                Ok(())
            }
            Err(e) => {
                self.safety.set_hooks_alive(false);
                Err(ToolError::platform(format!(
                    "Diving could not arm its emergency stop: {e}."
                ))
                .with_recovery("Restart the agent's connection to Diving; run `diving doctor` if it persists."))
            }
        }
    }

    /// For `diving doctor`: arm the hooks if they are not running, send one
    /// event of Diving's own that changes nothing (the pointer moves to
    /// where it already is), and wait up to `wait` for the hooks to see it.
    /// Returns how long that took. Only what the hooks saw counts: the user
    /// nudging the mouse meanwhile does not fail the check.
    pub fn hook_check(&self, wait: Duration) -> Result<Duration, String> {
        {
            let mut armed = lock(&self.armed);
            if !armed.as_ref().is_some_and(|a| a.hooks.is_running()) {
                self.arm(&mut armed).map_err(|e| e.message.clone())?;
            }
        }
        let seen = || {
            lock(&self.armed)
                .as_ref()
                .map_or(0, |a| a.shared.last_ours_ms())
        };
        let before = seen();
        let at = input::cursor_pos().map_err(|e| e.message)?;
        let start = Instant::now();
        let sent = self.input.send(&InputEvent::MouseMove(at));
        while start.elapsed() < wait {
            if seen() != before {
                return Ok(start.elapsed());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Err(match sent {
            Err(e) => format!("Diving could not send its test input: {}", e.message),
            Ok(()) => format!(
                "the hooks did not see Diving's own test input within {} ms",
                wait.as_millis()
            ),
        })
    }

    /// Before injected input: the hooks must be running and still seeing
    /// Diving's own events. Windows removes a low-level hook without notice
    /// when it once answers too slowly; that is noticed here and the hooks
    /// are put back.
    fn check_hooks(&self) -> ToolResult<()> {
        let mut armed = lock(&self.armed);
        let running = armed.as_ref().is_some_and(|a| a.hooks.is_running());
        if !running {
            return self.arm(&mut armed);
        }
        let seen = armed.as_ref().map_or(0, |a| a.shared.last_ours_ms());
        let sent = self.input.sent();
        let mut lv = lock(&self.liveness);
        if seen != lv.seen_ms {
            *lv = Liveness {
                seen_ms: seen,
                acked_sent: sent,
                acked_at: Instant::now(),
            };
            return Ok(());
        }
        if sent.saturating_sub(lv.acked_sent) >= LIVENESS_EVENTS
            && lv.acked_at.elapsed() >= LIVENESS_TIME
        {
            drop(lv);
            return self.arm(&mut armed);
        }
        Ok(())
    }
}

impl Drop for WindowsPlatform {
    fn drop(&mut self) {
        let ui = lock(&self.ui).ui.take();
        drop(ui); // closes the pill and the outline, outside the lock
        self.safety.set_listener(None);
        self.stop.shut_down();
        *lock(&self.armed) = None;
        self.safety.set_hooks_alive(false);
        if let Some(w) = self.watcher.take() {
            let _ = w.join();
        }
    }
}

impl Platform for WindowsPlatform {
    fn activate(&self) -> ToolResult<()> {
        if self.ui_settings.tray.is_some() {
            drop(self.ui_slot());
        }
        let mut armed = lock(&self.armed);
        if armed.as_ref().is_some_and(|a| a.hooks.is_running()) {
            return Ok(());
        }
        self.arm(&mut armed)
    }

    fn own_pid(&self) -> u32 {
        self.own_pid
    }

    fn is_elevated(&self) -> bool {
        self.own_il >= IL_HIGH
    }

    fn desktop_state(&self) -> DesktopState {
        desktop::state()
    }

    fn displays(&self) -> ToolResult<Vec<Display>> {
        display::displays()
    }

    fn windows(&self) -> ToolResult<Vec<WindowInfo>> {
        toplevel::list(self.own_pid, self.own_il)
    }

    fn window_at(&self, p: Point) -> ToolResult<Option<WindowId>> {
        self.clear_point(p);
        Ok(toplevel::at(p))
    }

    fn window_action(&self, id: WindowId, action: WindowAction) -> ToolResult<()> {
        toplevel::act(id, action)
    }

    fn process_modules(&self, pid: u32) -> Vec<String> {
        process::modules(pid)
    }

    fn capture(&self, region: Rect) -> ToolResult<Image> {
        capture::capture(region)
    }

    fn element_tree(&self, req: &TreeRequest) -> ToolResult<ElementNode> {
        self.uia.tree(req)
    }

    fn element_refresh(&self, handle: ElementHandle) -> ToolResult<ElementNode> {
        self.uia.refresh(handle)
    }

    fn element_at(&self, p: Point) -> ToolResult<Option<ElementNode>> {
        self.clear_point(p);
        self.uia.at(p)
    }

    fn focused_element(&self) -> ToolResult<Option<ElementNode>> {
        self.uia.focused()
    }

    fn element_action(&self, handle: ElementHandle, action: &ElementAction) -> ToolResult<()> {
        self.uia.act(handle, action)
    }

    fn element_text(&self, handle: ElementHandle, max_chars: usize) -> ToolResult<String> {
        self.uia.text(handle, max_chars)
    }

    fn password_fields(&self, window: WindowId) -> ToolResult<Vec<Rect>> {
        self.uia.password_fields(window)
    }

    fn send_input(&self, event: &InputEvent) -> ToolResult<()> {
        // Letting go of a key or button is always allowed, so a stop can
        // release what the agent holds even if the hooks are in trouble.
        let releasing = matches!(
            event,
            InputEvent::Key { down: false, .. } | InputEvent::MouseButton { down: false, .. }
        );
        if !releasing {
            self.check_hooks()?;
        }
        match event {
            InputEvent::MouseMove(p)
            | InputEvent::MouseButton { at: p, .. }
            | InputEvent::Wheel { at: p, .. } => self.clear_point(*p),
            InputEvent::Key { down: true, .. } | InputEvent::Unicode { down: true, .. } => {
                self.check_keyboard_target()?
            }
            InputEvent::Key { .. } | InputEvent::Unicode { .. } => {}
        }
        self.input.send(event)
    }

    fn cursor_pos(&self) -> ToolResult<Point> {
        input::cursor_pos()
    }

    fn clipboard_text(&self) -> ToolResult<Option<String>> {
        clipboard::get_text()
    }

    fn set_clipboard_text(&self, text: &str) -> ToolResult<()> {
        clipboard::set_text(text)
    }

    fn launch(&self, req: &LaunchRequest) -> ToolResult<Launched> {
        launch::launch(req)
    }

    fn ocr(&self, image: &Image) -> ToolResult<Vec<OcrLine>> {
        ocr::recognize(image)
    }

    fn confirm(&self, req: &ConfirmRequest) -> Confirmed {
        if self.closed.load(Ordering::SeqCst) || self.safety.is_stopped() {
            return ConfirmAnswer::Unavailable.into();
        }
        let question = confirm_model::confirmation(
            &req.client,
            &req.action,
            &req.reasons,
            req.timeout,
            req.target,
        );
        // The pill says who waits, and the outline shows what the question
        // is about.
        self.show_activity(&Activity::Acting {
            client: req.client.clone(),
            action: "waiting for your answer".into(),
            target: req.target,
        });
        let end = || {
            self.safety.is_stopped()
                || self.closed.load(Ordering::SeqCst)
                || req.cancel.as_ref().is_some_and(|c| c.is_cancelled())
        };
        // Asked on this thread (the engine's call), which waits anyway.
        let asked = confirm::ask(&question, &end);
        self.show_activity(&Activity::Idle);
        let answer = match asked.outcome {
            Outcome::Chosen(confirm_model::ID_ALLOW) => ConfirmAnswer::Allow,
            Outcome::Chosen(confirm_model::ID_ALLOW_SESSION) => ConfirmAnswer::AllowForSession,
            // Deny, Esc, the close box; or a stop or cancel, which the
            // engine reports as such.
            Outcome::Chosen(_) | Outcome::Ended => ConfirmAnswer::Deny,
            Outcome::TimedOut => ConfirmAnswer::TimedOut,
            Outcome::Failed(_) => ConfirmAnswer::Unavailable,
        };
        Confirmed {
            answer,
            ignored: asked.ignored,
        }
    }

    fn show_activity(&self, activity: &Activity) {
        if !self.ui_settings.pill && !self.ui_settings.outline {
            return;
        }
        // Idle only matters to a UI that is already there.
        let slot = if matches!(activity, Activity::Idle) {
            lock(&self.ui)
        } else {
            self.ui_slot()
        };
        if let Some(u) = slot.ui.as_ref() {
            u.show(activity);
        }
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let ui = lock(&self.ui).ui.take();
        drop(ui); // waits (up to 2 s) for the tray icon to go
    }

    fn acquire_actor(&self, client: &str) -> ToolResult<()> {
        self.lease.acquire(client)
    }
}

/// How the keyboard stops agents, in words ("" when it cannot).
pub(crate) fn stop_keys(double_escape: bool, hotkey: Option<&Combo>) -> String {
    let hotkey = hotkey.map(|c| {
        c.canonical()
            .split('+')
            .map(|k| {
                let mut ch = k.chars();
                ch.next()
                    .map(|f| f.to_uppercase().chain(ch).collect::<String>())
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>()
            .join("+")
    });
    match (double_escape, hotkey) {
        (true, Some(h)) => format!("press Esc twice or {h}"),
        (true, None) => "press Esc twice".into(),
        (false, Some(h)) => format!("press {h}"),
        (false, None) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows removes a low-level hook without notice when it once answers
    /// too slowly (a slow or overloaded machine), and the hook thread goes
    /// on running. Waiting for that would make the test slow and flaky, so
    /// the hook thread is told to unhook instead: the state afterwards is
    /// the same. Before more input goes out, `check_hooks` must notice and
    /// put the hooks back.
    #[test]
    #[ignore = "drives the real desktop; run on the CI runner"]
    fn hooks_removed_by_windows_are_put_back_before_more_input() {
        let safety = Arc::new(SafetyState::new());
        let p = WindowsPlatform::new(safety.clone(), &Config::default())
            .expect("create the Windows platform");
        let wait = Duration::from_secs(3);
        p.hook_check(wait)
            .expect("the hooks see Diving's input at first");

        lock(&p.armed)
            .as_ref()
            .expect("armed")
            .hooks
            .unhook_like_windows();
        let silent = p.hook_check(Duration::from_millis(500));
        assert!(
            silent.is_err(),
            "the hooks are gone but the thread runs: {silent:?}"
        );
        assert!(
            lock(&p.armed)
                .as_ref()
                .is_some_and(|a| a.hooks.is_running())
        );

        // As before each action: check, then send. A pointer move to where
        // the pointer already is changes nothing on the desktop.
        let start = Instant::now();
        for _ in 0..(LIVENESS_EVENTS * 3) {
            p.check_hooks().expect("check_hooks");
            let at = input::cursor_pos().expect("cursor position");
            p.input.send(&InputEvent::MouseMove(at)).expect("send");
            std::thread::sleep(LIVENESS_TIME / 10);
        }
        assert!(start.elapsed() > LIVENESS_TIME);
        p.hook_check(wait)
            .expect("the hooks were put back and see Diving's input again");
        assert!(safety.hooks_alive());
    }
}
