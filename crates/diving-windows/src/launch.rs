//! Starting programs, documents, folders and URIs the way the Start menu
//! does (ShellExecuteEx), on a short-lived STA thread as the shell expects.

use crate::cmdline::join_args;
use crate::util::{Handle, wide};
use diving_core::error::{ErrorCode, ToolError, ToolResult};
use diving_core::platform::{LaunchRequest, Launched};
use std::sync::mpsc;
use std::time::Duration;
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, WIN32_ERROR,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Threading::GetProcessId;
use windows::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::PCWSTR;

const ERROR_PATH_NOT_FOUND: u32 = 3;
const ERROR_ELEVATION_REQUIRED: u32 = 740;
const ERROR_NO_ASSOCIATION: u32 = 1155;

fn shell_execute(target: &str, params: &str, cwd: Option<&str>) -> ToolResult<Launched> {
    let file = wide(target);
    let params_w = wide(params);
    let cwd_w = cwd.map(wide);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: if params.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR(params_w.as_ptr())
        },
        lpDirectory: cwd_w
            .as_ref()
            .map_or(PCWSTR::null(), |c| PCWSTR(c.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: every string outlives the call; the process handle (if any)
    // is closed by the wrapper.
    match unsafe { ShellExecuteExW(&mut info) } {
        Ok(()) => {
            let pid = if info.hProcess.is_invalid() {
                None
            } else {
                let h = Handle(info.hProcess);
                // SAFETY: a valid process handle.
                Some(unsafe { GetProcessId(h.raw()) }).filter(|p| *p != 0)
            };
            Ok(Launched { pid })
        }
        Err(e) => {
            let code = WIN32_ERROR::from_error(&e).map_or(0, |w| w.0);
            Err(match code {
                c if c == ERROR_FILE_NOT_FOUND.0 || c == ERROR_PATH_NOT_FOUND => {
                    ToolError::not_found(format!("Windows could not find \"{target}\"."))
                        .with_recovery("Check the name or give the full path.")
                }
                ERROR_NO_ASSOCIATION => {
                    ToolError::not_found(format!("No app is set up to open \"{target}\"."))
                }
                c if c == ERROR_CANCELLED.0 => ToolError::new(
                    ErrorCode::DeclinedByUser,
                    "The user cancelled the start (for example at an administrator prompt).",
                ),
                ERROR_ELEVATION_REQUIRED => ToolError::new(
                    ErrorCode::TargetElevated,
                    format!("\"{target}\" needs administrator rights."),
                ),
                c if c == ERROR_ACCESS_DENIED.0 => ToolError::new(
                    ErrorCode::DeniedByPolicy,
                    format!("Windows denied access to \"{target}\"."),
                ),
                _ => crate::util::win_error(&format!("Starting \"{target}\""), &e),
            })
        }
    }
}

pub fn launch(req: &LaunchRequest) -> ToolResult<Launched> {
    let target = req.target.trim().to_string();
    if target.is_empty() {
        return Err(ToolError::invalid(
            "Name the program, file, folder or URL to open.",
        ));
    }
    let params = join_args(&req.args);
    let cwd = req.cwd.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("diving-launch".into())
        .spawn(move || {
            // SAFETY: the shell wants an STA; it is left again before the
            // thread ends.
            let inited =
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }
                    .is_ok();
            let r = shell_execute(&target, &params, cwd.as_deref());
            if inited {
                // SAFETY: matches the successful CoInitializeEx.
                unsafe { CoUninitialize() };
            }
            let _ = tx.send(r);
        })
        .map_err(|e| ToolError::platform(format!("Could not start the launcher: {e}")))?;
    rx.recv_timeout(Duration::from_secs(30))
        .unwrap_or_else(|_| {
            Err(
                ToolError::new(ErrorCode::Timeout, "Windows took too long to start it.")
                    .with_recovery("It may still open; list windows in a moment."),
            )
        })
}
