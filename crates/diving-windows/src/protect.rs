//! Data only this Windows user can seal: DPAPI (`CryptProtectData`).
//!
//! Diving seals the settings the user last accepted, so an agent that can
//! only type and click cannot write a record that Diving would trust:
//! making a sealed blob takes a program running as the user, which
//! Diving's policy guards (terminals and shells ask first).

use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows::core::w;

/// Ties a blob to its purpose: a blob sealed for anything else does not
/// open here.
const ENTROPY: &[u8] = b"Diving.AcceptedSettings.v1";

fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    }
}

/// Copy DPAPI's output and free it.
///
/// SAFETY: `out` must be a blob DPAPI filled in (LocalAlloc'd).
unsafe fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    // SAFETY: per the contract, `pbData` points to `cbData` bytes.
    let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
    // SAFETY: DPAPI allocated it with LocalAlloc; freed once.
    unsafe {
        LocalFree(Some(HLOCAL(out.pbData.cast())));
    }
    v
}

pub fn seal(data: &[u8]) -> Result<Vec<u8>, String> {
    let input = blob(data);
    let entropy = blob(ENTROPY);
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: the input blobs point to live slices for the call; `out` is
    // filled in by DPAPI on success.
    unsafe {
        CryptProtectData(
            &input,
            w!("Diving accepted settings"),
            Some(&entropy),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    }
    .map_err(|e| format!("cannot seal the accepted settings: {}", e.message()))?;
    // SAFETY: filled in by CryptProtectData above.
    Ok(unsafe { take(out) })
}

/// The data, if `sealed` was sealed by [`seal`] for this Windows user.
pub fn unseal(sealed: &[u8]) -> Option<Vec<u8>> {
    if sealed.is_empty() || sealed.len() > u32::MAX as usize {
        return None;
    }
    let input = blob(sealed);
    let entropy = blob(ENTROPY);
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: as in `seal`; the description is not asked for.
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            Some(&entropy),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    }
    .ok()?;
    // SAFETY: filled in by CryptUnprotectData above.
    Some(unsafe { take(out) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_data_opens_only_unchanged() {
        let sealed = seal(b"profile = assist").unwrap();
        assert_ne!(&sealed[..], b"profile = assist");
        assert_eq!(unseal(&sealed).unwrap(), b"profile = assist");
        let mut bad = sealed.clone();
        let last = bad.len() - 1;
        bad[last] ^= 1;
        assert_eq!(unseal(&bad), None);
        assert_eq!(unseal(b"profile = autonomous"), None);
        assert_eq!(unseal(&[]), None);
    }
}
