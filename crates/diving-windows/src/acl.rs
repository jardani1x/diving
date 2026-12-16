//! Files only the current user may open, such as the HTTP token.

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree, WIN32_ERROR};
use windows::Win32::Security::Authorization::{
    EXPLICIT_ACCESS_W, GetNamedSecurityInfoW, SE_FILE_OBJECT, SET_ACCESS, SetEntriesInAclW,
    SetNamedSecurityInfoW, TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
};
use windows::Win32::Security::{
    ACL, ACL_SIZE_INFORMATION, AclSizeInformation, DACL_SECURITY_INFORMATION, GetAclInformation,
    GetTokenInformation, NO_INHERITANCE, OBJECT_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows::Win32::Storage::FileSystem::FILE_ALL_ACCESS;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{PCWSTR, PWSTR};

use crate::util::Handle;

fn wide_path(path: &Path) -> Vec<u16> {
    OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn win32(e: WIN32_ERROR) -> io::Error {
    io::Error::from_raw_os_error(e.0 as i32)
}

/// Replace the file's permissions with a single entry: full access for the
/// current user. Inherited entries (other users, groups) are removed.
pub fn restrict_to_current_user(path: &Path) -> io::Result<()> {
    let mut token = HANDLE::default();
    // SAFETY: opens this process's own token for reading.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }
        .map_err(io::Error::other)?;
    let token = Handle(token);
    let mut len = 0u32;
    // SAFETY: asks only for the size the user information needs; this call
    // fails by design.
    let _ = unsafe { GetTokenInformation(token.raw(), TokenUser, None, 0, &mut len) };
    // u64 words keep the TOKEN_USER structure aligned.
    let mut buf = vec![0u64; (len as usize).div_ceil(8).max(1)];
    // SAFETY: the buffer holds at least `len` bytes and is 8-byte aligned.
    unsafe {
        GetTokenInformation(
            token.raw(),
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            len,
            &mut len,
        )
    }
    .map_err(io::Error::other)?;
    // SAFETY: GetTokenInformation(TokenUser) wrote a TOKEN_USER at the start
    // of `buf`; its SID points into `buf`, which outlives every use below.
    let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let entry = EXPLICIT_ACCESS_W {
        grfAccessPermissions: FILE_ALL_ACCESS.0,
        grfAccessMode: SET_ACCESS,
        grfInheritance: NO_INHERITANCE,
        Trustee: TRUSTEE_W {
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_USER,
            ptstrName: PWSTR(sid.0.cast()),
            ..Default::default()
        },
    };
    let mut acl: *mut ACL = std::ptr::null_mut();
    // SAFETY: one entry whose SID lives in `buf`; the new ACL is freed below.
    let e = unsafe { SetEntriesInAclW(Some(&[entry]), None, &mut acl) };
    if e != ERROR_SUCCESS {
        return Err(win32(e));
    }
    let name = wide_path(path);
    let info = OBJECT_SECURITY_INFORMATION(
        DACL_SECURITY_INFORMATION.0 | PROTECTED_DACL_SECURITY_INFORMATION.0,
    );
    // SAFETY: a NUL-terminated path and the ACL built above.
    let e = unsafe {
        SetNamedSecurityInfoW(
            PCWSTR(name.as_ptr()),
            SE_FILE_OBJECT,
            info,
            None,
            None,
            Some(acl),
            None,
        )
    };
    // SAFETY: frees the ACL that SetEntriesInAclW allocated.
    unsafe {
        LocalFree(Some(HLOCAL(acl.cast())));
    }
    if e != ERROR_SUCCESS {
        return Err(win32(e));
    }
    Ok(())
}

/// How many entries the file's permission list has.
pub fn acl_entry_count(path: &Path) -> io::Result<u32> {
    let name = wide_path(path);
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: out pointers to locals; the descriptor is freed below.
    let e = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(name.as_ptr()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut dacl),
            None,
            &mut sd,
        )
    };
    if e != ERROR_SUCCESS {
        return Err(win32(e));
    }
    let mut info = ACL_SIZE_INFORMATION::default();
    // SAFETY: `dacl` points into `sd`, which stays alive until LocalFree.
    let r = unsafe {
        GetAclInformation(
            dacl,
            (&mut info as *mut ACL_SIZE_INFORMATION).cast(),
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    };
    // SAFETY: frees the descriptor GetNamedSecurityInfoW allocated.
    unsafe {
        LocalFree(Some(HLOCAL(sd.0)));
    }
    r.map_err(io::Error::other)?;
    Ok(info.AceCount)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_current_user_keeps_access() {
        let path = std::env::temp_dir().join(format!("diving-acl-{}.txt", std::process::id()));
        std::fs::write(&path, "secret").unwrap();
        let before = acl_entry_count(&path).unwrap();
        restrict_to_current_user(&path).unwrap();
        let after = acl_entry_count(&path).unwrap();
        println!("permission entries: {before} before, {after} after");
        assert_eq!(after, 1);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "secret");
        std::fs::remove_file(&path).unwrap();
    }
}
