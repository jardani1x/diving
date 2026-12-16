//! The clipboard (Unicode text). Text Diving puts there is marked so that
//! Windows' clipboard history, cloud clipboard and clipboard monitors skip
//! it: paste-typing must not leave the agent's text behind in history.

use crate::util::{from_wide, wide};
use diving_core::error::{ErrorCode, ToolError, ToolResult};
use std::time::Duration;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE,
};
use windows::core::{PCWSTR, w};

/// Formats that tell Windows (and well-behaved clipboard tools) not to keep
/// a copy of the content.
const PRIVATE_FORMATS: [&str; 3] = [
    "ExcludeClipboardContentFromMonitorProcessing",
    "CanIncludeInClipboardHistory",
    "CanUploadToCloudClipboard",
];

struct Open;

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: this thread opened the clipboard.
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

fn open(owner: Option<HWND>) -> ToolResult<Open> {
    for _ in 0..25 {
        // SAFETY: plain call; closed by the guard.
        if unsafe { OpenClipboard(owner) }.is_ok() {
            return Ok(Open);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Err(ToolError::new(
        ErrorCode::Busy,
        "Another app is holding the clipboard open.",
    )
    .with_recovery("Try again in a moment."))
}

pub fn get_text() -> ToolResult<Option<String>> {
    let _open = open(None)?;
    // SAFETY: the clipboard is open on this thread; the data handle is only
    // read while locked and is not freed (the clipboard owns it).
    unsafe {
        if IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT.0)).is_err() {
            return Ok(None);
        }
        let Ok(h) = GetClipboardData(u32::from(CF_UNICODETEXT.0)) else {
            return Ok(None);
        };
        let hg = HGLOBAL(h.0);
        let p = GlobalLock(hg) as *const u16;
        if p.is_null() {
            return Ok(None);
        }
        let units = GlobalSize(hg) / 2;
        let text = from_wide(std::slice::from_raw_parts(p, units));
        let _ = GlobalUnlock(hg);
        Ok(Some(text))
    }
}

/// Copy `units` into a new movable global block (for SetClipboardData).
fn global_copy(bytes: &[u8]) -> ToolResult<HGLOBAL> {
    // SAFETY: allocates, fills and unlocks a block of exactly bytes.len().
    unsafe {
        let hg = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1))
            .map_err(|e| ToolError::platform(format!("Out of memory for the clipboard: {e}")))?;
        let p = GlobalLock(hg) as *mut u8;
        if p.is_null() {
            let _ = GlobalFree(Some(hg));
            return Err(ToolError::platform("Could not lock clipboard memory."));
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        let _ = GlobalUnlock(hg);
        Ok(hg)
    }
}

fn put(format: u32, bytes: &[u8]) -> ToolResult<()> {
    let hg = global_copy(bytes)?;
    // SAFETY: on success the clipboard owns the block; on failure we free it.
    unsafe {
        if SetClipboardData(format, Some(HANDLE(hg.0))).is_err() {
            let _ = GlobalFree(Some(hg));
            return Err(ToolError::platform(
                "Windows did not accept the clipboard data.",
            ));
        }
    }
    Ok(())
}

pub fn set_text(text: &str) -> ToolResult<()> {
    // A clipboard owner window is needed for SetClipboardData to stick; a
    // message-only window made and destroyed on this thread will do.
    // SAFETY: the window is destroyed below on the same thread.
    let owner = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR::null(),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )
    }
    .map_err(|e| ToolError::platform(format!("Could not create a clipboard owner: {e}")))?;
    let result = (|| {
        let _open = open(Some(owner))?;
        // SAFETY: the clipboard is open on this thread.
        unsafe { EmptyClipboard() }
            .map_err(|e| ToolError::platform(format!("Could not empty the clipboard: {e}")))?;
        let units = wide(text);
        let bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
        put(u32::from(CF_UNICODETEXT.0), &bytes)?;
        for name in PRIVATE_FORMATS {
            let wname = wide(name);
            // SAFETY: registers (or looks up) a named format.
            let id = unsafe { RegisterClipboardFormatW(PCWSTR(wname.as_ptr())) };
            if id != 0 {
                // A DWORD 0 means "no" for the history and cloud formats; the
                // monitor-exclusion format only needs to be present.
                let _ = put(id, &0u32.to_le_bytes());
            }
        }
        Ok(())
    })();
    // SAFETY: created above on this thread.
    unsafe {
        let _ = DestroyWindow(owner);
    }
    result
}
