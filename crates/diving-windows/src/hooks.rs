//! Low-level keyboard and mouse hooks on a dedicated thread. They feed the
//! emergency stop (Esc twice, the stop hotkey) and user takeover, and note
//! when Diving's own tagged events pass, so a hook Windows removed silently
//! is noticed. Callbacks only update shared state: they never block and
//! never swallow an event.

use crate::util::now_ms;
use diving_core::keys::{Combo, Vk};
use diving_core::safety::{KeyWatch, Origin, SafetyState, classify};
use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLMHF_INJECTED,
    MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP,
    WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEHWHEEL, WM_MOUSEWHEEL, WM_QUIT, WM_RBUTTONDOWN,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_USER, WM_XBUTTONDOWN,
};

/// State the hook callbacks update, shared with the platform.
pub struct HookShared {
    safety: Arc<SafetyState>,
    keys: Mutex<KeyWatch>,
    /// When (`util::now_ms`) a hook last saw one of Diving's own events.
    last_ours_ms: AtomicU64,
}

impl HookShared {
    pub fn new(safety: Arc<SafetyState>, double_escape: bool, hotkey: Option<Combo>) -> Arc<Self> {
        Arc::new(HookShared {
            safety,
            keys: Mutex::new(KeyWatch::new(double_escape, hotkey)),
            last_ours_ms: AtomicU64::new(0),
        })
    }

    pub fn last_ours_ms(&self) -> u64 {
        self.last_ours_ms.load(Ordering::SeqCst)
    }

    fn ours(&self) {
        self.last_ours_ms.store(now_ms(), Ordering::SeqCst);
    }

    fn on_key(&self, vk: u32, down: bool, injected: bool, extra: usize) {
        let origin = classify(injected, extra);
        if origin == Origin::Ours {
            self.ours();
            return;
        }
        if down {
            self.safety.note_user_input();
        }
        let verdict = self.keys.lock().unwrap_or_else(|e| e.into_inner()).key(
            Vk(vk as u16),
            down,
            Instant::now(),
        );
        if let Some(reason) = verdict {
            self.safety.stop(reason);
        }
    }

    fn on_mouse(&self, msg: u32, injected: bool, extra: usize) {
        let origin = classify(injected, extra);
        if origin == Origin::Ours {
            self.ours();
            return;
        }
        // Presses and scrolls count as the user taking over; plain moves do
        // not (a nudged mouse should not abort typing).
        if matches!(
            msg,
            WM_LBUTTONDOWN
                | WM_RBUTTONDOWN
                | WM_MBUTTONDOWN
                | WM_XBUTTONDOWN
                | WM_MOUSEWHEEL
                | WM_MOUSEHWHEEL
        ) {
            self.safety.note_user_input();
        }
    }
}

thread_local! {
    /// The hook thread's shared state (callbacks run on that thread).
    static HOOK: RefCell<Option<Arc<HookShared>>> = const { RefCell::new(None) };
}

fn with_shared(f: impl FnOnce(&HookShared)) {
    HOOK.with(|h| {
        if let Ok(b) = h.try_borrow()
            && let Some(s) = b.as_ref()
        {
            f(s)
        }
    });
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: for code >= 0 (HC_ACTION) lparam points to a KBDLLHOOKSTRUCT.
        let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let msg = wparam.0 as u32;
        let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        if down || up {
            let injected = k.flags.contains(LLKHF_INJECTED);
            with_shared(|s| s.on_key(k.vkCode, down, injected, k.dwExtraInfo));
        }
    }
    // SAFETY: passes the event on unchanged.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: for code >= 0 (HC_ACTION) lparam points to an MSLLHOOKSTRUCT.
        let m = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        let injected = m.flags & LLMHF_INJECTED != 0;
        with_shared(|s| s.on_mouse(wparam.0 as u32, injected, m.dwExtraInfo));
    }
    // SAFETY: passes the event on unchanged.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// The running hook thread; dropping it removes the hooks.
pub struct Hooks {
    thread_id: u32,
    join: Option<JoinHandle<()>>,
}

/// Posted to the hook thread to check that it still pumps messages.
const WM_PING: u32 = WM_USER + 1;
/// Tests only: the hook thread removes its hooks and goes on pumping
/// messages, which is what Windows leaves behind when it removes a hook
/// that answered too slowly. Release builds ignore the message.
#[cfg(test)]
const WM_TEST_UNHOOK: u32 = WM_USER + 2;

impl Hooks {
    pub fn start(shared: Arc<HookShared>) -> Result<Hooks, String> {
        let (tx, rx) = mpsc::channel::<Result<u32, String>>();
        let join = std::thread::Builder::new()
            .name("diving-hooks".into())
            .spawn(move || hook_thread(shared, tx))
            .map_err(|e| format!("could not start the input hook thread: {e}"))?;
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(thread_id)) => Ok(Hooks {
                thread_id,
                join: Some(join),
            }),
            Ok(Err(e)) => {
                let _ = join.join();
                Err(e)
            }
            Err(_) => Err("the input hook thread did not start in time".into()),
        }
    }

    /// The thread is alive and its message queue accepts messages.
    pub fn is_running(&self) -> bool {
        let alive = self.join.as_ref().is_some_and(|j| !j.is_finished());
        // SAFETY: posting a no-op message to a thread id we own.
        alive
            && unsafe { PostThreadMessageW(self.thread_id, WM_PING, WPARAM(0), LPARAM(0)) }.is_ok()
    }

    /// Tests only: see `WM_TEST_UNHOOK`. Returns once the hooks are gone.
    #[cfg(test)]
    pub fn unhook_like_windows(&self) {
        // SAFETY: posting a message to a thread id we own.
        unsafe { PostThreadMessageW(self.thread_id, WM_TEST_UNHOOK, WPARAM(0), LPARAM(0)) }
            .expect("post to the hook thread");
        // The thread handles it at once; the next message proves it did.
        std::thread::sleep(Duration::from_millis(200));
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        // SAFETY: asks the hook thread's message loop to end.
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn hook_thread(shared: Arc<HookShared>, ready: mpsc::Sender<Result<u32, String>>) {
    HOOK.with(|h| *h.borrow_mut() = Some(shared));
    // SAFETY: installs two global low-level hooks owned by this thread and
    // removes them before the thread ends; the message loop below is what
    // delivers their callbacks.
    unsafe {
        let module = GetModuleHandleW(None).ok().map(|m| HINSTANCE(m.0));
        let kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), module, 0);
        let ms = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), module, 0);
        let (kb, ms) = match (kb, ms) {
            (Ok(k), Ok(m)) => (k, m),
            (k, m) => {
                let mut why = String::new();
                match k {
                    Ok(k) => {
                        let _ = UnhookWindowsHookEx(k);
                    }
                    Err(e) => why = format!("keyboard hook: {e}"),
                }
                match m {
                    Ok(m) => {
                        let _ = UnhookWindowsHookEx(m);
                    }
                    Err(e) => why = format!("{why} mouse hook: {e}"),
                }
                let _ = ready.send(Err(format!(
                    "could not install input hooks ({})",
                    why.trim()
                )));
                return;
            }
        };
        // Make sure the message queue exists before anyone posts to it.
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        let _ = ready.send(Ok(GetCurrentThreadId()));
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            #[cfg(test)]
            if msg.message == WM_TEST_UNHOOK {
                // Unhooking twice (here and below) only fails the second call.
                let _ = UnhookWindowsHookEx(kb);
                let _ = UnhookWindowsHookEx(ms);
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = UnhookWindowsHookEx(kb);
        let _ = UnhookWindowsHookEx(ms);
    }
    HOOK.with(|h| *h.borrow_mut() = None);
}
