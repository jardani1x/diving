//! Monitors, DPI and the virtual screen. Diving runs per-monitor DPI aware
//! (v2), so every coordinate here is in physical pixels.

use crate::util::{from_wide, rect_of};
use diving_core::error::ToolResult;
use diving_core::geometry::{Display, Rect};
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, MONITORINFOF_PRIMARY, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};
use windows::core::BOOL;

/// Make the process per-monitor DPI aware (v2). Must run before any window
/// is created; harmless when a manifest already did it.
pub fn make_dpi_aware() {
    // SAFETY: process-wide setting with no pointers involved.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// The bounding rectangle of all monitors.
pub fn virtual_screen() -> Rect {
    // SAFETY: plain metric reads.
    unsafe {
        Rect::new(
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

unsafe extern "system" fn collect(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
    // SAFETY: data is the &mut Vec<HMONITOR> passed by `displays`, alive
    // for the duration of EnumDisplayMonitors.
    let v = unsafe { &mut *(data.0 as *mut Vec<HMONITOR>) };
    v.push(m);
    BOOL(1)
}

pub fn displays() -> ToolResult<Vec<Display>> {
    let mut monitors: Vec<HMONITOR> = Vec::new();
    // SAFETY: the callback only pushes into `monitors`, which outlives the call.
    let _ = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM(&mut monitors as *mut Vec<HMONITOR> as isize),
        )
    };
    let mut out = Vec::with_capacity(monitors.len());
    for (i, m) in monitors.iter().enumerate() {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: MONITORINFOEXW starts with MONITORINFO and cbSize says which.
        let ok =
            unsafe { GetMonitorInfoW(*m, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO) };
        if !ok.as_bool() {
            continue;
        }
        let (mut dx, mut dy) = (96u32, 96u32);
        // SAFETY: valid out pointers.
        if unsafe { GetDpiForMonitor(*m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) }.is_err() {
            dx = 96;
        }
        let device = from_wide(&info.szDevice);
        let name = device.trim_start_matches(r"\\.\").to_string();
        out.push(Display {
            index: i as u32 + 1,
            name,
            rect: rect_of(&info.monitorInfo.rcMonitor),
            work: rect_of(&info.monitorInfo.rcWork),
            scale: dx as f32 / 96.0,
            primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        });
    }
    if out.is_empty() {
        // No monitor reported (should not happen on an interactive desktop):
        // describe the virtual screen as one display rather than nothing.
        let v = virtual_screen();
        out.push(Display {
            index: 1,
            name: "DISPLAY".into(),
            rect: v,
            work: v,
            scale: 1.0,
            primary: true,
        });
    }
    Ok(out)
}
