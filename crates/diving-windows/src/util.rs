//! Small conversions and RAII wrappers shared by the Windows modules.

use diving_core::error::{ErrorCode, ToolError};
use diving_core::geometry::{Point, Rect};
use diving_core::platform::WindowId;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, POINT, RECT};

/// A NUL-terminated UTF-16 copy of `s`.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// The text up to the first NUL (or the whole buffer).
pub fn from_wide(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

pub fn to_hwnd(id: WindowId) -> HWND {
    HWND(id as isize as *mut core::ffi::c_void)
}

pub fn window_id(h: HWND) -> WindowId {
    h.0 as isize as i64
}

pub fn rect_of(r: &RECT) -> Rect {
    Rect::from_ltrb(r.left, r.top, r.right, r.bottom)
}

pub fn point_of(p: POINT) -> Point {
    Point::new(p.x, p.y)
}

pub fn to_point(p: Point) -> POINT {
    POINT { x: p.x, y: p.y }
}

/// A platform error naming what failed, with the Windows message.
pub fn win_error(what: &str, e: &windows::core::Error) -> ToolError {
    let msg = e.message();
    let msg = msg.trim().trim_end_matches('.');
    if msg.is_empty() {
        ToolError::platform(format!("{what} failed ({:#010x}).", e.code().0))
    } else {
        ToolError::platform(format!("{what} failed: {msg} ({:#010x}).", e.code().0))
    }
}

/// Like [`win_error`] but with a chosen error code.
pub fn win_error_code(code: ErrorCode, what: &str, e: &windows::core::Error) -> ToolError {
    let mut err = win_error(what, e);
    err.code = code;
    err
}

/// A kernel handle closed on drop.
pub struct Handle(pub HANDLE);

impl Handle {
    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            // SAFETY: the handle is owned by this wrapper and closed once.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

// SAFETY: kernel handles are process-wide values usable from any thread.
unsafe impl Send for Handle {}
// SAFETY: as above; the wrapper never mutates the handle.
unsafe impl Sync for Handle {}

/// Milliseconds since an arbitrary process-wide epoch, for cheap timestamps
/// shared between threads.
pub fn now_ms() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_round_trip() {
        let w = wide("Héllo 😀");
        assert_eq!(*w.last().unwrap(), 0);
        assert_eq!(from_wide(&w), "Héllo 😀");
        assert_eq!(from_wide(&[0x41, 0x42]), "AB");
    }

    #[test]
    fn hwnd_round_trip() {
        for id in [0i64, 1, 0x1234_5678, -3] {
            assert_eq!(window_id(to_hwnd(id)), id);
        }
    }
}
