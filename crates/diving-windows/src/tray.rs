//! The notification-area (tray) icon. One per Windows session: the Diving
//! process whose UI thread holds the named mutex [`TRAY_MUTEX`] shows it,
//! and the others wait on that mutex in their message loops, so when the
//! owner ends (or crashes: the mutex is then abandoned) the next one takes
//! over at once. Its menu stops every agent, asks the user whether to let
//! them act again, and opens Diving's logs and settings; its picture and
//! tooltip say whether agents are stopped and which agent holds the
//! desktop.
//!
//! Everything here runs on the UI thread (`ui.rs`). The menu and the About
//! box run their own message loops, during which other window messages
//! (the pill's commands) are still dispatched: no borrow of [`TRAY`] is
//! held across them.

use crate::lease::Lease;
use crate::tray_model::{self, TrayView};
use crate::ui::with_ambient;
use crate::util::{Handle, wide};
use std::cell::RefCell;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject, HBRUSH, HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex};
use windows::Win32::UI::HiDpi::GetSystemMetricsForDpi;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION,
    NIN_SELECT, NINF_KEY, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, ChangeWindowMessageFilterEx, CreateIconIndirect, CreatePopupMenu, CreateWindowExW,
    DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, GetSystemMetrics, HICON, ICONINFO,
    KillTimer, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MF_GRAYED,
    MF_SEPARATOR, MF_STRING, MSGFLT_ALLOW, MessageBoxW, PostMessageW, PostQuitMessage,
    RegisterWindowMessageW, SM_CXSMICON, SM_MENUDROPALIGNMENT, SW_SHOWNORMAL, SetForegroundWindow,
    SetMenuDefaultItem, SetTimer, SetWindowTextW, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTALIGN,
    TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_APP, WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU, WM_NULL,
    WM_TIMER, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{PCWSTR, w};

/// Held by the process that shows the icon.
pub const TRAY_MUTEX: &str = r"Local\Diving.Tray.v1";
/// The hidden window that owns the icon and its menu.
pub const TRAY_CLASS: &str = "Diving.Tray";
/// The icon's callback message (NOTIFYICON_VERSION_4: the event in the low
/// word of lParam, the anchor point in wParam).
pub const TRAY_CALLBACK: u32 = WM_APP + 2;
/// The icon's id for its window.
pub const TRAY_UID: u32 = 1;

/// Menu commands, sent to the tray window as `WM_COMMAND`.
pub const ID_STOP: u16 = 101;
pub const ID_LOGS: u16 = 102;
pub const ID_SETTINGS: u16 = 103;
pub const ID_ABOUT: u16 = 104;
pub const ID_RESUME: u16 = 105;
pub const ID_DOCTOR: u16 = 106;
pub const ID_QUIT: u16 = 107;

/// The tray window's text says what this process does with the icon, for
/// `diving doctor`, tests and Spy++. The window itself is never shown.
pub const SHOWING: &str = "Diving tray: showing the icon";
pub const NO_TASKBAR: &str = "Diving tray: owner, waiting for the taskbar";
pub const STANDING_BY: &str = "Diving tray: standing by";

const REFRESH_TIMER: usize = 2;
/// How often the owner checks the stop and the actor lease.
const REFRESH_MS: u32 = 1000;

/// What the tray needs to know, from the `diving` program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayInfo {
    /// Where the audit logs are (opened by "Open logs folder").
    pub logs_dir: PathBuf,
    /// The settings file in use (opened by "Open settings").
    pub config_file: PathBuf,
    /// How the keyboard stops agents, for the About box ("" if it cannot).
    pub stop_keys: String,
    /// `diving.exe`, for "Run doctor" (no item when None).
    pub doctor: Option<PathBuf>,
    /// A "Quit" item, which ends this UI thread: for `diving-app`, whose
    /// only job is the icon. Agents' processes keep theirs while they run.
    pub quit: bool,
}

struct Tray {
    info: TrayInfo,
    window: HWND,
    mutex: Handle,
    /// This thread holds the mutex: the icon is ours to show.
    owner: bool,
    /// The waiting failed; this process will not show the icon.
    given_up: bool,
    /// The shell has the icon.
    shown: bool,
    taskbar_created: u32,
    /// What the icon shows, at which size, and the icon itself.
    view: TrayView,
    size: i32,
    icon: Option<HICON>,
}

thread_local! {
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

/// Create the hidden tray window and open the mutex (without taking it).
/// Returns the window. Call on the UI thread.
pub(crate) fn create(info: TrayInfo) -> Result<HWND, String> {
    let class = wide(TRAY_CLASS);
    let name = wide(TRAY_MUTEX);
    // SAFETY: plain Win32 calls; the window and the handle belong to this
    // thread until `destroy`.
    unsafe {
        let inst = GetModuleHandleW(None)
            .map(|m| HINSTANCE(m.0))
            .map_err(|e| format!("GetModuleHandleW: {e}"))?;
        crate::ui::register_class(
            inst,
            PCWSTR(class.as_ptr()),
            Some(tray_proc),
            HBRUSH::default(),
        )?;
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            PCWSTR(class.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(inst),
            None,
        )
        .map_err(|e| format!("the tray window: {e}"))?;
        let mutex = match CreateMutexW(None, false, PCWSTR(name.as_ptr())) {
            Ok(m) => Handle(m),
            Err(e) => {
                let _ = DestroyWindow(window);
                return Err(format!("the tray mutex: {e}"));
            }
        };
        let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
        // An elevated Diving still hears the shell (a lower integrity level):
        // only these two messages, only on this window (invariant 9).
        for m in [taskbar_created, TRAY_CALLBACK] {
            if m != 0 {
                let _ = ChangeWindowMessageFilterEx(window, m, MSGFLT_ALLOW, None);
            }
        }
        let status = wide(STANDING_BY);
        let _ = SetWindowTextW(window, PCWSTR(status.as_ptr()));
        TRAY.with(|t| {
            *t.borrow_mut() = Some(Tray {
                info,
                window,
                mutex,
                owner: false,
                given_up: false,
                shown: false,
                taskbar_created,
                view: TrayView::Ready,
                size: 0,
                icon: None,
            })
        });
        Ok(window)
    }
}

/// The mutex to wait on while another process shows the icon.
pub(crate) fn waiting_on() -> Option<HANDLE> {
    TRAY.with(|t| {
        let t = t.try_borrow().ok()?;
        let t = t.as_ref()?;
        (!t.owner && !t.given_up).then(|| t.mutex.raw())
    })
}

/// The wait on the mutex succeeded: the icon is ours.
pub(crate) fn acquired() {
    let window = TRAY.with(|t| {
        let mut t = t.try_borrow_mut().ok()?;
        let t = t.as_mut()?;
        t.owner = true;
        Some(t.window)
    });
    if let Some(window) = window {
        // SAFETY: a timer on our own window.
        unsafe {
            SetTimer(Some(window), REFRESH_TIMER, REFRESH_MS, None);
        }
        refresh();
    }
}

/// Waiting on the mutex failed: stop waiting (and never show the icon).
pub(crate) fn give_up() {
    TRAY.with(|t| {
        if let Ok(mut t) = t.try_borrow_mut()
            && let Some(t) = t.as_mut()
        {
            t.given_up = true;
        }
    });
}

/// Remove the icon, release the mutex (so another process takes over) and
/// destroy the window. Call on the UI thread, before it ends.
pub(crate) fn destroy() {
    let Some(t) = TRAY.with(|t| t.borrow_mut().take()) else {
        return;
    };
    // SAFETY: our own window, icon and mutex, on the thread that owns them.
    unsafe {
        let _ = KillTimer(Some(t.window), REFRESH_TIMER);
        if t.shown {
            let nid = t.data();
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
        if let Some(icon) = t.icon {
            let _ = DestroyIcon(icon);
        }
        let _ = DestroyWindow(t.window);
        if t.owner {
            let _ = ReleaseMutex(t.mutex.raw());
        }
    }
    // The handle closes when `t.mutex` drops.
}

impl Tray {
    fn data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window,
            uID: TRAY_UID,
            ..Default::default()
        }
    }

    fn status(&self) -> &'static str {
        match (self.owner, self.shown) {
            (false, _) => STANDING_BY,
            (true, true) => SHOWING,
            (true, false) => NO_TASKBAR,
        }
    }

    /// Show `view` at `size` pixels: add the icon if the shell does not
    /// have it yet, or change it if it changed.
    fn show(&mut self, view: TrayView, size: i32) {
        if !self.owner {
            return;
        }
        let changed = view != self.view || size != self.size || self.icon.is_none();
        let mut old = None;
        if changed {
            let Some(icon) = make_icon(size, &tray_model::icon_pixels(size as u32, &view)) else {
                return;
            };
            old = self.icon.replace(icon);
            self.view = view;
            self.size = size;
        }
        if changed || !self.shown {
            self.apply(changed);
        }
        if let Some(old) = old {
            // SAFETY: the shell copied the new icon; nothing uses the old one.
            unsafe {
                let _ = DestroyIcon(old);
            }
        }
    }

    /// Tell the shell: add the icon if it does not have it, otherwise
    /// modify it when `changed`.
    fn apply(&mut self, changed: bool) {
        let mut nid = self.data();
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        nid.uCallbackMessage = TRAY_CALLBACK;
        nid.hIcon = self.icon.unwrap_or_default();
        let tip: Vec<u16> = tray_model::tip(&self.view).encode_utf16().collect();
        let n = tip.len().min(nid.szTip.len() - 1);
        nid.szTip[..n].copy_from_slice(&tip[..n]);
        // SAFETY: a fully initialised NOTIFYICONDATAW for our own window.
        unsafe {
            if !self.shown {
                // NIM_ADD can report failure when the shell answered late but
                // did add the icon: NIM_MODIFY tells.
                let added = Shell_NotifyIconW(NIM_ADD, &nid).as_bool()
                    || Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool();
                if added {
                    nid.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                    let _ = Shell_NotifyIconW(NIM_SETVERSION, &nid);
                    self.shown = true;
                }
            } else if changed && !Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool() {
                // The shell lost it (Explorer restarted): add it again.
                self.shown = false;
            }
            let status = wide(self.status());
            let _ = SetWindowTextW(self.window, PCWSTR(status.as_ptr()));
        }
    }
}

/// Check the stop and the actor lease, and show what changed.
fn refresh() {
    let stopped = with_ambient(|a| a.safety.is_stopped()).unwrap_or(false);
    let holder = Lease::holder();
    let view = tray_model::view(stopped, holder.as_deref());
    let size = icon_size();
    TRAY.with(|t| {
        if let Ok(mut t) = t.try_borrow_mut()
            && let Some(t) = t.as_mut()
        {
            t.show(view, size);
        }
    });
}

/// The size of small icons (the notification area's) at the primary
/// monitor's scaling.
fn icon_size() -> i32 {
    let dpi = crate::ui::primary_dpi();
    // SAFETY: a plain metric read.
    let n = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, dpi) };
    if n > 0 { n.min(256) } else { 16 }
}

/// An icon from top-down BGRA pixels with straight alpha.
fn make_icon(size: i32, bgra: &[u8]) -> Option<HICON> {
    if size <= 0 || bgra.len() != (size * size * 4) as usize {
        return None;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    // Monochrome rows are padded to 16 bits; with an alpha channel the
    // mask is ignored, but it must exist.
    let mask_bits = vec![0u8; (size as usize).div_ceil(16) * 2 * size as usize];
    // SAFETY: the DIB section has exactly `bgra.len()` bytes; the bitmaps
    // are copied by CreateIconIndirect and freed here.
    unsafe {
        let mut bits: *mut c_void = std::ptr::null_mut();
        let color = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        if bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(color.0));
            return None;
        }
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits.cast::<u8>(), bgra.len());
        let mask = CreateBitmap(size, size, 1, 1, Some(mask_bits.as_ptr().cast()));
        let info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        let icon = CreateIconIndirect(&info).ok();
        let _ = DeleteObject(HGDIOBJ(color.0));
        let _ = DeleteObject(HGDIOBJ(mask.0));
        icon
    }
}

// ------------------------------------------------------- window procedure

unsafe extern "system" fn tray_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        TRAY_CALLBACK => {
            let event = (lp.0 as u32) & 0xffff;
            if event == WM_CONTEXTMENU || event == NIN_SELECT || event == (NIN_SELECT | NINF_KEY) {
                let x = (wp.0 & 0xffff) as u16 as i16 as i32;
                let y = ((wp.0 >> 16) & 0xffff) as u16 as i16 as i32;
                show_menu(hwnd, x, y);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            command((wp.0 & 0xffff) as u16, hwnd);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == REFRESH_TIMER => {
            refresh();
            LRESULT(0)
        }
        // Only `destroy` ends this window: Alt+F4 while it is in the
        // foreground (after its menu) must not take the icon away.
        WM_CLOSE => LRESULT(0),
        m if m != 0 && Some(m) == taskbar_created() => {
            // Explorer started again: it has forgotten the icon.
            TRAY.with(|t| {
                if let Ok(mut t) = t.try_borrow_mut()
                    && let Some(t) = t.as_mut()
                {
                    t.shown = false;
                }
            });
            refresh();
            LRESULT(0)
        }
        // SAFETY: default handling, with the arguments we were given.
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

fn taskbar_created() -> Option<u32> {
    TRAY.with(|t| t.try_borrow().ok()?.as_ref().map(|t| t.taskbar_created))
}

/// The menu, at the icon. Its commands come back as `WM_COMMAND`.
fn show_menu(hwnd: HWND, x: i32, y: i32) {
    let Some(view) = TRAY.with(|t| t.try_borrow().ok()?.as_ref().map(|t| t.view.clone())) else {
        return;
    };
    let (has_doctor, has_quit) = TRAY
        .with(|t| {
            let t = t.try_borrow().ok()?;
            t.as_ref().map(|t| (t.info.doctor.is_some(), t.info.quit))
        })
        .unwrap_or((false, false));
    let stopped = view == TrayView::Stopped;
    let header = wide(&tray_model::header(&view));
    // SAFETY: a menu we create, show and destroy here, owned by our window.
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        let (stop_flags, resume_flags) = if stopped {
            (MF_STRING | MF_GRAYED, MF_STRING)
        } else {
            (MF_STRING, MF_STRING | MF_GRAYED)
        };
        let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, PCWSTR(header.as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, stop_flags, ID_STOP as usize, w!("&Stop all agents"));
        // Only asks: the question resumes on the user's own press alone.
        let _ = AppendMenuW(
            menu,
            resume_flags,
            ID_RESUME as usize,
            w!("&Resume agents\u{2026}"),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, ID_LOGS as usize, w!("Open &logs folder"));
        let _ = AppendMenuW(menu, MF_STRING, ID_SETTINGS as usize, w!("Open s&ettings"));
        if has_doctor {
            let _ = AppendMenuW(menu, MF_STRING, ID_DOCTOR as usize, w!("Run &doctor"));
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, ID_ABOUT as usize, w!("&About Diving"));
        if has_quit {
            let _ = AppendMenuW(menu, MF_STRING, ID_QUIT as usize, w!("&Quit"));
        }
        let default = if stopped { ID_RESUME } else { ID_STOP };
        let _ = SetMenuDefaultItem(menu, u32::from(default), 0);
        // The menu closes when the user clicks elsewhere only if its window
        // is in the foreground; the posted message ends the menu's loop
        // cleanly (the documented pattern for notification-area menus).
        let _ = SetForegroundWindow(hwnd);
        let align = if GetSystemMetrics(SM_MENUDROPALIGNMENT) != 0 {
            TPM_RIGHTALIGN
        } else {
            TPM_LEFTALIGN
        };
        let _ = TrackPopupMenuEx(
            menu,
            (TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | align).0,
            x,
            y,
            hwnd,
            None,
        );
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
    }
}

fn command(id: u16, hwnd: HWND) {
    let info = TRAY.with(|t| t.try_borrow().ok()?.as_ref().map(|t| t.info.clone()));
    match id {
        ID_STOP => {
            with_ambient(|a| a.safety.stop("the Stop item in Diving's tray menu"));
            refresh();
        }
        // Any program could send this command; it only opens the question.
        ID_RESUME => {
            with_ambient(|a| a.ask_to_resume());
        }
        ID_LOGS => {
            if let Some(info) = info {
                let _ = std::fs::create_dir_all(&info.logs_dir);
                open(Some(hwnd), &info.logs_dir, None);
            }
        }
        ID_SETTINGS => {
            if let Some(info) = info {
                open_settings(hwnd, &info.config_file);
            }
        }
        ID_ABOUT => about(hwnd, info.as_ref()),
        // Any program could send these; the menu shows them only when the
        // tray has them, and they do nothing otherwise.
        ID_DOCTOR => {
            if let Some(exe) = info.and_then(|i| i.doctor) {
                run_doctor(hwnd, &exe);
            }
        }
        ID_QUIT if info.is_some_and(|i| i.quit) => {
            // SAFETY: ends this (the UI) thread's message loop; the UI
            // thread then hands the icon on and cleans up.
            unsafe { PostQuitMessage(0) };
        }
        _ => {}
    }
}

/// `diving doctor --pause` in a console window of its own.
fn run_doctor(hwnd: HWND, exe: &Path) {
    let file = wide(&exe.to_string_lossy());
    // SAFETY: NUL-terminated strings that outlive the call.
    let r = unsafe {
        ShellExecuteW(
            Some(hwnd),
            w!("open"),
            PCWSTR(file.as_ptr()),
            w!("doctor --pause"),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if r.0 as usize <= 32 {
        let text = wide(&format!(
            "Could not start {}.\n\nRun `diving doctor` in a terminal instead.",
            exe.display()
        ));
        // SAFETY: a modal box owned by our window; the strings outlive it.
        unsafe {
            MessageBoxW(
                Some(hwnd),
                PCWSTR(text.as_ptr()),
                w!("Diving"),
                MB_OK | MB_ICONWARNING | MB_SETFOREGROUND,
            );
        }
    }
}

/// Open a folder or file with its program; false if it did not open.
fn open(owner: Option<HWND>, path: &Path, with: Option<&str>) -> bool {
    let target = wide(&path.to_string_lossy());
    let (file, params) = match with {
        Some(program) => (
            wide(program),
            Some(wide(&crate::cmdline::quote_arg(&path.to_string_lossy()))),
        ),
        None => (target, None),
    };
    // SAFETY: NUL-terminated strings that outlive the call.
    let r = unsafe {
        ShellExecuteW(
            owner,
            w!("open"),
            PCWSTR(file.as_ptr()),
            params
                .as_ref()
                .map_or(PCWSTR::null(), |p| PCWSTR(p.as_ptr())),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecute returns a value above 32 on success.
    r.0 as usize > 32
}

/// Open a folder in Explorer; false if `dir` is not a folder or did not
/// open (`diving logs --open`). Only folders: opening a file "with its
/// program" could run it.
pub fn open_folder(dir: &Path) -> bool {
    dir.is_dir() && open(None, dir, None)
}

/// Open a settings file for editing: in the program the user chose for
/// .toml files, or else Notepad. Any other file name opens in Notepad:
/// opening a file "with its program" could run it. False if nothing
/// opened it. The tray menu and `diving config edit` both use this.
pub fn open_settings_file(file: &Path) -> bool {
    open_settings_with(None, file)
}

fn open_settings_with(owner: Option<HWND>, file: &Path) -> bool {
    let toml = file
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("toml"));
    (toml && open(owner, file, None)) || open(owner, file, Some("notepad.exe"))
}

fn open_settings(hwnd: HWND, file: &Path) {
    if !open_settings_with(Some(hwnd), file) {
        let text = wide(&format!(
            "Diving could not open its settings file:\n{}",
            file.display()
        ));
        // SAFETY: a message box owned by our window.
        unsafe {
            MessageBoxW(
                Some(hwnd),
                PCWSTR(text.as_ptr()),
                w!("Diving"),
                MB_OK | MB_ICONWARNING | MB_SETFOREGROUND,
            );
        }
    }
}

fn about(hwnd: HWND, info: Option<&TrayInfo>) {
    let mut text = format!(
        "Diving {}\nLets AI agents see and use this Windows desktop, under your control.\n\n",
        env!("CARGO_PKG_VERSION")
    );
    match info.map(|i| i.stop_keys.as_str()).filter(|k| !k.is_empty()) {
        Some(keys) => text.push_str(&format!(
            "To stop every agent at once: {keys}, or choose Stop all agents in this menu.\n"
        )),
        None => {
            text.push_str("To stop every agent at once: choose Stop all agents in this menu.\n")
        }
    }
    text.push_str("To let them act again: choose Resume agents\u{2026} in this menu.\n");
    if let Some(i) = info {
        text.push_str(&format!(
            "\nSettings: {}\nLogs: {}\n",
            i.config_file.display(),
            i.logs_dir.display()
        ));
    }
    text.push_str(&format!(
        "\nLicence: {}\nSource: {}",
        env!("CARGO_PKG_LICENSE"),
        env!("CARGO_PKG_REPOSITORY")
    ));
    let text = wide(&text);
    // SAFETY: a message box owned by our window.
    unsafe {
        MessageBoxW(
            Some(hwnd),
            PCWSTR(text.as_ptr()),
            w!("About Diving"),
            MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND,
        );
    }
}
