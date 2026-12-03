//! Windows privilege, elevation & UIPI (User Interface Privilege Isolation) helpers.
//!
//! GuideSlide ALWAYS runs as a standard user (`asInvoker`) by default so it stays 100%
//! compliant with Microsoft Store (MSIX) policies and never triggers unwanted UAC prompts.
//! Only when the user wants to record elevated Windows administration tools (e.g. Task Manager,
//! Device Manager, Registry Editor, Admin installers) does Windows UIPI block low-level hooks.
//! This module detects that state cleanly without ever forcing elevation.

use std::sync::OnceLock;

static CURRENT_PROCESS_ELEVATED: OnceLock<bool> = OnceLock::new();

/// Returns `true` if the current GuideSlide process is running with an elevated (Administrator) token.
/// Cached once because Windows process elevation cannot change during a process's lifetime.
#[cfg(windows)]
pub fn is_current_process_elevated() -> bool {
    *CURRENT_PROCESS_ELEVATED.get_or_init(|| {
        use core::ffi::c_void;
        use std::mem::size_of;
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::Security::{
            GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
        };
        use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

        unsafe {
            let mut token = HANDLE::default();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
                return false;
            }
            let mut elevation = TOKEN_ELEVATION::default();
            let mut ret_len: u32 = 0;
            let ok = GetTokenInformation(
                token,
                TokenElevation,
                Some(&mut elevation as *mut TOKEN_ELEVATION as *mut c_void),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut ret_len,
            )
            .is_ok();
            let _ = CloseHandle(token);
            ok && elevation.TokenIsElevated != 0
        }
    })
}

#[cfg(not(windows))]
pub fn is_current_process_elevated() -> bool {
    false
}

/// Returns `true` if `pid` belongs to an elevated or protected (higher-integrity) process that
/// Windows UIPI isolates from a standard Medium-IL recorder.
#[cfg(windows)]
pub fn is_process_elevated(pid: u32) -> bool {
    use core::ffi::c_void;
    use std::mem::size_of;
    use windows::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, HANDLE};
    use windows::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    if pid == 0 || pid == std::process::id() {
        return false;
    }

    unsafe {
        let proc_handle = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => h,
            Err(e) => {
                // Protected / higher-integrity system processes deny even limited query
                return e.code() == ERROR_ACCESS_DENIED.to_hresult();
            }
        };

        let mut token = HANDLE::default();
        let tok_res = OpenProcessToken(proc_handle, TOKEN_QUERY, &mut token);
        let result = match tok_res {
            Ok(()) => {
                let mut elevation = TOKEN_ELEVATION::default();
                let mut ret_len: u32 = 0;
                let ok = GetTokenInformation(
                    token,
                    TokenElevation,
                    Some(&mut elevation as *mut TOKEN_ELEVATION as *mut c_void),
                    size_of::<TOKEN_ELEVATION>() as u32,
                    &mut ret_len,
                )
                .is_ok();
                let _ = CloseHandle(token);
                ok && elevation.TokenIsElevated != 0
            }
            Err(e) => {
                // Standard (Medium IL) process opening the token of an elevated (High IL) process
                // receives ERROR_ACCESS_DENIED — the canonical Windows UIPI elevation boundary!
                e.code() == ERROR_ACCESS_DENIED.to_hresult()
            }
        };
        let _ = CloseHandle(proc_handle);
        result
    }
}

#[cfg(not(windows))]
pub fn is_process_elevated(_pid: u32) -> bool {
    false
}

/// When GuideSlide is running as a normal user (Medium IL) and the active foreground window
/// belongs to an elevated (Administrator) process, returns its friendly display name so we can
/// inform the user cleanly instead of silently ignoring clicks.
#[cfg(windows)]
pub fn foreground_elevated_app_name() -> Option<String> {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetAncestor, GetClassNameW, GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId,
        GA_ROOT,
    };

    if is_current_process_elevated() {
        return None;
    }

    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let root = GetAncestor(hwnd, GA_ROOT);
        let target = if !root.0.is_null() { root } else { hwnd };

        // Skip Windows desktop & taskbar shell classes so clicking Desktop/Taskbar never false-triggers
        let mut cls_buf = [0u16; 64];
        let cls_len = GetClassNameW(target, &mut cls_buf);
        if cls_len > 0 {
            let cls = String::from_utf16_lossy(&cls_buf[..cls_len as usize]);
            if matches!(
                cls.as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
            ) {
                return None;
            }
        }

        let mut pid = 0u32;
        GetWindowThreadProcessId(target, Some(&mut pid));
        if pid == 0 || pid == 4 || pid == std::process::id() {
            return None;
        }
        if !is_process_elevated(pid) {
            return None;
        }

        let mut name = crate::capture::screen::friendly_process_name(pid);
        if name.is_empty() {
            let mut title_buf = [0u16; 256];
            let len = GetWindowTextW(target, &mut title_buf);
            let title = String::from_utf16_lossy(&title_buf[..len as usize])
                .trim()
                .to_string();
            if !title.is_empty() {
                let chars: Vec<char> = title.chars().collect();
                name = if chars.len() > 36 {
                    format!("{}…", chars[..36].iter().collect::<String>())
                } else {
                    title
                };
            }
        }
        if name.is_empty() {
            name = "Administrator-app".to_string();
        }
        Some(name)
    }
}

#[cfg(not(windows))]
pub fn foreground_elevated_app_name() -> Option<String> {
    None
}

/// Sentinel returned when the user clicks "No" / Cancel in the official Windows UAC dialog.
pub const UAC_CANCELLED_ERR: &str = "__GUIDESLIDE_UAC_CANCELLED__";

/// Relaunches GuideSlide via the official Windows UAC consent prompt (`ShellExecuteW("runas")`)
/// so the user can record elevated Windows administration tools when explicitly requested.
///
/// Strictly compiled out in Microsoft Store (`store-msix`) builds AND runtime-blocked in MSIX
/// to comply with Microsoft Store certification policies.
#[cfg(all(windows, not(feature = "store-msix")))]
pub fn relaunch_as_administrator(wait_pid: u32) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{GetLastError, ERROR_CANCELLED, HWND};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    if crate::updater::is_running_as_msix() {
        return Err(
            "In de Microsoft Store-versie kun je GuideSlide als administrator openen via Start → rechtermuisknop op GuideSlide → 'Als administrator uitvoeren'."
                .to_string(),
        );
    }
    if is_current_process_elevated() {
        return Ok(());
    }

    let exe = std::env::current_exe()
        .map_err(|_| "Kon het programmapad van GuideSlide niet bepalen.".to_string())?;
    let exe_wide: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
    let params = format!("--wait-exit={wait_pid}");
    let params_wide: Vec<u16> = params.encode_utf16().chain(Some(0)).collect();

    let hinst = unsafe {
        ShellExecuteW(
            HWND::default(),
            w!("runas"),
            PCWSTR(exe_wide.as_ptr()),
            PCWSTR(params_wide.as_ptr()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };

    let code = hinst.0 as isize;
    if code > 32 {
        Ok(())
    } else {
        let last_err = unsafe { GetLastError() };
        // SE_ERR_ACCESSDENIED (5) or ERROR_CANCELLED (1223) = user declined UAC prompt
        if code == 5 || last_err == ERROR_CANCELLED {
            Err(UAC_CANCELLED_ERR.to_string())
        } else {
            Err("Windows stond het herstarten als administrator niet toe.".to_string())
        }
    }
}

#[cfg(any(not(windows), feature = "store-msix"))]
pub fn relaunch_as_administrator(_wait_pid: u32) -> Result<(), String> {
    Err(
        "In de Microsoft Store-versie kun je GuideSlide als administrator openen via Start → rechtermuisknop op GuideSlide → 'Als administrator uitvoeren'."
            .to_string(),
    )
}

/// Waits briefly for a previous GuideSlide PID to exit cleanly (used during UAC relaunch
/// so the new elevated instance acquires the single-instance mutex cleanly).
#[cfg(windows)]
pub fn wait_for_pid_exit(pid: u32, timeout_ms: u32) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };

    if pid == 0 || pid == std::process::id() {
        return;
    }
    unsafe {
        if let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            let _ = WaitForSingleObject(handle, timeout_ms);
            let _ = CloseHandle(handle);
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(120));
}

#[cfg(not(windows))]
pub fn wait_for_pid_exit(_pid: u32, _timeout_ms: u32) {}
