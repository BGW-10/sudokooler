//! Win32 elevation and installer launch helpers for the tray.

#[path = "../../winutil.rs"]
mod shared;
pub use shared::{OwnedHandle, to_wide_null};

use anyhow::{Context, Result, bail};
use std::ffi::c_void;
use std::path::PathBuf;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::PCWSTR;

/// Returns `true` when the current process token has elevated Administrator privileges.
pub fn is_elevated() -> bool {
    let mut token = HANDLE::default();
    // SAFETY: `GetCurrentProcess` returns a pseudo-handle; `token` is wrapped in `OwnedHandle`.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.is_err() {
        return false;
    }
    let _token_guard = OwnedHandle(token);

    let mut elevation = TOKEN_ELEVATION::default();
    let mut returned_len = 0u32;
    // SAFETY: `token` is valid for `TOKEN_QUERY`; `elevation` matches `TokenElevation` size.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some((&raw mut elevation).cast::<c_void>()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned_len,
        )
    }
    .is_ok();

    ok && elevation.TokenIsElevated != 0
}

/// Relaunches the current executable with UAC elevation (`runas`) and `--replace`.
pub fn relaunch_elevated() -> Result<bool> {
    let exe = std::env::current_exe().context("cannot determine current executable path")?;
    let verb = to_wide_null("runas");
    let file = to_wide_null(&exe.to_string_lossy());
    let params = to_wide_null("--replace");
    let dir = exe.parent().map(|p| to_wide_null(&p.to_string_lossy()));
    let dir_ptr = match dir.as_ref() {
        Some(d) => PCWSTR(d.as_ptr()),
        None => PCWSTR::null(),
    };

    // SAFETY: `verb`, `file`, `params`, and `dir` are NUL-terminated UTF-16 strings.
    let res = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR(params.as_ptr()),
            dir_ptr,
            SW_SHOWNORMAL,
        )
    };
    // Win32 `ShellExecuteW` returns an `HINSTANCE` > 32 on success.
    Ok((res.0 as isize) > 32)
}

/// Locates `<exe_dir>\installer\PawnIO_setup.exe` when running from an installed or portable bundle.
pub fn find_bundled_pawnio_installer() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let candidate = dir.join("installer").join("PawnIO_setup.exe");
    if candidate.is_file() {
        Some(candidate)
    } else {
        None
    }
}

/// Launches the bundled `PawnIO_setup.exe` if present, or opens `https://pawnio.eu/`.
pub fn launch_pawnio_setup_or_website() -> Result<()> {
    let target = match find_bundled_pawnio_installer() {
        Some(path) => path.to_string_lossy().into_owned(),
        None => "https://pawnio.eu/".to_owned(),
    };
    let verb = to_wide_null("open");
    let file = to_wide_null(&target);

    // SAFETY: `verb` and `file` are NUL-terminated UTF-16 strings.
    let res = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (res.0 as isize) <= 32 {
        bail!("failed to launch '{target}'");
    }
    Ok(())
}
