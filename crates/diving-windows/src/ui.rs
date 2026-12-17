//! Diving's own windows on the user's desktop: the activity pill (which
//! agent acts and what it does, with a Stop button that, once used, offers
//! to resume) and the outline around the target of an action. They live on one thread with a message loop,
//! started on first use. Other threads queue commands on a channel and
//! wake the thread through a message-only window: window messages, unlike
//! thread messages, are not lost while a menu or dialog runs its own loop.
//!
//! Every window here uses a class named `Diving.*` (agents cannot act on
//! it, invariant 7), is an untitled tool window (a popup, never shown to
//! agents as a window) and is left out of screen captures, so screenshots
//! show what is behind it. The pill moves out of the way of the target of
//! an action and of any point an agent is about to click, whichever Diving
//! process it belongs to ([`clear_pills`]); the outline is click-through
//! and never covers its target.

use crate::overlay::{
    self, BUTTON_WIDTH, OUTLINE_GAP, OUTLINE_THICKNESS, PILL_HEIGHT, PILL_MARGIN, PILL_WIDTH, scale,
};
use crate::resume;
use crate::tray::{self, TrayInfo};
use crate::util::{rect_of, wide};
use diving_core::geometry::{Point, Rect};
use diving_core::platform::Activity;
use diving_core::safety::SafetyState;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    COLORREF, ERROR_CLASS_ALREADY_EXISTS, GetLastError, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT,
    POINT, RECT, WAIT_ABANDONED_0, WAIT_FAILED, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, COLOR_HIGHLIGHT, CreateFontW, DEFAULT_CHARSET,
    DKGRAY_BRUSH, DeleteObject, FW_NORMAL, GetMonitorInfoW, GetStockObject, HBRUSH, HDC, HFONT,
    HGDIOBJ, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
    MonitorFromPoint, MonitorFromRect, OUT_DEFAULT_PRECIS, SetBkColor, SetTextColor,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemServices::{
    SS_CENTERIMAGE, SS_ENDELLIPSIS, SS_LEFTNOWORDWRAP, SS_NOPREFIX,
};
use windows::Win32::System::Threading::INFINITE;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    BN_CLICKED, BS_PUSHBUTTON, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    FindWindowExW, GetDlgItem, GetMessageW, GetWindowRect, HMENU, HWND_MESSAGE, HWND_TOPMOST,
    IDC_ARROW, IsWindowVisible, KillTimer, LWA_ALPHA, LoadCursorW, MSG, MWMO_INPUTAVAILABLE,
    MoveWindow, MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, PostMessageW,
    PostQuitMessage, QS_ALLINPUT, QS_POINTER, QS_TOUCH, QUEUE_STATUS_FLAGS, RegisterClassExW,
    RegisterWindowMessageW, SMTO_ABORTIFHUNG, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SendMessageTimeoutW, SendMessageW, SetLayeredWindowAttributes, SetTimer,
    SetWindowDisplayAffinity, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage,
    WDA_EXCLUDEFROMCAPTURE, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_COMMAND,
    WM_CTLCOLORSTATIC, WM_QUIT, WM_SETFONT, WM_TIMER, WNDCLASSEXW, WNDPROC, WS_CHILD,
    WS_CLIPCHILDREN, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

/// Window classes. Every class Diving registers starts with `Diving.`.
const CONTROL_CLASS: PCWSTR = w!("Diving.Ui");
pub const PILL_CLASS: &str = "Diving.Pill";
pub const OUTLINE_CLASS: &str = "Diving.Outline";

/// Posted or sent to the control window: commands are waiting.
const WM_WAKE: u32 = WM_APP + 1;
/// The name of the message that asks a pill, in any Diving process of the
/// session, to move away from a point (x in wParam, y in lParam).
const AVOID_MESSAGE: PCWSTR = w!("Diving.Pill.Avoid.v1");
/// How long a click waits for one pill to move.
const AVOID_TIMEOUT_MS: u32 = 300;
const STOP_ID: usize = 1;
const LABEL_ID: usize = 2;
const HIDE_TIMER: usize = 1;
/// The pill stays this long after the last action, so the user can still
/// reach its Stop button between an agent's actions.
const LINGER: Duration = Duration::from_millis(2500);
/// After its Stop button is clicked, the pill says so, and offers to
/// resume, for this long.
const STOPPED_LINGER: Duration = Duration::from_secs(8);
/// What the pill says once its Stop button has stopped the agents.
pub const STOPPED_TEXT: &str = "Stopped: agents can't act until you resume them.";
/// The pill's button, before and after it stopped the agents.
pub const STOP_TEXT: &str = "Stop";
pub const RESUME_TEXT: &str = "Resume…";
/// How long a caller waits for the UI thread to apply a command.
const SEND_TIMEOUT_MS: u32 = 500;
/// The pill moves away from points closer than this to it.
const AVOID_MARGIN: i32 = 4;

const PILL_BACKGROUND: COLORREF = COLORREF(0x0040_4040); // DKGRAY_BRUSH
const PILL_TEXT: COLORREF = COLORREF(0x00ff_ffff);

/// What to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// The pill with its Stop button (`ui.show_overlay`).
    pub pill: bool,
    /// The outline around targets (`ui.show_overlay` and a nonzero
    /// `ui.highlight_ms`).
    pub outline: bool,
    /// The notification-area icon (`ui.tray_icon`, and only for the
    /// `diving` program, which knows where its logs and settings are).
    pub tray: Option<TrayInfo>,
}

enum Command {
    Show(Activity),
}

/// What other threads read without asking the UI thread.
struct Shared {
    /// The pill's place while it shows.
    pill: Mutex<Option<Rect>>,
    /// Windows applied the capture exclusion to every window.
    excluded: AtomicBool,
    /// The hidden window of the tray icon (0: none).
    tray_window: AtomicIsize,
    /// Set when the UI closes: a resume question still open goes away.
    closing: Arc<AtomicBool>,
    /// The thread asking whether to resume, if one was started.
    resuming: Mutex<Option<JoinHandle<()>>>,
}

/// The running UI thread; dropping it closes its windows and ends it.
pub struct Ui {
    /// The message-only control window (an HWND is not `Send`).
    control: isize,
    commands: mpsc::Sender<Command>,
    shared: Arc<Shared>,
    join: Option<JoinHandle<()>>,
}

impl Ui {
    /// Start the thread and create its windows (all hidden).
    pub fn start(safety: Arc<SafetyState>, settings: Settings) -> Result<Ui, String> {
        let (commands, inbox) = mpsc::channel();
        let shared = Arc::new(Shared {
            pill: Mutex::new(None),
            excluded: AtomicBool::new(false),
            tray_window: AtomicIsize::new(0),
            closing: Arc::new(AtomicBool::new(false)),
            resuming: Mutex::new(None),
        });
        let (ready, started) = mpsc::channel();
        let thread_shared = shared.clone();
        let join = std::thread::Builder::new()
            .name("diving-ui".into())
            .spawn(move || ui_thread(safety, settings, inbox, thread_shared, ready))
            .map_err(|e| format!("could not start the UI thread: {e}"))?;
        match started.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(control)) => Ok(Ui {
                control,
                commands,
                shared,
                join: Some(join),
            }),
            Ok(Err(e)) => {
                let _ = join.join();
                Err(e)
            }
            Err(_) => Err("the UI thread did not start in time".into()),
        }
    }

    fn hwnd(&self) -> HWND {
        HWND(self.control as *mut c_void)
    }

    /// The thread still runs its message loop.
    pub fn is_running(&self) -> bool {
        self.join.as_ref().is_some_and(|j| !j.is_finished())
    }

    /// Show an action (the pill, and the outline around its target), or
    /// that the agent is idle. Returns once the UI thread has applied it,
    /// or after half a second if that thread is busy.
    pub fn show(&self, activity: &Activity) {
        self.send(Command::Show(activity.clone()));
    }

    /// Where the pill shows, if it does.
    pub fn pill(&self) -> Option<Rect> {
        *self.shared.pill.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether Windows left every window here out of screen captures.
    pub fn excluded_from_capture(&self) -> bool {
        self.shared.excluded.load(Ordering::SeqCst)
    }

    /// The hidden window that owns the tray icon (its text says whether
    /// this process shows the icon: see [`tray::SHOWING`]).
    pub fn tray_window(&self) -> Option<isize> {
        Some(self.shared.tray_window.load(Ordering::SeqCst)).filter(|&h| h != 0)
    }

    fn send(&self, command: Command) {
        if self.commands.send(command).is_err() {
            return; // the thread has ended
        }
        // SAFETY: a message to our own window, whose procedure only applies
        // the queued commands; the timeout bounds the wait.
        let answered = unsafe {
            SendMessageTimeoutW(
                self.hwnd(),
                WM_WAKE,
                WPARAM(0),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                SEND_TIMEOUT_MS,
                None,
            )
        };
        if answered.0 == 0 {
            // Busy or hung: the command waits in the queue for the next wake.
            // SAFETY: posting to our own window.
            unsafe {
                let _ = PostMessageW(Some(self.hwnd()), WM_WAKE, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// Close the windows and end the thread. Returns whether it ended within
    /// two seconds (a stuck thread is left behind rather than waited for).
    pub fn close(mut self) -> bool {
        self.shut_down()
    }

    fn shut_down(&mut self) -> bool {
        let Some(join) = self.join.take() else {
            return true;
        };
        self.shared.closing.store(true, Ordering::SeqCst);
        // SAFETY: asks our own control window to end the message loop.
        unsafe {
            let _ = PostMessageW(Some(self.hwnd()), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while !join.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        // A resume question sees `closing` within a fraction of a second.
        let resuming = self
            .shared
            .resuming
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let asked = resuming.is_none_or(|r| {
            while !r.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            r.is_finished() && r.join().is_ok()
        });
        if join.is_finished() {
            let _ = join.join();
            asked
        } else {
            false
        }
    }
}

impl Drop for Ui {
    fn drop(&mut self) {
        self.shut_down();
    }
}

/// The session-wide number of the "move away" message (0 if Windows
/// refused to register it).
fn avoid_message() -> u32 {
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    // SAFETY: registers a constant, NUL-terminated name.
    *MESSAGE.get_or_init(|| unsafe { RegisterWindowMessageW(AVOID_MESSAGE) })
}

/// Before a hit test or pointer input at `p`: ask every Diving pill on the
/// desktop that is in the way, this process's or another's, to move, and
/// wait (briefly) until it has. Otherwise a pill would hide the target
/// from the policy (which refuses Diving's own windows) or catch the click.
/// Cheap when no pill shows.
pub fn clear_pills(p: Point) {
    let message = avoid_message();
    if message == 0 {
        return;
    }
    let class = wide(PILL_CLASS);
    let mut after: Option<HWND> = None;
    // One pill per Diving process; the bound only guards against a loop.
    for _ in 0..64 {
        // SAFETY: plain queries and a bounded message to a pill window.
        unsafe {
            let Ok(h) = FindWindowExW(None, after, PCWSTR(class.as_ptr()), PCWSTR::null()) else {
                break;
            };
            after = Some(h);
            if !IsWindowVisible(h).as_bool() {
                continue;
            }
            let mut rc = RECT::default();
            if GetWindowRect(h, &mut rc).is_err()
                || !overlay::in_the_way(rect_of(&rc), p, AVOID_MARGIN)
            {
                continue;
            }
            let _ = SendMessageTimeoutW(
                h,
                message,
                WPARAM(p.x as u32 as usize),
                LPARAM(p.y as isize),
                SMTO_ABORTIFHUNG,
                AVOID_TIMEOUT_MS,
                None,
            );
        }
    }
}

// ------------------------------------------------------------ the thread

/// The UI thread's windows and settings.
struct State {
    commands: mpsc::Receiver<Command>,
    settings: Settings,
    control: HWND,
    pill: HWND,
    label: HWND,
    stop: HWND,
    bars: [HWND; 4],
    /// The pill's font and the DPI it was made for.
    font: Option<(HFONT, u32)>,
    /// The size the pill's children were laid out for.
    laid_out: (i32, i32),
}

/// What the window procedures need; kept apart from [`State`] so they can
/// run while a command holds it (Windows calls them re-entrantly).
pub(crate) struct Ambient {
    pub(crate) safety: Arc<SafetyState>,
    shared: Arc<Shared>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    static AMBIENT: RefCell<Option<Ambient>> = const { RefCell::new(None) };
    /// The pill's button reads "Resume…": it stopped the agents.
    static PILL_RESUMES: Cell<bool> = const { Cell::new(false) };
}

impl Ambient {
    /// Ask whether agents may act again (the tray's Resume item, the pill's
    /// Resume button), on a thread of its own: this one must not wait. A
    /// question already open comes to the front instead.
    pub(crate) fn ask_to_resume(&self) {
        let mut slot = self
            .shared
            .resuming
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|t| !t.is_finished()) {
            resume::bring_to_front();
            return;
        }
        if let Some(done) = slot.take() {
            let _ = done.join();
        }
        *slot = resume::ask_in_background(self.safety.clone(), self.shared.closing.clone());
    }
}

/// Run `f` with the thread's [`Ambient`], unless it is not set (or, in a
/// re-entrant call, being set).
pub(crate) fn with_ambient<R>(f: impl FnOnce(&Ambient) -> R) -> Option<R> {
    AMBIENT.with(|a| {
        let a = a.try_borrow().ok()?;
        a.as_ref().map(f)
    })
}

fn ui_thread(
    safety: Arc<SafetyState>,
    settings: Settings,
    commands: mpsc::Receiver<Command>,
    shared: Arc<Shared>,
    ready: mpsc::Sender<Result<isize, String>>,
) {
    // A thread with windows is a single-threaded COM apartment; the shell
    // (opening a folder or file from the tray menu) expects one.
    // SAFETY: paired with CoUninitialize at the end of this thread.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    // SAFETY: every window is created, used and destroyed on this thread.
    let windows = unsafe { create_windows() };
    let w = match windows {
        Ok(w) => w,
        Err(e) => {
            let _ = ready.send(Err(e));
            if com.is_ok() {
                // SAFETY: pairs the successful CoInitializeEx above.
                unsafe { CoUninitialize() };
            }
            return;
        }
    };
    shared.excluded.store(w.excluded, Ordering::SeqCst);
    // No tray is no reason to stop: the pill and the stop keys still work.
    if let Some(info) = settings.tray.clone()
        && let Ok(h) = tray::create(info)
    {
        shared.tray_window.store(h.0 as isize, Ordering::SeqCst);
    }
    AMBIENT.with(|a| {
        *a.borrow_mut() = Some(Ambient {
            safety,
            shared: shared.clone(),
        })
    });
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            commands,
            settings,
            control: w.control,
            pill: w.pill,
            label: w.label,
            stop: w.stop,
            bars: w.bars,
            font: None,
            laid_out: (0, 0),
        })
    });
    let _ = ready.send(Ok(w.control.0 as isize));

    // SAFETY: this thread's message loop.
    unsafe { message_loop() };

    // Hand the tray icon on first, so another process shows it at once.
    tray::destroy();
    shared.tray_window.store(0, Ordering::SeqCst);
    let state = STATE.with(|s| s.borrow_mut().take());
    AMBIENT.with(|a| a.borrow_mut().take());
    *shared.pill.lock().unwrap_or_else(|e| e.into_inner()) = None;
    if let Some(st) = state {
        // SAFETY: our own windows and font, destroyed once, on their thread.
        unsafe {
            for h in st.bars.into_iter().chain([st.pill, st.control]) {
                let _ = DestroyWindow(h);
            }
            if let Some((font, _)) = st.font {
                let _ = DeleteObject(HGDIOBJ(font.0));
            }
        }
    }
    if com.is_ok() {
        // SAFETY: pairs the successful CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
}

/// Dispatch messages until `WM_QUIT`. While another process shows the
/// tray icon, also wait for its mutex: whichever comes first.
///
/// SAFETY: call on the UI thread, once.
unsafe fn message_loop() {
    let mut msg = MSG::default();
    // SAFETY: the standard Win32 message loop, with valid pointers.
    unsafe {
        loop {
            let wait: Option<HANDLE> = tray::waiting_on();
            let handles = wait.map(|h| [h]);
            let r = MsgWaitForMultipleObjectsEx(
                handles.as_ref().map(|h| &h[..]),
                INFINITE,
                // QS_ALLINPUT as the SDK defines it leaves out touch and
                // pen: a tap on the pill's Stop must wake the loop too.
                QUEUE_STATUS_FLAGS(QS_ALLINPUT.0 | QS_TOUCH | QS_POINTER),
                MWMO_INPUTAVAILABLE,
            );
            if wait.is_some() {
                // Index 0 is the mutex; 1 means messages.
                if r == WAIT_OBJECT_0 || r == WAIT_ABANDONED_0 {
                    tray::acquired();
                } else if r == WAIT_FAILED {
                    tray::give_up();
                }
            } else if r == WAIT_FAILED {
                // Not expected; block on the queue instead of spinning.
                if GetMessageW(&mut msg, None, 0, 0).0 <= 0 {
                    return;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
                continue;
            }
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

struct Windows {
    control: HWND,
    pill: HWND,
    label: HWND,
    stop: HWND,
    bars: [HWND; 4],
    excluded: bool,
}

/// Register the classes (once per process) and create the hidden windows.
///
/// SAFETY: call on the UI thread, which owns the windows from then on.
unsafe fn create_windows() -> Result<Windows, String> {
    // SAFETY: plain Win32 calls; every handle created here is owned by
    // this thread and destroyed by `ui_thread` (or on failure below).
    unsafe {
        let inst = GetModuleHandleW(None)
            .map(|m| HINSTANCE(m.0))
            .map_err(|e| format!("GetModuleHandleW: {e}"))?;
        let pill_class = wide(PILL_CLASS);
        let outline_class = wide(OUTLINE_CLASS);
        let stop_text = wide(STOP_TEXT);
        // Stock and system brushes are never freed, so a class registered
        // once outlives every UI thread safely.
        let gray = HBRUSH(GetStockObject(DKGRAY_BRUSH).0);
        let accent = HBRUSH((COLOR_HIGHLIGHT.0 + 1) as isize as *mut c_void);
        register_class(inst, CONTROL_CLASS, Some(control_proc), HBRUSH::default())?;
        register_class(inst, PCWSTR(pill_class.as_ptr()), Some(pill_proc), gray)?;
        register_class(
            inst,
            PCWSTR(outline_class.as_ptr()),
            Some(default_proc),
            accent,
        )?;

        let control = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CONTROL_CLASS,
            PCWSTR::null(),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(inst),
            None,
        )
        .map_err(|e| format!("the UI control window: {e}"))?;
        let mut made = vec![control];
        let result = (|| {
            let overlay_ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
            let pill = CreateWindowExW(
                overlay_ex,
                PCWSTR(pill_class.as_ptr()),
                PCWSTR::null(),
                WS_POPUP | WS_CLIPCHILDREN,
                0,
                0,
                PILL_WIDTH,
                PILL_HEIGHT,
                None,
                None,
                Some(inst),
                None,
            )
            .map_err(|e| format!("the activity pill: {e}"))?;
            made.push(pill);
            let label = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                PCWSTR::null(),
                WS_CHILD
                    | WS_VISIBLE
                    | WINDOW_STYLE(
                        SS_LEFTNOWORDWRAP.0 | SS_NOPREFIX.0 | SS_ENDELLIPSIS.0 | SS_CENTERIMAGE.0,
                    ),
                0,
                0,
                0,
                0,
                Some(pill),
                Some(HMENU(LABEL_ID as *mut c_void)),
                Some(inst),
                None,
            )
            .map_err(|e| format!("the activity pill's text: {e}"))?;
            let stop = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("BUTTON"),
                PCWSTR(stop_text.as_ptr()),
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_PUSHBUTTON as u32),
                0,
                0,
                0,
                0,
                Some(pill),
                Some(HMENU(STOP_ID as *mut c_void)),
                Some(inst),
                None,
            )
            .map_err(|e| format!("the activity pill's Stop button: {e}"))?;
            let round = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                pill,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&round as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
                size_of_val(&round) as u32,
            );
            let mut excluded = SetWindowDisplayAffinity(pill, WDA_EXCLUDEFROMCAPTURE).is_ok();
            let mut bars = [HWND::default(); 4];
            for bar in &mut bars {
                // Layered and transparent: clicks and hit tests go through.
                *bar = CreateWindowExW(
                    overlay_ex | WS_EX_LAYERED | WS_EX_TRANSPARENT,
                    PCWSTR(outline_class.as_ptr()),
                    PCWSTR::null(),
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    None,
                    None,
                    Some(inst),
                    None,
                )
                .map_err(|e| format!("the target outline: {e}"))?;
                made.push(*bar);
                let _ = SetLayeredWindowAttributes(*bar, COLORREF(0), 255, LWA_ALPHA);
                excluded &= SetWindowDisplayAffinity(*bar, WDA_EXCLUDEFROMCAPTURE).is_ok();
            }
            Ok(Windows {
                control,
                pill,
                label,
                stop,
                bars,
                excluded,
            })
        })();
        if result.is_err() {
            for h in made.into_iter().rev() {
                let _ = DestroyWindow(h);
            }
        }
        result
    }
}

/// Register a window class; one already registered (by an earlier UI
/// thread) is fine.
///
/// SAFETY: `name` must point to a NUL-terminated string alive for the call.
pub(crate) unsafe fn register_class(
    inst: HINSTANCE,
    name: PCWSTR,
    proc: WNDPROC,
    background: HBRUSH,
) -> Result<(), String> {
    // SAFETY: the class description only refers to static procedures and to
    // brushes the system never frees.
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: proc,
            hInstance: inst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: background,
            lpszClassName: name,
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(format!(
                "could not register a window class: {}",
                windows::core::Error::from_thread()
            ));
        }
    }
    Ok(())
}

// ------------------------------------------------------ window procedures

unsafe extern "system" fn default_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: default handling, with the arguments we were given.
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

unsafe extern "system" fn control_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_WAKE => {
            STATE.with(|s| {
                if let Ok(mut s) = s.try_borrow_mut()
                    && let Some(st) = s.as_mut()
                {
                    while let Ok(command) = st.commands.try_recv() {
                        st.apply(command);
                    }
                }
            });
            LRESULT(0)
        }
        WM_CLOSE => {
            // SAFETY: ends this thread's message loop; `ui_thread` cleans up.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        // SAFETY: default handling, with the arguments we were given.
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

unsafe extern "system" fn pill_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND
            if wp.0 & 0xffff == STOP_ID
                && (wp.0 >> 16) as u32 == BN_CLICKED
                && PILL_RESUMES.get() =>
        {
            // The question takes over: it alone can resume, and only by the
            // user's own press. Any program may open it, as with the tray.
            hide_pill(hwnd);
            with_ambient(|a| a.ask_to_resume());
            LRESULT(0)
        }
        WM_COMMAND if wp.0 & 0xffff == STOP_ID && (wp.0 >> 16) as u32 == BN_CLICKED => {
            with_ambient(|a| a.safety.stop("the Stop button on Diving's activity bar"));
            // Say that it worked, and offer the way back for a while; the
            // next action (after a resume) puts the Stop button back.
            PILL_RESUMES.set(true);
            let text = wide(STOPPED_TEXT);
            let button = wide(RESUME_TEXT);
            // SAFETY: our own window, its children and its timer.
            unsafe {
                if let Ok(label) = GetDlgItem(Some(hwnd), LABEL_ID as i32) {
                    let _ = SetWindowTextW(label, PCWSTR(text.as_ptr()));
                }
                if let Ok(stop) = GetDlgItem(Some(hwnd), STOP_ID as i32) {
                    let _ = SetWindowTextW(stop, PCWSTR(button.as_ptr()));
                }
                SetTimer(
                    Some(hwnd),
                    HIDE_TIMER,
                    STOPPED_LINGER.as_millis() as u32,
                    None,
                );
            }
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC => {
            let hdc = HDC(wp.0 as *mut c_void);
            // SAFETY: the device context Windows lent us for this message.
            unsafe {
                SetTextColor(hdc, PILL_TEXT);
                SetBkColor(hdc, PILL_BACKGROUND);
                LRESULT(GetStockObject(DKGRAY_BRUSH).0 as isize)
            }
        }
        m if m != 0 && m == avoid_message() => {
            let p = Point::new(wp.0 as u32 as i32, lp.0 as i32);
            STATE.with(|s| {
                if let Ok(mut s) = s.try_borrow_mut()
                    && let Some(st) = s.as_mut()
                {
                    st.avoid(p);
                }
            });
            LRESULT(1)
        }
        WM_TIMER if wp.0 == HIDE_TIMER => {
            hide_pill(hwnd);
            LRESULT(0)
        }
        // SAFETY: default handling, with the arguments we were given.
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

fn hide_pill(pill: HWND) {
    // SAFETY: our own window and timer.
    unsafe {
        let _ = KillTimer(Some(pill), HIDE_TIMER);
        let _ = ShowWindow(pill, SW_HIDE);
    }
    with_ambient(|a| *a.shared.pill.lock().unwrap_or_else(|e| e.into_inner()) = None);
}

// ------------------------------------------------------------- commands

impl State {
    fn apply(&mut self, command: Command) {
        match command {
            Command::Show(Activity::Acting {
                client,
                action,
                target,
            }) => {
                if self.settings.pill {
                    let text = wide(&overlay::pill_text(&client, &action));
                    let button = wide(STOP_TEXT);
                    PILL_RESUMES.set(false);
                    // SAFETY: our own child controls; the text outlives the call.
                    unsafe {
                        let _ = SetWindowTextW(self.label, PCWSTR(text.as_ptr()));
                        let _ = SetWindowTextW(self.stop, PCWSTR(button.as_ptr()));
                        let _ = EnableWindow(self.stop, true);
                        let _ = KillTimer(Some(self.pill), HIDE_TIMER);
                    }
                    self.place_pill(target);
                }
                match target {
                    Some(t) if self.settings.outline => self.show_outline(t),
                    _ => self.hide_outline(),
                }
            }
            Command::Show(Activity::Idle) => {
                self.hide_outline();
                // After its Stop, the pill keeps offering "Resume…" for its
                // own, longer while: the action that the stop cut short ends
                // with this Idle, and must not cut that short too.
                if self.current_pill().is_some() && !PILL_RESUMES.get() {
                    // SAFETY: a timer on our own window.
                    unsafe {
                        SetTimer(Some(self.pill), HIDE_TIMER, LINGER.as_millis() as u32, None);
                    }
                }
            }
        }
    }

    /// Move the pill if it is in the way of a click at `p`.
    fn avoid(&mut self, p: Point) {
        if self
            .current_pill()
            .is_some_and(|r| overlay::in_the_way(r, p, AVOID_MARGIN))
        {
            self.place_pill(Some(Rect::new(p.x, p.y, 1, 1)));
        }
    }

    fn current_pill(&self) -> Option<Rect> {
        with_ambient(|a| *a.shared.pill.lock().unwrap_or_else(|e| e.into_inner())).flatten()
    }

    /// Show the pill at the top centre of the primary work area, or at the
    /// bottom when the top would cover `avoid`.
    fn place_pill(&mut self, avoid: Option<Rect>) {
        let (work, dpi) = primary_work_area();
        self.ensure_font(dpi);
        let r = overlay::pill_rect(
            work,
            scale(PILL_WIDTH, dpi),
            scale(PILL_HEIGHT, dpi),
            scale(PILL_MARGIN, dpi),
            avoid,
        );
        // Publish first: a click arriving while the pill moves is checked
        // against where it is going.
        with_ambient(|a| *a.shared.pill.lock().unwrap_or_else(|e| e.into_inner()) = Some(r));
        // SAFETY: our own windows.
        unsafe {
            let _ = SetWindowPos(
                self.pill,
                Some(HWND_TOPMOST),
                r.x,
                r.y,
                r.w,
                r.h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        if self.laid_out != (r.w, r.h) {
            self.laid_out = (r.w, r.h);
            let pad = scale(6, dpi);
            let stop_w = scale(BUTTON_WIDTH, dpi);
            // SAFETY: our own child controls.
            unsafe {
                let _ = MoveWindow(
                    self.label,
                    pad * 2,
                    0,
                    (r.w - stop_w - pad * 4).max(1),
                    r.h,
                    true,
                );
                let _ = MoveWindow(
                    self.stop,
                    r.w - stop_w - pad,
                    pad / 2,
                    stop_w,
                    (r.h - pad).max(1),
                    true,
                );
            }
        }
    }

    /// The pill's font for `dpi`, made again only when the DPI changes.
    fn ensure_font(&mut self, dpi: u32) {
        if self.font.is_some_and(|(_, d)| d == dpi) {
            return;
        }
        // SAFETY: creates a font, hands it to our own controls, and frees
        // the one it replaces after they stop using it.
        unsafe {
            let font = CreateFontW(
                -scale(13, dpi),
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                w!("Segoe UI"),
            );
            if font.is_invalid() {
                return;
            }
            for h in [self.label, self.stop] {
                SendMessageW(
                    h,
                    WM_SETFONT,
                    Some(WPARAM(font.0 as usize)),
                    Some(LPARAM(1)),
                );
            }
            if let Some((old, _)) = self.font.replace((font, dpi)) {
                let _ = DeleteObject(HGDIOBJ(old.0));
            }
        }
    }

    fn show_outline(&self, target: Rect) {
        let dpi = dpi_near(target);
        let bars = overlay::outline_bars(
            target,
            scale(OUTLINE_THICKNESS, dpi),
            scale(OUTLINE_GAP, dpi),
        );
        for (h, r) in self.bars.iter().zip(bars) {
            // SAFETY: our own windows.
            unsafe {
                let _ = SetWindowPos(
                    *h,
                    Some(HWND_TOPMOST),
                    r.x,
                    r.y,
                    r.w,
                    r.h,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }
    }

    fn hide_outline(&self) {
        for h in self.bars {
            // SAFETY: our own windows.
            unsafe {
                let _ = ShowWindow(h, SW_HIDE);
            }
        }
    }
}

/// The primary monitor's work area (without the taskbar) and its DPI.
fn primary_work_area() -> (Rect, u32) {
    work_area_near(None)
}

/// The work area and DPI of the monitor that shows most of `r`, or of the
/// primary monitor.
pub(crate) fn work_area_near(r: Option<Rect>) -> (Rect, u32) {
    // SAFETY: plain queries with valid out pointers.
    unsafe {
        let mon = match r {
            Some(r) => MonitorFromRect(
                &RECT {
                    left: r.x,
                    top: r.y,
                    right: r.right(),
                    bottom: r.bottom(),
                },
                MONITOR_DEFAULTTONEAREST,
            ),
            None => MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY),
        };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let work = if GetMonitorInfoW(mon, &mut info).as_bool() {
            rect_of(&info.rcWork)
        } else {
            Rect::new(0, 0, 1024, 768)
        };
        (work, monitor_dpi(mon))
    }
}

/// The primary monitor's DPI.
pub(crate) fn primary_dpi() -> u32 {
    primary_work_area().1
}

/// The DPI of the monitor that shows most of `r`.
fn dpi_near(r: Rect) -> u32 {
    let rc = RECT {
        left: r.x,
        top: r.y,
        right: r.right(),
        bottom: r.bottom(),
    };
    // SAFETY: a plain query with a valid rectangle.
    monitor_dpi(unsafe { MonitorFromRect(&rc, MONITOR_DEFAULTTONEAREST) })
}

fn monitor_dpi(mon: HMONITOR) -> u32 {
    let (mut x, mut y) = (96u32, 96u32);
    // SAFETY: a plain query with valid out pointers.
    let _ = unsafe { GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut x, &mut y) };
    x
}
