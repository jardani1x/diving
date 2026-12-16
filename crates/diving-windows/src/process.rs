//! Facts about processes: executable name, integrity level, loaded modules.

use crate::util::{Handle, from_wide};
use windows::Win32::Foundation::{HANDLE, HMODULE};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
    TOKEN_QUERY, TokenIntegrityLevel,
};
use windows::Win32::System::ProcessStatus::{
    EnumProcessModulesEx, GetModuleBaseNameW, LIST_MODULES_ALL,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
    QueryFullProcessImageNameW,
};
use windows::core::PWSTR;

/// Mandatory integrity levels (the last sub-authority of the label SID).
pub const IL_MEDIUM: u32 = 0x2000;
pub const IL_HIGH: u32 = 0x3000;

fn open(
    pid: u32,
    access: windows::Win32::System::Threading::PROCESS_ACCESS_RIGHTS,
) -> Option<Handle> {
    if pid == 0 {
        return None;
    }
    // SAFETY: plain call; the handle is owned by the returned wrapper.
    unsafe { OpenProcess(access, false, pid) }.ok().map(Handle)
}

/// The executable file name ("notepad.exe"), or None when the process cannot
/// be opened (protected processes, or it has exited).
pub fn image_name(pid: u32) -> Option<String> {
    let h = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: buf has `len` u16 slots; the call writes at most that many.
    unsafe {
        QueryFullProcessImageNameW(
            h.raw(),
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    }
    .ok()?;
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    path.rsplit(['\\', '/']).next().map(str::to_string)
}

fn token_integrity(process: HANDLE) -> Option<u32> {
    let mut token = HANDLE::default();
    // SAFETY: out pointer valid; the token handle is wrapped right after.
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.ok()?;
    let token = Handle(token);
    let mut needed = 0u32;
    // SAFETY: size query with no buffer.
    let _ = unsafe { GetTokenInformation(token.raw(), TokenIntegrityLevel, None, 0, &mut needed) };
    if needed == 0 || needed > 4096 {
        return None;
    }
    // u64 storage keeps the buffer aligned for TOKEN_MANDATORY_LABEL.
    let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
    // SAFETY: buf holds at least `needed` bytes.
    unsafe {
        GetTokenInformation(
            token.raw(),
            TokenIntegrityLevel,
            Some(buf.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )
    }
    .ok()?;
    // SAFETY: the buffer now starts with a TOKEN_MANDATORY_LABEL whose SID
    // points inside the same buffer, alive until the end of this function.
    unsafe {
        let label = &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL);
        let sid = label.Label.Sid;
        if sid.0.is_null() {
            return None;
        }
        let count = *GetSidSubAuthorityCount(sid);
        if count == 0 {
            return None;
        }
        Some(*GetSidSubAuthority(sid, u32::from(count) - 1))
    }
}

/// The integrity level of a process, or None when its token cannot be read.
pub fn integrity(pid: u32) -> Option<u32> {
    let h = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    token_integrity(h.raw())
}

/// This process's integrity level.
pub fn own_integrity() -> u32 {
    // SAFETY: the pseudo-handle needs no closing.
    token_integrity(unsafe { GetCurrentProcess() }).unwrap_or(IL_MEDIUM)
}

/// Whether Windows would block input from this process to `pid` (UIPI).
/// A process whose level cannot be read is treated as higher: that is
/// what an elevated process looks like from a normal one.
pub fn is_higher(pid: u32, own_il: u32, own_pid: u32) -> bool {
    if pid == own_pid || pid == 0 {
        return false;
    }
    match integrity(pid) {
        Some(il) => il > own_il,
        None => true,
    }
}

/// Lower-case file names of the modules loaded in a process (empty when it
/// cannot be inspected, e.g. it runs elevated).
pub fn modules(pid: u32) -> Vec<String> {
    let Some(h) = open(pid, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ) else {
        return Vec::new();
    };
    let mut mods = vec![HMODULE::default(); 1024];
    let mut needed = 0u32;
    // SAFETY: the array holds `cb` bytes of HMODULE slots.
    let ok = unsafe {
        EnumProcessModulesEx(
            h.raw(),
            mods.as_mut_ptr(),
            (mods.len() * size_of::<HMODULE>()) as u32,
            &mut needed,
            LIST_MODULES_ALL,
        )
    };
    if ok.is_err() {
        return Vec::new();
    }
    let n = (needed as usize / size_of::<HMODULE>()).min(mods.len());
    let mut names = Vec::with_capacity(n);
    let mut buf = [0u16; 260];
    for m in &mods[..n] {
        // SAFETY: buf is a valid output slice.
        let len = unsafe { GetModuleBaseNameW(h.raw(), Some(*m), &mut buf) } as usize;
        if len > 0 {
            names.push(from_wide(&buf[..len]).to_lowercase());
        }
    }
    names
}
