//! Windows single-instance guard, sibling cleanup, and wake-up signalling.
//!
//! Ensures at most one `DockletDesktopFolders` instance (whether launched as `docklet-app.exe` or
//! `桌面集合.exe`) owns the desktop collection cards. Launching a second instance signals the
//! primary instance to open the Settings Manager window and exits immediately.

#![cfg(windows)]

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::core::w;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, SetLastError, ERROR_ALREADY_EXISTS, FILETIME, HANDLE, WAIT_OBJECT_0,
    WIN32_ERROR,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcess, GetProcessTimes, OpenProcess, SetEvent,
    TerminateProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn ProcessIdToSessionId(dwProcessId: u32, pSessionId: *mut u32) -> i32;
}

const SINGLE_MUTEX: windows::core::PCWSTR = w!("Local\\DockletDesktopFolders_SingleInstance_v2");
const WAKE_EVENT: windows::core::PCWSTR = w!("Local\\DockletDesktopFolders_ShowEvent_v2");

static HANDLES: OnceLock<(isize, isize)> = OnceLock::new();

fn close_if_valid(h: HANDLE) {
    if !h.is_invalid() {
        unsafe {
            let _ = CloseHandle(h);
        }
    }
}

fn filetime_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

fn process_creation_time(handle: HANDLE) -> Option<u64> {
    let mut create = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    unsafe { GetProcessTimes(handle, &mut create, &mut exit, &mut kernel, &mut user).ok()? };
    Some(filetime_u64(create))
}

fn terminate_legacy_siblings() {
    let self_pid = std::process::id();
    let mut self_session: u32 = 0;
    if unsafe { ProcessIdToSessionId(self_pid, &mut self_session) } == 0 {
        return;
    }
    let self_created = process_creation_time(unsafe { GetCurrentProcess() }).unwrap_or(u64::MAX);
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return;
    };
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut ok = unsafe { Process32FirstW(snap, &mut entry).is_ok() };
    while ok {
        let pid = entry.th32ProcessID;
        if pid != 0 && pid != self_pid {
            let mut sess: u32 = u32::MAX;
            let same_session =
                unsafe { ProcessIdToSessionId(pid, &mut sess) } != 0 && sess == self_session;
            if same_session {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                let lower = name.to_ascii_lowercase();
                if lower == "docklet-app.exe" || name == "桌面集合.exe" {
                    if let Ok(proc_handle) = unsafe {
                        OpenProcess(
                            PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                            false,
                            pid,
                        )
                    } {
                        // Only terminate genuinely older legacy instances (never a concurrent new launch).
                        let older = process_creation_time(proc_handle)
                            .map(|t| t + 10_000_000 < self_created)
                            .unwrap_or(false);
                        if older {
                            let terminated = unsafe { TerminateProcess(proc_handle, 0).is_ok() };
                            crate::log_line(&format!(
                                "single_instance: terminated legacy sibling pid={pid} ({name}) ok={terminated}"
                            ));
                        }
                        close_if_valid(proc_handle);
                    }
                }
            }
        }
        ok = unsafe { Process32NextW(snap, &mut entry).is_ok() };
    }
    close_if_valid(snap);
}

/// Acquire the process-wide single-instance mutex. Returns `false` if another instance is already
/// running (after signalling it to show its Settings Manager window).
pub fn acquire_or_notify() -> bool {
    let event = unsafe { CreateEventW(None, false, false, WAKE_EVENT) }.unwrap_or_default();
    unsafe {
        SetLastError(WIN32_ERROR(0));
    }
    let mutex = unsafe { CreateMutexW(None, false, SINGLE_MUTEX) }.unwrap_or_default();
    let err = unsafe { GetLastError() };
    if mutex.is_invalid() || err == ERROR_ALREADY_EXISTS {
        if !event.is_invalid() {
            unsafe {
                let _ = SetEvent(event);
            }
        }
        crate::log_line("single_instance: secondary launch signalled primary and exited");
        close_if_valid(mutex);
        close_if_valid(event);
        return false;
    }

    let _ = HANDLES.set((mutex.0 as isize, event.0 as isize));
    terminate_legacy_siblings();
    true
}

/// Listen for wake signals from secondary launches and open the Settings Manager window.
pub fn start_wake_listener(app: tauri::AppHandle) {
    let Some(&(_, event_raw)) = HANDLES.get() else {
        return;
    };
    if event_raw == 0 {
        return;
    }
    std::thread::spawn(move || {
        let event = HANDLE(event_raw as *mut c_void);
        loop {
            let res = unsafe { WaitForSingleObject(event, u32::MAX) };
            if res == WAIT_OBJECT_0 {
                crate::show_manager(&app);
            } else {
                break;
            }
        }
    });
}
