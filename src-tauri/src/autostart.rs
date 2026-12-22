//! Start with Windows, without touching a scheduled task or the Startup folder.
//!
//! The setting lives in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, which is the same key
//! Explorer itself reads, so it needs no elevation and shows up in Task Manager's Startup tab where
//! the user can also disable it. The value is always rewritten from the *current* executable path:
//! a stale path left behind by a moved install is worse than no autostart at all.

#![cfg(windows)]

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_BINARY, REG_SZ, REG_VALUE_TYPE,
};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const STARTUP_APPROVED_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const VALUE: &str = "DockletDesktopFolders";

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn open_key(subkey: &str, access: windows::Win32::System::Registry::REG_SAM_FLAGS) -> Option<HKEY> {
    let path = wide(subkey);
    let mut key = HKEY::default();
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(path.as_ptr()), Some(0), access, &mut key) };
    if rc == ERROR_SUCCESS { Some(key) } else { None }
}

fn extract_exe_path(cmd: &str) -> String {
    let trimmed = cmd.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return rest[..end].to_string();
        }
    }
    trimmed.trim_matches('"').to_string()
}

fn is_approved_disabled() -> bool {
    let Some(key) = open_key(STARTUP_APPROVED_KEY, KEY_QUERY_VALUE) else {
        return false;
    };
    let name = wide(VALUE);
    let mut size: u32 = 0;
    let mut kind = REG_VALUE_TYPE::default();
    let rc = unsafe {
        RegQueryValueExW(key, PCWSTR(name.as_ptr()), None, Some(&mut kind), None, Some(&mut size))
    };
    if rc != ERROR_SUCCESS || kind != REG_BINARY || size == 0 {
        unsafe {
            let _ = RegCloseKey(key);
        }
        return false;
    }
    let mut buf = vec![0u8; size as usize];
    let rc = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut kind),
            Some(buf.as_mut_ptr()),
            Some(&mut size),
        )
    };
    unsafe {
        let _ = RegCloseKey(key);
    }
    if rc != ERROR_SUCCESS || buf.is_empty() {
        return false;
    }
    (buf[0] & 1) != 0
}

fn clear_approved_override() {
    let Some(key) = open_key(STARTUP_APPROVED_KEY, KEY_SET_VALUE) else {
        return;
    };
    let name = wide(VALUE);
    unsafe {
        let _ = RegDeleteValueW(key, PCWSTR(name.as_ptr()));
        let _ = RegCloseKey(key);
    }
}

/// The command line currently registered for autostart, if any.
pub fn registered_command() -> Option<String> {
    let key = open_key(RUN_KEY, KEY_QUERY_VALUE)?;
    let name = wide(VALUE);
    let mut size: u32 = 0;
    let mut kind = REG_VALUE_TYPE::default();
    let rc = unsafe {
        RegQueryValueExW(key, PCWSTR(name.as_ptr()), None, Some(&mut kind), None, Some(&mut size))
    };
    if rc != ERROR_SUCCESS || size == 0 {
        unsafe {
            let _ = RegCloseKey(key);
        }
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    let rc = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut kind),
            Some(buf.as_mut_ptr()),
            Some(&mut size),
        )
    };
    unsafe {
        let _ = RegCloseKey(key);
    }
    if rc != ERROR_SUCCESS {
        return None;
    }
    let wide_str: Vec<u16> = buf
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|c| *c != 0)
        .collect();
    Some(String::from_utf16_lossy(&wide_str))
}

pub fn enabled() -> bool {
    let Some(cmd) = registered_command() else {
        return false;
    };
    let exe_path = extract_exe_path(&cmd);
    !exe_path.is_empty() && std::path::Path::new(&exe_path).exists() && !is_approved_disabled()
}

pub fn set_enabled(on: bool) -> Result<(), String> {
    let key = open_key(RUN_KEY, KEY_SET_VALUE).ok_or_else(|| "打不开注册表启动项".to_string())?;
    let name = wide(VALUE);
    let result = if on {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let cmd = format!("\"{}\"", exe.display());
        let data = wide(&cmd);
        let rc = unsafe {
            RegSetValueExW(
                key,
                PCWSTR(name.as_ptr()),
                None,
                REG_SZ,
                Some(std::slice::from_raw_parts(
                    data.as_ptr() as *const u8,
                    data.len() * 2,
                )),
            )
        };
        if rc == ERROR_SUCCESS {
            clear_approved_override();
        }
        rc
    } else {
        let rc = unsafe { RegDeleteValueW(key, PCWSTR(name.as_ptr())) };
        // Removing an entry that is not there is the desired state already.
        if rc == ERROR_FILE_NOT_FOUND {
            ERROR_SUCCESS
        } else {
            rc
        }
    };
    unsafe {
        let _ = RegCloseKey(key);
    }
    if result == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("写入启动项失败 ({result:?})"))
    }
}

/// Repair stale `HKCU\...\Run` executable paths when the app has been reinstalled or moved.
pub fn sync_on_startup() {
    let Some(cmd) = registered_command() else {
        return;
    };
    let reg_path = extract_exe_path(&cmd);
    let Ok(cur) = std::env::current_exe() else {
        return;
    };
    let cur_str = cur.to_string_lossy().to_string();
    let lower = cur_str.to_ascii_lowercase();
    if lower.contains("\\temp\\") || lower.contains("\\target\\debug\\") {
        return;
    }
    if !std::path::Path::new(&reg_path).exists() || !reg_path.eq_ignore_ascii_case(&cur_str) {
        if set_enabled(true).is_ok() {
            crate::log_line(&format!("autostart: repaired path '{reg_path}' -> '{cur_str}'"));
        }
    }
}
