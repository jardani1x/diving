//! Top-level windows: listing (front to back), hit testing, and the window
//! actions (focus, minimize, maximize, restore, close, move).

use crate::process;
use crate::util::{from_wide, rect_of, to_hwnd, to_point, win_error, window_id};
use diving_core::error::{ToolError, ToolResult};
use diving_core::geometry::{Point, Rect};
use diving_core::platform::{WindowAction, WindowId, WindowInfo};
use diving_core::policy::{DIVING_PROGRAMS, WINDOW_CLASS_PREFIX};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GA_ROOT, GWL_EXSTYLE, GetAncestor, GetClassNameW,
    GetForegroundWindow, GetWindowDisplayAffinity, GetWindowLongW, GetWindowRect, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, IsZoomed, PostMessageW,
    SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOZORDER,
    SetForegroundWindow, SetWindowPos, ShowWindowAsync, SwitchToThisWindow, WDA_EXCLUDEFROMCAPTURE,
    WM_CLOSE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WindowFromPoint,
};
use windows::core::BOOL;

unsafe extern "system" fn collect(h: HWND, data: LPARAM) -> BOOL {
    // SAFETY: data is the &mut Vec<HWND> passed by `all_windows`, alive for
    // the duration of EnumWindows.
    let v = unsafe { &mut *(data.0 as *mut Vec<HWND>) };
    v.push(h);
    BOOL(1)
}

/// Every top-level window handle, in Z order (topmost first).
fn all_windows() -> Vec<HWND> {
    let mut v: Vec<HWND> = Vec::with_capacity(256);
    // SAFETY: the callback only pushes into `v`, which outlives the call.
    let _ = unsafe { EnumWindows(Some(collect), LPARAM(&mut v as *mut Vec<HWND> as isize)) };
    v
}

pub fn title(h: HWND) -> String {
    let mut buf = [0u16; 512];
    // SAFETY: valid output slice; for other processes' windows this reads the
    // caption the system stores, without sending a message.
    let n = unsafe { GetWindowTextW(h, &mut buf) };
    from_wide(&buf[..n.max(0) as usize])
}

pub fn class_name(h: HWND) -> String {
    let mut buf = [0u16; 256];
    // SAFETY: valid output slice.
    let n = unsafe { GetClassNameW(h, &mut buf) };
    from_wide(&buf[..n.max(0) as usize])
}

pub fn pid_of(h: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: valid out pointer.
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    pid
}

/// Whether `h` is a window of Diving itself: of this process, of another
/// Diving program, or of a `Diving.` window class (the same test as
/// `Policy::is_diving`, for the places that have a window, not its facts).
pub fn is_diving(h: HWND, own_pid: u32) -> bool {
    let pid = pid_of(h);
    (pid != 0 && pid == own_pid)
        || class_name(h).starts_with(WINDOW_CLASS_PREFIX)
        || process::image_name(pid)
            .is_some_and(|n| DIVING_PROGRAMS.iter().any(|p| n.eq_ignore_ascii_case(p)))
}

fn cloaked(h: HWND) -> bool {
    let mut v = 0u32;
    // SAFETY: the attribute is a DWORD; the buffer is exactly that size.
    unsafe {
        DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&mut v as *mut u32).cast(), 4).is_ok() && v != 0
    }
}

/// The window asked to be left out of screen captures (Windows 10 2004+).
fn uncaptured(h: HWND) -> bool {
    let mut affinity = 0u32;
    // SAFETY: valid out pointer; answers for any process's window.
    unsafe { GetWindowDisplayAffinity(h, &mut affinity) }.is_ok()
        && affinity == WDA_EXCLUDEFROMCAPTURE.0
}

fn window_rect(h: HWND) -> Option<Rect> {
    let mut r = RECT::default();
    // SAFETY: valid out pointer.
    unsafe { GetWindowRect(h, &mut r) }.ok()?;
    Some(rect_of(&r))
}

/// The visible frame (without the invisible resize borders of Windows 10+).
pub fn frame_rect(h: HWND) -> Option<Rect> {
    let mut r = RECT::default();
    // SAFETY: the attribute is a RECT; the buffer is exactly that size.
    let ok = unsafe {
        DwmGetWindowAttribute(
            h,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut r as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        )
    };
    match ok {
        Ok(()) => Some(rect_of(&r)),
        Err(_) => window_rect(h),
    }
}

pub fn root(h: HWND) -> HWND {
    if h.is_invalid() {
        return h;
    }
    // SAFETY: plain query; returns null for a stale handle.
    let r = unsafe { GetAncestor(h, GA_ROOT) };
    if r.is_invalid() { h } else { r }
}

pub fn foreground() -> HWND {
    // SAFETY: plain query.
    root(unsafe { GetForegroundWindow() })
}

pub fn exists(id: WindowId) -> bool {
    // SAFETY: plain query on a possibly stale handle.
    unsafe { IsWindow(Some(to_hwnd(id))) }.as_bool()
}

/// Visible top-level windows, topmost first. Skips cloaked windows (other
/// virtual desktops, suspended Store apps). Untitled tool windows (tooltips,
/// drop-down lists, overlays) are marked as popups, except menus (class
/// `#32768`), which agents use like windows.
pub fn list(own_pid: u32, own_il: u32) -> ToolResult<Vec<WindowInfo>> {
    let fg = foreground();
    let mut procs: HashMap<u32, (String, bool)> = HashMap::new();
    let mut out = Vec::new();
    for h in all_windows() {
        // SAFETY: plain queries; stale handles answer false/0.
        let (visible, ex, minimized, maximized) = unsafe {
            (
                IsWindowVisible(h).as_bool(),
                GetWindowLongW(h, GWL_EXSTYLE) as u32,
                IsIconic(h).as_bool(),
                IsZoomed(h).as_bool(),
            )
        };
        if !visible || cloaked(h) {
            continue;
        }
        let Some(rect) = frame_rect(h) else { continue };
        if rect.is_empty() {
            continue;
        }
        let title = title(h);
        let class_name = class_name(h);
        let popup = title.is_empty() && ex & WS_EX_TOOLWINDOW.0 != 0 && class_name != "#32768";
        let pid = pid_of(h);
        let (process, elevated) = procs
            .entry(pid)
            .or_insert_with(|| {
                (
                    process::image_name(pid).unwrap_or_default(),
                    process::is_higher(pid, own_il, own_pid),
                )
            })
            .clone();
        out.push(WindowInfo {
            id: window_id(h),
            title,
            class_name,
            pid,
            process,
            rect,
            minimized,
            maximized,
            foreground: h == fg,
            topmost: ex & WS_EX_TOPMOST.0 != 0,
            elevated,
            popup,
            uncaptured: uncaptured(h),
        });
    }
    Ok(out)
}

/// The top-level window at a screen point.
pub fn at(p: Point) -> Option<WindowId> {
    // SAFETY: plain query.
    let h = unsafe { WindowFromPoint(to_point(p)) };
    if h.is_invalid() {
        return None;
    }
    Some(window_id(root(h)))
}

fn wait_foreground(h: HWND, within: Duration) -> bool {
    let start = Instant::now();
    loop {
        if foreground() == h {
            return true;
        }
        if start.elapsed() >= within {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Bring a window to the front and give it the keyboard focus. Windows
/// limits which processes may do this; each step below is a documented
/// way of asking, tried in turn, and the result is checked.
fn focus(h: HWND) -> ToolResult<()> {
    // SAFETY: plain window calls on a handle checked to exist by the caller.
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindowAsync(h, SW_RESTORE);
            let _ = wait_foreground(h, Duration::from_millis(300));
        }
        if foreground() == h {
            return Ok(());
        }
        let _ = SetForegroundWindow(h);
        if wait_foreground(h, Duration::from_millis(250)) {
            return Ok(());
        }
        // Share input state with the current foreground thread for a moment,
        // which lifts the foreground lock for this request.
        let fg = GetForegroundWindow();
        let fg_thread = GetWindowThreadProcessId(fg, None);
        let me = GetCurrentThreadId();
        if fg_thread != 0 && fg_thread != me && AttachThreadInput(me, fg_thread, true).as_bool() {
            let _ = BringWindowToTop(h);
            let _ = SetForegroundWindow(h);
            let _ = AttachThreadInput(me, fg_thread, false);
            if wait_foreground(h, Duration::from_millis(250)) {
                return Ok(());
            }
        }
        // What Alt+Tab uses.
        SwitchToThisWindow(h, true);
        if wait_foreground(h, Duration::from_millis(400)) {
            return Ok(());
        }
    }
    let name = title(h);
    Err(ToolError::platform(format!(
        "Windows did not let Diving bring \"{name}\" to the front."
    ))
    .with_recovery("Click the window, or its taskbar button, to bring it to the front."))
}

/// Move and resize so that the visible frame lands on `r`.
fn move_to(h: HWND, r: Rect) -> ToolResult<()> {
    if r.w < 1 || r.h < 1 {
        return Err(ToolError::invalid(
            "A window needs a width and height of at least 1.",
        ));
    }
    // SAFETY: plain window calls.
    unsafe {
        if IsZoomed(h).as_bool() || IsIconic(h).as_bool() {
            let _ = ShowWindowAsync(h, SW_RESTORE);
            std::thread::sleep(Duration::from_millis(150));
        }
    }
    let (Some(win), Some(frame)) = (window_rect(h), frame_rect(h)) else {
        return Err(ToolError::not_found("The window no longer exists."));
    };
    // The invisible resize borders around the visible frame.
    let left = frame.x - win.x;
    let top = frame.y - win.y;
    let right = win.right() - frame.right();
    let bottom = win.bottom() - frame.bottom();
    // SAFETY: plain call; asynchronous so a hung app cannot block Diving.
    unsafe {
        SetWindowPos(
            h,
            None,
            r.x - left,
            r.y - top,
            r.w + left + right,
            r.h + top + bottom,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        )
    }
    .map_err(|e| win_error("Moving the window", &e))
}

pub fn act(id: WindowId, action: WindowAction) -> ToolResult<()> {
    if !exists(id) {
        return Err(ToolError::not_found("The window no longer exists.")
            .with_recovery("List windows again with the windows tool."));
    }
    let h = to_hwnd(id);
    match action {
        WindowAction::Focus => focus(h),
        WindowAction::Minimize | WindowAction::Maximize | WindowAction::Restore => {
            let cmd = match action {
                WindowAction::Minimize => SW_MINIMIZE,
                WindowAction::Maximize => SW_MAXIMIZE,
                _ => SW_RESTORE,
            };
            // Asynchronous: a hung app cannot block Diving.
            // SAFETY: plain call on an existing window.
            unsafe {
                let _ = ShowWindowAsync(h, cmd);
            }
            Ok(())
        }
        WindowAction::Close => {
            // Asks the app to close, as the title bar's X does; it may ask
            // to save first.
            // SAFETY: plain call on an existing window.
            unsafe { PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)) }
                .map_err(|e| win_error("Closing the window", &e))
        }
        WindowAction::Move(r) => move_to(h, r),
    }
}
