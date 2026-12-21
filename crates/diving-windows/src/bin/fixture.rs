//! A small Win32 form for Diving's end-to-end tests, plus helper modes that
//! act as "another process" (a second agent, the user pressing keys, the
//! `diving stop` command).
//!
//! Window mode (default):
//!   diving-fixture [--title T] [--state FILE] [--topmost] [--popup] [--exit-after SECS] [extra args...]
//! writes `{"event":"start","args":[...],"pid":N}` to FILE when it starts and
//! `{"event":"submit",...}` with every field's contents on each Submit
//! (button, Enter in a one-line field, or UI Automation invoke). Extra
//! arguments are only recorded, so tests can check how a launch quoted them.
//!
//! Helper modes (no window):
//!   --inject-escape        press Esc twice as an ordinary (untagged) injector
//!   --inject-key MS        wait MS milliseconds, then press F24 (a harmless key)
//!   --inject-wheel MS      wait MS milliseconds, then turn the mouse wheel one notch
//!   --inject-hotkey        press Ctrl+Alt+End (the default stop hotkey)
//!   --signal-stop          signal the shared emergency stop
//!   --hold-lease MS        take the actor lease, print "held", keep it MS ms

// A GUI app: started from Explorer or `launch`, it opens no console window.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("diving-fixture runs on Windows only.");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    std::process::exit(win::main());
}

#[cfg(windows)]
mod win {
    use serde_json::{Value, json};
    use std::ffi::c_void;
    use std::io::Write as _;
    use std::path::PathBuf;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::{Duration, Instant};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, COLOR_BTNFACE, COLOR_HIGHLIGHT, CreateFontW,
        DEFAULT_CHARSET, DEFAULT_GUI_FONT, FW_BOLD, GetStockObject, HBRUSH, OUT_DEFAULT_PRECIS,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
        KEYEVENTF_KEYUP, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput, SetFocus, VIRTUAL_KEY,
        VK_CONTROL, VK_END, VK_ESCAPE, VK_F24, VK_MENU,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        BM_GETCHECK, BN_CLICKED, BS_AUTOCHECKBOX, BS_PUSHBUTTON, CS_HREDRAW, CS_VREDRAW,
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, ES_AUTOHSCROLL,
        ES_AUTOVSCROLL, ES_MULTILINE, ES_PASSWORD, ES_WANTRETURN, GetDlgItem, GetMessageW,
        GetWindowTextLengthW, GetWindowTextW, HMENU, IDC_ARROW, IDOK, IsDialogMessageW, KillTimer,
        LB_ADDSTRING, LBS_NOTIFY, LoadCursorW, MSG, PostQuitMessage, RegisterClassExW, SW_SHOW,
        SW_SHOWNOACTIVATE, SendMessageW, SetForegroundWindow, SetTimer, SetWindowTextW, ShowWindow,
        TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_COMMAND, WM_DESTROY, WM_SETFONT,
        WM_TIMER, WNDCLASSEXW, WS_CHILD, WS_EX_CLIENTEDGE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WS_EX_TOPMOST, WS_OVERLAPPEDWINDOW, WS_POPUP, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
    };
    use windows::core::{PCWSTR, w};

    pub const ID_NAME: i32 = 101;
    pub const ID_PASSWORD: i32 = 102;
    pub const ID_SUBSCRIBE: i32 = 103;
    pub const ID_SUBMIT: i32 = 104;
    pub const ID_NOTES: i32 = 105;
    pub const ID_STATUS: i32 = 106;
    const EXIT_TIMER: usize = 1;
    const HANG_TIMER: usize = 2;
    /// The list box of `--items`.
    pub const ID_ITEMS: i32 = 107;
    /// How long `--hang-after` keeps the UI thread busy.
    const HANG_FOR: Duration = Duration::from_secs(90);

    static STATE: OnceLock<Option<PathBuf>> = OnceLock::new();
    static SUBMITS: AtomicU32 = AtomicU32::new(0);

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Write the state file whole (write a temporary file, then rename), so
    /// a test polling it never reads half a file.
    fn write_state(v: &Value) {
        let Some(Some(path)) = STATE.get() else {
            return;
        };
        let tmp = path.with_extension("tmp");
        let ok = std::fs::write(&tmp, v.to_string()).is_ok() && std::fs::rename(&tmp, path).is_ok();
        if !ok {
            eprintln!("diving-fixture: could not write {}", path.display());
        }
    }

    pub fn main() -> i32 {
        let args: Vec<String> = std::env::args().skip(1).collect();
        match args.first().map(String::as_str) {
            Some("--inject-escape") => inject_escape(),
            Some("--inject-key") => {
                let ms = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
                std::thread::sleep(Duration::from_millis(ms));
                if send_keys(&[(VK_F24, false), (VK_F24, true)]) {
                    0
                } else {
                    1
                }
            }
            Some("--inject-wheel") => {
                let ms = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
                std::thread::sleep(Duration::from_millis(ms));
                if send_wheel(-120) { 0 } else { 1 }
            }
            Some("--inject-hotkey") => {
                let ok = send_keys(&[
                    (VK_CONTROL, false),
                    (VK_MENU, false),
                    (VK_END, false),
                    (VK_END, true),
                    (VK_MENU, true),
                    (VK_CONTROL, true),
                ]);
                if ok { 0 } else { 1 }
            }
            Some("--signal-stop") => match diving_windows::StopBridge::open() {
                Ok(stop) => {
                    stop.signal("stop signaled by the e2e fixture");
                    0
                }
                Err(e) => {
                    eprintln!("diving-fixture: {e}");
                    1
                }
            },
            Some("--hold-lease") => {
                let ms = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(3000);
                hold_lease(Duration::from_millis(ms))
            }
            _ => window_main(&args),
        }
    }

    fn key(vk: VIRTUAL_KEY, up: bool) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: if up {
                        KEYEVENTF_KEYUP
                    } else {
                        KEYBD_EVENT_FLAGS(0)
                    },
                    time: 0,
                    // Untagged: to Diving this is not its own input.
                    dwExtraInfo: 0,
                },
            },
        }
    }

    fn send_keys(keys: &[(VIRTUAL_KEY, bool)]) -> bool {
        let inputs: Vec<INPUT> = keys.iter().map(|(vk, up)| key(*vk, *up)).collect();
        // SAFETY: a slice of fully initialised keyboard INPUT records.
        let n = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        n as usize == inputs.len()
    }

    /// One wheel event at the cursor; negative scrolls down.
    fn send_wheel(delta: i32) -> bool {
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: delta as u32,
                    dwFlags: MOUSEEVENTF_WHEEL,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        // SAFETY: one fully initialised mouse INPUT record.
        let n = unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
        n == 1
    }

    fn inject_escape() -> i32 {
        let first = send_keys(&[(VK_ESCAPE, false), (VK_ESCAPE, true)]);
        std::thread::sleep(Duration::from_millis(120));
        let second = send_keys(&[(VK_ESCAPE, false), (VK_ESCAPE, true)]);
        if first && second { 0 } else { 1 }
    }

    fn hold_lease(hold: Duration) -> i32 {
        let lease = match diving_windows::Lease::start() {
            Ok(l) => l,
            Err(e) => {
                eprintln!("diving-fixture: {e}");
                return 1;
            }
        };
        // The test process may still hold the lease for its grace period.
        let start = Instant::now();
        loop {
            match lease.acquire("e2e fixture") {
                Ok(()) => break,
                Err(e) if start.elapsed() > Duration::from_secs(20) => {
                    eprintln!("diving-fixture: could not take the lease: {e}");
                    return 1;
                }
                Err(_) => std::thread::sleep(Duration::from_millis(200)),
            }
        }
        println!("held");
        let _ = std::io::stdout().flush();
        let start = Instant::now();
        while start.elapsed() < hold {
            let left = hold.saturating_sub(start.elapsed());
            std::thread::sleep(left.min(Duration::from_millis(500)));
            // Renew, so the lease's idle grace never lets it go early.
            let _ = lease.acquire("e2e fixture");
        }
        drop(lease); // releases the mutex
        0
    }

    struct Opts {
        title: String,
        state: Option<PathBuf>,
        topmost: bool,
        /// Also show an untitled tool window, like a drop-down list.
        popup: bool,
        exit_after: u32,
        /// Stop answering (busy UI thread) this many ms after starting.
        hang_after: Option<u32>,
        /// Add a list box with this many items.
        items: usize,
    }

    fn parse(args: &[String]) -> Opts {
        let mut o = Opts {
            title: "Diving Fixture".into(),
            state: None,
            topmost: false,
            popup: false,
            exit_after: 300,
            hang_after: None,
            items: 0,
        };
        let mut i = 0;
        while i < args.len() {
            let next = args.get(i + 1).cloned();
            match args[i].as_str() {
                "--title" if next.is_some() => {
                    o.title = next.unwrap_or_default();
                    i += 1;
                }
                "--state" if next.is_some() => {
                    o.state = next.map(PathBuf::from);
                    i += 1;
                }
                "--exit-after" if next.is_some() => {
                    o.exit_after = next.and_then(|s| s.parse().ok()).unwrap_or(300);
                    i += 1;
                }
                "--hang-after" if next.is_some() => {
                    o.hang_after = next.and_then(|s| s.parse().ok());
                    i += 1;
                }
                "--items" if next.is_some() => {
                    o.items = next.and_then(|s| s.parse().ok()).unwrap_or(0);
                    i += 1;
                }
                "--topmost" => o.topmost = true,
                "--popup" => o.popup = true,
                _ => {} // recorded in the start event only
            }
            i += 1;
        }
        o
    }

    fn text_of(hwnd: HWND, id: i32) -> String {
        // SAFETY: reads a child control's text into a buffer of its length.
        unsafe {
            let Ok(h) = GetDlgItem(Some(hwnd), id) else {
                return String::new();
            };
            let n = GetWindowTextLengthW(h).max(0) as usize;
            let mut buf = vec![0u16; n + 1];
            let got = GetWindowTextW(h, &mut buf).max(0) as usize;
            String::from_utf16_lossy(&buf[..got.min(n)])
        }
    }

    fn submit(hwnd: HWND) {
        let n = SUBMITS.fetch_add(1, Ordering::SeqCst) + 1;
        // SAFETY: BM_GETCHECK on our own checkbox.
        let checked = unsafe {
            GetDlgItem(Some(hwnd), ID_SUBSCRIBE)
                .map(|h| SendMessageW(h, BM_GETCHECK, None, None).0 == 1)
                .unwrap_or(false)
        };
        write_state(&json!({
            "event": "submit",
            "submits": n,
            "name": text_of(hwnd, ID_NAME),
            "password": text_of(hwnd, ID_PASSWORD),
            "subscribed": checked,
            "notes": text_of(hwnd, ID_NOTES),
        }));
        let status = wide(&format!("Status: submitted {n}"));
        // SAFETY: sets our own static control's text.
        unsafe {
            if let Ok(h) = GetDlgItem(Some(hwnd), ID_STATUS) {
                let _ = SetWindowTextW(h, PCWSTR(status.as_ptr()));
            }
        }
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_COMMAND => {
                let id = (wp.0 & 0xffff) as i32;
                let code = ((wp.0 >> 16) & 0xffff) as u32;
                // IDOK: Enter in a one-line field (IsDialogMessage).
                if (id == ID_SUBMIT && code == BN_CLICKED) || id == IDOK.0 {
                    submit(hwnd);
                }
                // IDCANCEL (Esc) and everything else: nothing happens.
                LRESULT(0)
            }
            WM_TIMER if wp.0 == HANG_TIMER => {
                // SAFETY: our own timer.
                unsafe {
                    let _ = KillTimer(Some(hwnd), HANG_TIMER);
                }
                write_state(&json!({"event": "hanging"}));
                // A hung app: the UI thread answers nothing for a while.
                std::thread::sleep(HANG_FOR);
                LRESULT(0)
            }
            WM_TIMER if wp.0 == EXIT_TIMER => {
                // SAFETY: destroys our own window.
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                // SAFETY: ends this thread's message loop.
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            // SAFETY: default handling for everything else.
            _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        }
    }

    struct Child<'a> {
        class: PCWSTR,
        text: &'a str,
        style: u32,
        ex: WINDOW_EX_STYLE,
        rect: (i32, i32, i32, i32),
        id: i32,
    }

    /// # Safety
    /// `parent` must be a window of this thread.
    unsafe fn child(parent: HWND, inst: HINSTANCE, c: Child) -> Option<HWND> {
        let text = wide(c.text);
        let (x, y, w, h) = c.rect;
        // SAFETY: creates a child control of `parent`; strings are NUL-terminated.
        unsafe {
            CreateWindowExW(
                c.ex,
                c.class,
                PCWSTR(text.as_ptr()),
                WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | c.style),
                x,
                y,
                w,
                h,
                Some(parent),
                Some(HMENU(c.id as isize as *mut c_void)),
                Some(inst),
                None,
            )
            .ok()
        }
    }

    unsafe extern "system" fn popup_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        // SAFETY: default handling for every message.
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }

    /// An untitled, topmost tool window that does not take the focus (like
    /// a drop-down list), owned by the form and beside it, filled with the
    /// highlight colour.
    unsafe fn popup(owner: HWND, inst: HINSTANCE) -> Option<HWND> {
        let class = w!("DivingFixturePopup");
        // SAFETY: registers a class and creates a window on this thread.
        unsafe {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(popup_proc),
                hInstance: inst,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH((COLOR_HIGHLIGHT.0 + 1) as isize as *mut c_void),
                lpszClassName: class,
                ..Default::default()
            };
            if RegisterClassExW(&wc) == 0 {
                return None;
            }
            let h = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                class,
                PCWSTR::null(),
                WS_POPUP,
                720,
                120,
                200,
                60,
                Some(owner),
                None,
                Some(inst),
                None,
            )
            .ok()?;
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            Some(h)
        }
    }

    fn window_main(args: &[String]) -> i32 {
        let o = parse(args);
        let _ = STATE.set(o.state.clone());
        // SAFETY: plain Win32 window creation and a message loop on this thread.
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let Ok(module) = GetModuleHandleW(None) else {
                return 1;
            };
            let inst = HINSTANCE(module.0);
            let class = w!("DivingFixture");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wndproc),
                hInstance: inst,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH((COLOR_BTNFACE.0 + 1) as isize as *mut c_void),
                lpszClassName: class,
                ..Default::default()
            };
            if RegisterClassExW(&wc) == 0 {
                eprintln!("diving-fixture: RegisterClassExW failed");
                return 1;
            }
            let title = wide(&o.title);
            let ex = if o.topmost {
                WS_EX_TOPMOST
            } else {
                WINDOW_EX_STYLE(0)
            };
            let Ok(hwnd) = CreateWindowExW(
                ex,
                class,
                PCWSTR(title.as_ptr()),
                WS_OVERLAPPEDWINDOW,
                120,
                90,
                560,
                420,
                None,
                None,
                Some(inst),
                None,
            ) else {
                eprintln!("diving-fixture: CreateWindowExW failed");
                return 1;
            };

            let edit = w!("EDIT");
            let stat = w!("STATIC");
            let button = w!("BUTTON");
            let plain = WINDOW_EX_STYLE(0);
            let field = WS_TABSTOP.0 | ES_AUTOHSCROLL as u32;
            // Labels come right before their fields: Windows names a field
            // after the label in front of it.
            let controls = [
                Child {
                    class: stat,
                    text: "Name:",
                    style: 0,
                    ex: plain,
                    rect: (16, 18, 100, 22),
                    id: 201,
                },
                Child {
                    class: edit,
                    text: "",
                    style: field,
                    ex: WS_EX_CLIENTEDGE,
                    rect: (124, 14, 380, 28),
                    id: ID_NAME,
                },
                Child {
                    class: stat,
                    text: "Password:",
                    style: 0,
                    ex: plain,
                    rect: (16, 56, 100, 22),
                    id: 202,
                },
                Child {
                    class: edit,
                    text: "",
                    style: field | ES_PASSWORD as u32,
                    ex: WS_EX_CLIENTEDGE,
                    rect: (124, 52, 380, 28),
                    id: ID_PASSWORD,
                },
                Child {
                    class: button,
                    text: "Subscribe",
                    style: WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32,
                    ex: plain,
                    rect: (124, 90, 200, 26),
                    id: ID_SUBSCRIBE,
                },
                Child {
                    class: stat,
                    text: "Notes:",
                    style: 0,
                    ex: plain,
                    rect: (16, 128, 100, 22),
                    id: 203,
                },
                Child {
                    class: edit,
                    text: "",
                    style: WS_TABSTOP.0
                        | WS_VSCROLL.0
                        | (ES_MULTILINE | ES_WANTRETURN | ES_AUTOVSCROLL) as u32,
                    ex: WS_EX_CLIENTEDGE,
                    rect: (124, 124, 380, 110),
                    id: ID_NOTES,
                },
                Child {
                    class: button,
                    text: "Submit",
                    style: WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                    ex: plain,
                    rect: (124, 246, 120, 34),
                    id: ID_SUBMIT,
                },
                Child {
                    class: stat,
                    text: "Status: ready",
                    style: 0,
                    ex: plain,
                    rect: (16, 300, 500, 48),
                    id: ID_STATUS,
                },
            ];
            let gui_font = GetStockObject(DEFAULT_GUI_FONT);
            let big_font = CreateFontW(
                -32,
                0,
                0,
                0,
                FW_BOLD.0 as i32,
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
            for c in controls {
                let id = c.id;
                let Some(h) = child(hwnd, inst, c) else {
                    eprintln!("diving-fixture: could not create control {id}");
                    return 1;
                };
                let font = if id == ID_STATUS {
                    big_font.0 as usize
                } else {
                    gui_font.0 as usize
                };
                SendMessageW(h, WM_SETFONT, Some(WPARAM(font)), Some(LPARAM(1)));
            }
            write_state(&json!({
                "event": "start",
                "args": args,
                "pid": std::process::id(),
            }));
            // A fixture left behind by a crashed test closes by itself.
            SetTimer(
                Some(hwnd),
                EXIT_TIMER,
                o.exit_after.saturating_mul(1000),
                None,
            );
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            if let Ok(name) = GetDlgItem(Some(hwnd), ID_NAME) {
                let _ = SetFocus(Some(name));
            }
            if o.items > 0 {
                let Some(list) = child(
                    hwnd,
                    inst,
                    Child {
                        class: w!("LISTBOX"),
                        text: "",
                        style: WS_TABSTOP.0 | WS_VSCROLL.0 | LBS_NOTIFY as u32,
                        ex: WS_EX_CLIENTEDGE,
                        rect: (16, 350, 520, 24),
                        id: ID_ITEMS,
                    },
                ) else {
                    eprintln!("diving-fixture: could not create the list");
                    return 1;
                };
                for n in 1..=o.items {
                    let item = wide(&format!("Item {n}"));
                    SendMessageW(
                        list,
                        LB_ADDSTRING,
                        None,
                        Some(LPARAM(item.as_ptr() as isize)),
                    );
                }
            }
            if let Some(ms) = o.hang_after {
                SetTimer(Some(hwnd), HANG_TIMER, ms, None);
            }
            if o.popup && popup(hwnd, inst).is_none() {
                eprintln!("diving-fixture: could not create the popup");
                return 1;
            }

            let mut msg = MSG::default();
            // GetMessageW returns -1 on error: stop then too.
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                if !IsDialogMessageW(hwnd, &msg).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
        0
    }
}
