//! A short text in named shared memory, readable by every Diving process of
//! this session (who holds the desktop, why everything is stopped). Purely
//! informational: a torn read shows a garbled name, never unsafe state.

use crate::util::{Handle, wide};
use diving_core::error::{ToolError, ToolResult};
use std::sync::atomic::{AtomicU32, Ordering};
use windows::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
    PAGE_READWRITE, UnmapViewOfFile,
};
use windows::core::PCWSTR;

/// UTF-16 units of text kept (plus a length word in front).
const CAPACITY: usize = 256;
const BYTES: usize = 4 + CAPACITY * 2;

pub struct SharedText {
    _map: Handle,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
}

// SAFETY: the view is process-wide shared memory; all access goes through
// atomic length updates and plain copies of plain data.
unsafe impl Send for SharedText {}
// SAFETY: as above.
unsafe impl Sync for SharedText {}

impl SharedText {
    pub fn open(name: &str) -> ToolResult<SharedText> {
        let wname = wide(name);
        // SAFETY: a pagefile-backed mapping; the name is NUL-terminated.
        let map = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                None,
                PAGE_READWRITE,
                0,
                BYTES as u32,
                PCWSTR(wname.as_ptr()),
            )
        }
        .map_err(|e| ToolError::platform(format!("Could not open {name}: {e}")))?;
        let map = Handle(map);
        // SAFETY: maps the whole (small) mapping created above.
        let view = unsafe { MapViewOfFile(map.raw(), FILE_MAP_ALL_ACCESS, 0, 0, BYTES) };
        if view.Value.is_null() {
            return Err(ToolError::platform(format!("Could not map {name}.")));
        }
        Ok(SharedText { _map: map, view })
    }

    fn len_word(&self) -> &AtomicU32 {
        // SAFETY: the view is at least BYTES long and page-aligned.
        unsafe { &*(self.view.Value as *const AtomicU32) }
    }

    fn units(&self) -> *mut u16 {
        // SAFETY: the text area follows the 4-byte length word.
        unsafe { (self.view.Value as *mut u8).add(4) as *mut u16 }
    }

    pub fn write(&self, text: &str) {
        let units: Vec<u16> = text.encode_utf16().take(CAPACITY).collect();
        self.len_word().store(0, Ordering::SeqCst);
        // SAFETY: at most CAPACITY units are copied into a CAPACITY-unit area.
        unsafe {
            std::ptr::copy_nonoverlapping(units.as_ptr(), self.units(), units.len());
        }
        self.len_word().store(units.len() as u32, Ordering::SeqCst);
    }

    pub fn read(&self) -> String {
        let n = (self.len_word().load(Ordering::SeqCst) as usize).min(CAPACITY);
        let mut buf = vec![0u16; n];
        // SAFETY: n is clamped to the area's capacity.
        unsafe {
            std::ptr::copy_nonoverlapping(self.units(), buf.as_mut_ptr(), n);
        }
        String::from_utf16_lossy(&buf)
    }
}

impl Drop for SharedText {
    fn drop(&mut self) {
        // SAFETY: the view was mapped in `open` and is unmapped once.
        unsafe {
            let _ = UnmapViewOfFile(self.view);
        }
    }
}
