//! What the input desktop currently is: the user's normal desktop, the
//! lock screen, or a secure desktop (UAC prompt, Ctrl+Alt+Del screen).
//! Diving neither sees nor acts on the last two.

use crate::util::from_wide;
use diving_core::platform::DesktopState;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::RemoteDesktop::{
    WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK, WTSFreeMemory,
    WTSINFOEXW, WTSQuerySessionInformationW, WTSSessionInfoEx,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, GetUserObjectInformationW,
    OpenInputDesktop, UOI_NAME,
};
use windows::core::PWSTR;

/// Whether this session is locked (Windows 10 and later report this
/// correctly; Windows 7 had the flag reversed, and is not supported).
fn session_locked() -> bool {
    let mut buf = PWSTR::null();
    let mut len = 0u32;
    // SAFETY: the buffer is allocated by WTS and freed below; it holds a
    // WTSINFOEXW when the call succeeds with enough bytes.
    unsafe {
        if WTSQuerySessionInformationW(
            Some(WTS_CURRENT_SERVER_HANDLE),
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buf,
            &mut len,
        )
        .is_err()
            || buf.is_null()
        {
            return false;
        }
        let mut locked = false;
        if len as usize >= size_of::<WTSINFOEXW>() {
            let info = &*(buf.0 as *const WTSINFOEXW);
            if info.Level == 1 {
                locked = info.Data.WTSInfoExLevel1.SessionFlags as u32 == WTS_SESSIONSTATE_LOCK;
            }
        }
        WTSFreeMemory(buf.0.cast());
        locked
    }
}

/// The name of the desktop receiving input, or None when this process may
/// not open it (which is what a secure desktop looks like).
fn input_desktop_name() -> Option<String> {
    // SAFETY: the desktop handle is closed below; the buffer outlives the call.
    unsafe {
        let desk = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS).ok()?;
        let mut buf = [0u16; 64];
        let mut needed = 0u32;
        let name = GetUserObjectInformationW(
            HANDLE(desk.0),
            UOI_NAME,
            Some(buf.as_mut_ptr().cast()),
            (buf.len() * 2) as u32,
            Some(&mut needed),
        )
        .ok()
        .map(|()| from_wide(&buf));
        let _ = CloseDesktop(desk);
        name
    }
}

pub fn state() -> DesktopState {
    if session_locked() {
        return DesktopState::Locked;
    }
    match input_desktop_name() {
        Some(name) if name.eq_ignore_ascii_case("Default") => DesktopState::Normal,
        _ => DesktopState::Secure,
    }
}
