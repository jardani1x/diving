//! `diving-probe`: checks, on the machine it runs on, the Windows facilities
//! Diving depends on, and prints one JSON object. Used in CI to prove the
//! runner has an interactive desktop before the end-to-end tests rely on it.

#[cfg(not(windows))]
fn main() {
    println!(r#"{{"error":"diving-probe runs on Windows only"}}"#);
}

#[cfg(windows)]
fn main() {
    let report = probe::run();
    println!("{}", serde_json::to_string(&report).unwrap_or_default());
}

#[cfg(windows)]
mod probe {
    use serde_json::{Value, json};
    use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, POINT};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC,
        CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, ReleaseDC, SRCCOPY,
        SelectObject,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
    };
    use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, GetUserObjectInformationW,
        OpenInputDesktop, UOI_NAME,
    };
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_MOVE,
        MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, SendInput,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetCursorPos, GetSystemMetrics, GetWindowTextW, IsWindowVisible,
        SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    };
    use windows::core::BOOL;

    pub fn run() -> Value {
        // SAFETY: process-wide settings and COM initialisation for this thread.
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED).ok();
        }
        json!({
            "session_id": session_id(),
            "input_desktop": input_desktop(),
            "virtual_screen": virtual_screen(),
            "windows": windows(),
            "uia": uia(),
            "capture": capture(),
            "send_input": send_input(),
        })
    }

    fn session_id() -> Value {
        let mut id = 0u32;
        // SAFETY: valid out pointer.
        match unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut id) } {
            Ok(()) => json!(id),
            Err(e) => json!(format!("error: {e}")),
        }
    }

    fn input_desktop() -> Value {
        // SAFETY: the desktop handle is closed below; the buffer outlives the call.
        unsafe {
            match OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) {
                Ok(desk) => {
                    let mut buf = [0u16; 128];
                    let mut needed = 0u32;
                    let name = match GetUserObjectInformationW(
                        HANDLE(desk.0),
                        UOI_NAME,
                        Some(buf.as_mut_ptr().cast()),
                        (buf.len() * 2) as u32,
                        Some(&mut needed),
                    ) {
                        Ok(()) => {
                            let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                            String::from_utf16_lossy(&buf[..n])
                        }
                        Err(e) => format!("error: {e}"),
                    };
                    let _ = CloseDesktop(desk);
                    json!(name)
                }
                Err(e) => json!(format!("error: {e}")),
            }
        }
    }

    fn virtual_screen() -> Value {
        // SAFETY: plain metric reads.
        unsafe {
            json!([
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN)
            ])
        }
    }

    unsafe extern "system" fn collect(h: HWND, l: LPARAM) -> BOOL {
        // SAFETY: l is the &mut Vec<HWND> passed below, alive for the call.
        let v = unsafe { &mut *(l.0 as *mut Vec<HWND>) };
        v.push(h);
        BOOL(1)
    }

    fn windows() -> Value {
        let mut all: Vec<HWND> = Vec::new();
        // SAFETY: the callback only pushes into `all`, which outlives the call.
        let _ = unsafe { EnumWindows(Some(collect), LPARAM(&mut all as *mut Vec<HWND> as isize)) };
        let mut titles = Vec::new();
        for h in &all {
            // SAFETY: plain queries on a window handle; stale handles return 0.
            unsafe {
                if !IsWindowVisible(*h).as_bool() {
                    continue;
                }
                let mut buf = [0u16; 256];
                let n = GetWindowTextW(*h, &mut buf);
                if n > 0 && titles.len() < 15 {
                    titles.push(String::from_utf16_lossy(&buf[..n as usize]));
                }
            }
        }
        json!({"total": all.len(), "visible_titled": titles})
    }

    fn uia() -> Value {
        // SAFETY: COM was initialised (MTA) in run().
        unsafe {
            let uia: IUIAutomation =
                match CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) {
                    Ok(u) => u,
                    Err(e) => return json!({"error": e.to_string()}),
                };
            let root = uia
                .GetRootElement()
                .and_then(|r| r.CurrentName())
                .map(|n| String::from_utf16_lossy(&n));
            let focused = uia
                .GetFocusedElement()
                .and_then(|f| f.CurrentName())
                .map(|n| String::from_utf16_lossy(&n));
            json!({
                "root": root.unwrap_or_else(|e| format!("error: {e}")),
                "focused": focused.unwrap_or_else(|e| format!("error: {e}")),
            })
        }
    }

    fn capture() -> Value {
        // SAFETY: every GDI object created here is released before returning.
        unsafe {
            let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            if w <= 0 || h <= 0 {
                return json!({"error": "no virtual screen"});
            }
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let result =
                match CreateDIBSection(Some(mem), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                    Ok(bmp) => {
                        let old = SelectObject(mem, bmp.into());
                        let blt = BitBlt(mem, 0, 0, w, h, Some(screen), x, y, SRCCOPY | CAPTUREBLT);
                        let value = match blt {
                            Ok(()) => {
                                let px = std::slice::from_raw_parts(
                                    bits as *const u32,
                                    (w * h) as usize,
                                );
                                let non_black =
                                    px.iter().filter(|&&p| p & 0x00FF_FFFF != 0).count();
                                let mut distinct: Vec<u32> =
                                    px.iter().step_by(97).map(|p| p & 0x00FF_FFFF).collect();
                                distinct.sort_unstable();
                                distinct.dedup();
                                json!({
                                    "size": [w, h],
                                    "non_black_fraction": non_black as f64 / px.len() as f64,
                                    "distinct_colors_sampled": distinct.len(),
                                })
                            }
                            Err(e) => json!({"error": format!("BitBlt: {e}")}),
                        };
                        SelectObject(mem, old);
                        let _ = DeleteObject(bmp.into());
                        value
                    }
                    Err(e) => json!({"error": format!("CreateDIBSection: {e}")}),
                };
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            result
        }
    }

    fn send_input() -> Value {
        // SAFETY: SendInput reads a fully initialised INPUT; GetCursorPos writes one POINT.
        unsafe {
            let (vx, vy) = (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
            );
            let (vw, vh) = (
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            );
            let target = POINT {
                x: vx + vw / 3,
                y: vy + vh / 3,
            };
            let nx = ((target.x - vx) as i64 * 65535 / (vw - 1).max(1) as i64) as i32;
            let ny = ((target.y - vy) as i64 * 65535 / (vh - 1).max(1) as i64) as i32;
            let input = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: nx,
                        dy: ny,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            let sent = SendInput(&[input], size_of::<INPUT>() as i32);
            std::thread::sleep(std::time::Duration::from_millis(100));
            let mut p = POINT::default();
            let pos = GetCursorPos(&mut p).map(|_| [p.x, p.y]);
            json!({
                "sent": sent,
                "target": [target.x, target.y],
                "cursor": pos.map(|p| json!(p)).unwrap_or_else(|e| json!(format!("error: {e}"))),
            })
        }
    }
}
