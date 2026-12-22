//! Facts for `diving doctor` that the `Platform` trait does not cover: the
//! session Diving runs in, the DPI awareness Windows gave the process, the
//! languages Windows can read text in, and which Diving process owns the
//! tray icon. The hook check is [`crate::WindowsPlatform::hook_check`].

use windows::Media::Ocr::OcrEngine;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::StationsAndDesktops::{
    GetProcessWindowStation, GetUserObjectInformationW, UOI_NAME,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::HiDpi::{
    AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, DPI_AWARENESS_CONTEXT_SYSTEM_AWARE,
    DPI_AWARENESS_CONTEXT_UNAWARE, DPI_AWARENESS_CONTEXT_UNAWARE_GDISCALED,
    GetDpiAwarenessContextForProcess,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetWindowTextW, GetWindowThreadProcessId,
};
use windows::core::PCWSTR;

use crate::tray::TRAY_CLASS;
use crate::util::wide;

/// The Windows session this process runs in, and its window station.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub id: u32,
    pub station: String,
}

impl Session {
    /// Whether this is a signed-in user's desktop. Services run in session
    /// 0, and a process on any window station but WinSta0 has no screen,
    /// mouse or keyboard to work with.
    pub fn is_interactive(&self) -> bool {
        self.id != 0 && self.station.eq_ignore_ascii_case("WinSta0")
    }
}

pub fn session() -> Result<Session, String> {
    let mut id = 0u32;
    // SAFETY: a valid out pointer.
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut id) }
        .map_err(|e| format!("cannot read the session: {}", e.message()))?;
    // SAFETY: the station handle belongs to the process and is not closed;
    // the buffer outlives the call.
    let station = unsafe {
        let ws = GetProcessWindowStation()
            .map_err(|e| format!("cannot read the window station: {}", e.message()))?;
        let mut buf = [0u16; 128];
        let mut needed = 0u32;
        GetUserObjectInformationW(
            HANDLE(ws.0),
            UOI_NAME,
            Some(buf.as_mut_ptr().cast()),
            (buf.len() * 2) as u32,
            Some(&mut needed),
        )
        .map_err(|e| format!("cannot read the window station: {}", e.message()))?;
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..n])
    };
    Ok(Session { id, station })
}

/// The DPI awareness Windows applied to this process: "per-monitor v2" is
/// what diving.exe's manifest asks for. Read it before anything sets it
/// ([`crate::WindowsPlatform::new`] does), to see what the manifest did.
pub fn dpi_awareness() -> &'static str {
    // SAFETY: plain queries; a null handle means this process.
    unsafe {
        let ctx = GetDpiAwarenessContextForProcess(HANDLE::default());
        let is = |c: DPI_AWARENESS_CONTEXT| AreDpiAwarenessContextsEqual(ctx, c).as_bool();
        if is(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) {
            "per-monitor v2"
        } else if is(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE) {
            "per-monitor (v1)"
        } else if is(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE) {
            "system"
        } else if is(DPI_AWARENESS_CONTEXT_UNAWARE_GDISCALED) {
            "unaware (GDI scaled)"
        } else if is(DPI_AWARENESS_CONTEXT_UNAWARE) {
            "unaware"
        } else {
            "unknown"
        }
    }
}

/// The languages Windows can recognise text in, as language tags (en-US).
/// Empty when none is installed: then `read` with `ocr` cannot work.
pub fn ocr_languages() -> Result<Vec<String>, String> {
    let languages =
        OcrEngine::AvailableRecognizerLanguages().map_err(|e| e.message().to_string())?;
    let mut tags = Vec::new();
    for language in languages {
        if let Ok(tag) = language.LanguageTag() {
            tags.push(tag.to_string_lossy());
        }
    }
    Ok(tags)
}

/// Every Diving tray window in this session: the process that owns it and
/// what it says it does with the icon ([`crate::tray::SHOWING`],
/// [`crate::tray::NO_TASKBAR`] or [`crate::tray::STANDING_BY`]).
pub fn tray_windows() -> Vec<(u32, String)> {
    let class = wide(TRAY_CLASS);
    let mut found = Vec::new();
    let mut after = None;
    // Bounded: one window per Diving process.
    for _ in 0..256 {
        // SAFETY: plain queries with valid buffers.
        unsafe {
            let Ok(h) = FindWindowExW(None, after, PCWSTR(class.as_ptr()), None) else {
                break;
            };
            after = Some(h);
            let mut pid = 0;
            GetWindowThreadProcessId(h, Some(&mut pid));
            let mut buf = [0u16; 256];
            let n = GetWindowTextW(h, &mut buf).max(0) as usize;
            found.push((pid, String::from_utf16_lossy(&buf[..n])));
        }
    }
    found
}
