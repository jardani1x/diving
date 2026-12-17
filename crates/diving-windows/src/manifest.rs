//! The application manifest embedded in an executable, for diagnostics and
//! for the test that `diving.exe` has one (Common Controls 6 and per-monitor
//! DPI awareness depend on it).

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{
    FindResourceW, LOAD_LIBRARY_AS_DATAFILE, LOAD_LIBRARY_AS_IMAGE_RESOURCE, LoadLibraryExW,
    LoadResource, LockResource, SizeofResource,
};
use windows::Win32::UI::WindowsAndMessaging::RT_MANIFEST;
use windows::core::PCWSTR;

/// Resource id of the manifest Windows applies when it starts a program
/// (`CREATEPROCESS_MANIFEST_RESOURCE_ID`).
const PROCESS_MANIFEST: u16 = 1;

/// The XML of the manifest Windows applies when it starts `exe`, if any.
pub fn embedded_manifest(exe: &Path) -> Option<String> {
    let path: Vec<u16> = OsStr::new(exe)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: the file is mapped as data only, so nothing in it runs.
    let module = unsafe {
        LoadLibraryExW(
            PCWSTR(path.as_ptr()),
            None,
            LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE,
        )
    }
    .ok()?;
    // SAFETY: `module` stays mapped until FreeLibrary below.
    let text = unsafe { read_manifest(module) };
    // SAFETY: the module was loaded above and nothing borrows from it now.
    let _ = unsafe { FreeLibrary(module) };
    text
}

/// # Safety
/// `module` must be a loaded module, mapped until this returns.
unsafe fn read_manifest(module: HMODULE) -> Option<String> {
    // SAFETY: every pointer comes from the call before it, and the bytes are
    // copied out before returning.
    unsafe {
        let found = FindResourceW(
            Some(module),
            PCWSTR(PROCESS_MANIFEST as usize as *const u16),
            RT_MANIFEST,
        );
        if found.0.is_null() {
            return None;
        }
        let size = SizeofResource(Some(module), found) as usize;
        let data = LoadResource(Some(module), found).ok()?;
        let ptr = LockResource(data) as *const u8;
        if ptr.is_null() || size == 0 {
            return None;
        }
        let bytes = std::slice::from_raw_parts(ptr, size);
        Some(String::from_utf8_lossy(bytes).into_owned())
    }
}
