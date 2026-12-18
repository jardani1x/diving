//! API keys for the built-in agent (`diving run`): kept in Windows
//! Credential Manager as generic credentials of the current user, saved for
//! this user on this computer only (`CRED_PERSIST_LOCAL_MACHINE`), and read
//! from the console without showing them.
//!
//! A key is stored as UTF-16 text, as Credential Manager's own "Add a
//! generic credential" stores a password, so a key added there by hand
//! works too.

use std::io::{self, BufRead};

use windows::Win32::Foundation::ERROR_NOT_FOUND;
use windows::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW,
    CredWriteW,
};
use windows::Win32::System::Console::{
    CONSOLE_MODE, ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode,
};
use windows::core::{PCWSTR, PWSTR};

use crate::util::wide;

/// The longest secret Credential Manager keeps: `CRED_MAX_CREDENTIAL_BLOB_SIZE`
/// (5 * 512 bytes) of UTF-16.
pub const MAX_SECRET_CHARS: usize = 5 * 512 / 2;

/// The secret saved under `target`, or None when there is none.
pub fn read(target: &str) -> Result<Option<String>, String> {
    let name = wide(target);
    let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: `name` is NUL-terminated and outlives the call; on success
    // `cred` points to a buffer that CredFree releases below.
    let read = unsafe { CredReadW(PCWSTR(name.as_ptr()), CRED_TYPE_GENERIC, None, &mut cred) };
    if let Err(e) = read {
        if e.code() == ERROR_NOT_FOUND.to_hresult() {
            return Ok(None);
        }
        return Err(format!("cannot read the saved key {target}: {e}"));
    }
    // SAFETY: CredReadW succeeded, so `cred` is a valid CREDENTIALW whose
    // blob is `CredentialBlobSize` bytes long (or null when empty).
    let text = unsafe {
        let c = &*cred;
        let bytes: &[u8] = if c.CredentialBlob.is_null() || c.CredentialBlobSize == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize)
        };
        let text = decode(bytes);
        CredFree(cred as *const core::ffi::c_void);
        text
    };
    match text {
        Some(t) => Ok(Some(t)),
        None => Err(format!(
            "the key saved as {target} is not text: save it again with `diving config set-key`"
        )),
    }
}

/// Save `secret` under `target` (replacing what was saved there), for the
/// current user on this computer.
pub fn write(target: &str, user: &str, secret: &str) -> Result<(), String> {
    if secret.encode_utf16().count() > MAX_SECRET_CHARS {
        return Err(format!(
            "the key is longer than Windows keeps ({MAX_SECRET_CHARS} characters)"
        ));
    }
    let mut name = wide(target);
    let mut user = wide(user);
    let mut blob: Vec<u8> = secret.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let cred = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(name.as_mut_ptr()),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        UserName: PWSTR(user.as_mut_ptr()),
        ..Default::default()
    };
    // SAFETY: every pointer in `cred` points into a buffer that lives until
    // after the call.
    let written = unsafe { CredWriteW(&cred, 0) };
    // Do not leave the key in freed memory longer than needed.
    blob.iter_mut().for_each(|b| *b = 0);
    written.map_err(|e| format!("cannot save the key as {target}: {e}"))
}

/// Delete what is saved under `target`; whether there was something.
pub fn delete(target: &str) -> Result<bool, String> {
    let name = wide(target);
    // SAFETY: `name` is NUL-terminated and outlives the call.
    match unsafe { CredDeleteW(PCWSTR(name.as_ptr()), CRED_TYPE_GENERIC, None) } {
        Ok(()) => Ok(true),
        Err(e) if e.code() == ERROR_NOT_FOUND.to_hresult() => Ok(false),
        Err(e) => Err(format!("cannot delete the saved key {target}: {e}")),
    }
}

/// A key as Credential Manager stores a password: UTF-16LE. None when it
/// is not text.
fn decode(bytes: &[u8]) -> Option<String> {
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|p| u16::from_le_bytes([p[0], p[1]]))
        .collect();
    let text = String::from_utf16(&units).ok()?;
    let text = text.trim().to_string();
    (!text.chars().any(char::is_control)).then_some(text)
}

/// One line from standard input, without showing what is typed when it is
/// a console (a key pasted there stays off the screen). Echo comes back on
/// before this returns, also when reading fails.
pub fn read_hidden_line() -> io::Result<String> {
    // SAFETY: plain calls on the process's standard input handle.
    let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) }.ok();
    let mut mode = CONSOLE_MODE(0);
    let console = handle
        .filter(|h| unsafe { GetConsoleMode(*h, &mut mode) }.is_ok())
        .filter(|h| unsafe { SetConsoleMode(*h, mode & !ENABLE_ECHO_INPUT) }.is_ok());
    let mut line = String::new();
    let read = io::stdin().lock().read_line(&mut line);
    if let Some(h) = console {
        // SAFETY: restores the mode read above on the same handle.
        let _ = unsafe { SetConsoleMode(h, mode) };
        // The Enter key was not echoed either.
        eprintln!();
    }
    read?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_round_trip_through_credential_manager() {
        let target = format!(
            "Diving/test-{}-{}",
            std::process::id(),
            diving_core::audit::random_hex(4)
        );
        assert_eq!(read(&target).unwrap(), None);
        write(&target, "diving", "sk-test-é-123").unwrap();
        assert_eq!(read(&target).unwrap().as_deref(), Some("sk-test-é-123"));
        write(&target, "diving", "sk-second").unwrap();
        assert_eq!(read(&target).unwrap().as_deref(), Some("sk-second"));
        assert!(delete(&target).unwrap());
        assert!(!delete(&target).unwrap());
        assert_eq!(read(&target).unwrap(), None);
        let long = "x".repeat(MAX_SECRET_CHARS + 1);
        assert!(
            write(&target, "diving", &long)
                .unwrap_err()
                .contains("longer")
        );
    }

    #[test]
    fn stored_keys_decode_as_utf16_text_only() {
        let utf16: Vec<u8> = " key\n".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(decode(&utf16).as_deref(), Some("key"));
        assert_eq!(decode(b"abc"), None, "odd length");
        let control: Vec<u8> = "a\u{1}b"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(decode(&control), None);
    }
}
