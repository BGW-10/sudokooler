//! Windows Task Scheduler startup registration, elevation, and PawnIO installer helpers.

use std::path::Path;

/// Scheduled Task name used by both `sudokooler-tray` and the Windows installer.
pub const TASK_NAME: &str = "sudokooler";

/// Escapes XML special characters so arbitrary install paths stay valid in Task Scheduler XML.
fn escape_xml(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Extracts the parent directory of a Windows path string.
///
/// Splits explicitly on both `\` and `/` instead of `Path::parent()` so unit tests pass on
/// Linux hosts and drive roots like `C:\` retain their trailing backslash.
fn windows_parent_dir(path: &str) -> &str {
    match path.rfind(['\\', '/']) {
        Some(idx) if idx == 2 && path.as_bytes().get(1) == Some(&b':') => &path[..=idx],
        Some(idx) => &path[..idx],
        None => "",
    }
}

/// Builds a Task Scheduler 1.2 XML definition that launches `exe_path` at user logon
/// with `HighestAvailable` privileges in the interactive session (so the tray icon is visible).
pub fn build_task_xml(exe_path: &Path) -> String {
    let exe_raw = exe_path.to_string_lossy();
    let exe_escaped = escape_xml(&exe_raw);
    let workdir_escaped = escape_xml(windows_parent_dir(&exe_raw));

    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe_escaped}</Command>
      <WorkingDirectory>{workdir_escaped}</WorkingDirectory>
    </Exec>
  </Actions>
</Task>
"#
    )
}

#[cfg(windows)]
mod win32 {
    use std::ffi::c_void;
    use std::fs;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use anyhow::{Context, Result, bail};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::PCWSTR;

    use crate::winutil::{OwnedHandle, to_wide_null};

    use super::{TASK_NAME, build_task_xml};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// Returns `true` when the `sudokooler` logon Scheduled Task is currently registered.
    pub fn is_startup_enabled() -> bool {
        Command::new("schtasks.exe")
            .args(["/Query", "/TN", TASK_NAME])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .is_ok_and(|out| out.status.success())
    }

    /// Creates or deletes the `sudokooler` logon Scheduled Task via `schtasks.exe`.
    pub fn set_startup_enabled(enable: bool, exe_path: &Path) -> Result<()> {
        if !enable {
            let output = Command::new("schtasks.exe")
                .args(["/Delete", "/TN", TASK_NAME, "/F"])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .context("failed to invoke schtasks.exe")?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
                bail!("failed to remove startup task: {stderr}");
            }
            return Ok(());
        }

        let xml = build_task_xml(exe_path);
        let temp_xml =
            std::env::temp_dir().join(format!("sudokooler_task_{}.xml", std::process::id()));

        // `schtasks.exe /XML` expects UTF-16LE with BOM to match `encoding="UTF-16"`.
        let mut utf16_bytes = Vec::with_capacity(2 + xml.len() * 2);
        utf16_bytes.extend_from_slice(&[0xFF, 0xFE]);
        for unit in xml.encode_utf16() {
            utf16_bytes.extend_from_slice(&unit.to_le_bytes());
        }
        fs::write(&temp_xml, utf16_bytes).context("failed to write temporary task XML")?;

        let output = Command::new("schtasks.exe")
            .args(["/Create", "/TN", TASK_NAME, "/XML"])
            .arg(&temp_xml)
            .arg("/F")
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        let _ = fs::remove_file(&temp_xml);

        let output = output.context("failed to invoke schtasks.exe")?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            let detail = if stderr.is_empty() {
                format!("exit status {}", output.status)
            } else {
                stderr
            };
            bail!(
                "failed to register startup task (administrator privileges may be required): {detail}"
            );
        }

        Ok(())
    }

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
}

#[cfg(windows)]
pub use win32::{
    is_elevated, is_startup_enabled, launch_pawnio_setup_or_website, relaunch_elevated,
    set_startup_enabled,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_xml_escapes_special_chars_and_sets_logon_highest() {
        let xml = build_task_xml(Path::new(
            r"C:\Program Files\sudokooler & Co\sudokooler-tray.exe",
        ));
        assert!(xml.contains("<LogonTrigger>"));
        assert!(xml.contains("<RunLevel>HighestAvailable</RunLevel>"));
        assert!(xml.contains("<LogonType>InteractiveToken</LogonType>"));
        assert!(xml.contains(
            r"<Command>C:\Program Files\sudokooler &amp; Co\sudokooler-tray.exe</Command>"
        ));
        assert!(xml.contains(
            r"<WorkingDirectory>C:\Program Files\sudokooler &amp; Co</WorkingDirectory>"
        ));

        let root_xml = build_task_xml(Path::new(r"C:\sudokooler-tray.exe"));
        assert!(root_xml.contains(r"<WorkingDirectory>C:\</WorkingDirectory>"));
    }
}
