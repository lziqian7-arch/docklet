//! Shell / desktop integration helpers.

#![cfg(windows)]

use serde::Serialize;
use std::path::Path;
use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ,
};
use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows::Win32::UI::Shell::{
    DragQueryFileW, FileOpenDialog, IFileOpenDialog, IShellLinkW, ShellExecuteW, ShellLink,
    FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_NODEREFERENCELINKS, HDROP, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub fn is_web_url(s: &str) -> bool {
    let t = s.trim();
    t.starts_with("http://") || t.starts_with("https://")
}

/// Windows-aware existence check that does not misclassify `WindowsApps` app execution aliases
/// (`IO_REPARSE_TAG_APPEXECLINK`, OS error 1920) or protected binaries (OS error 5) as missing.
pub fn path_exists_win(p: &Path) -> bool {
    if p.exists() {
        return true;
    }
    match std::fs::metadata(p) {
        Ok(_) => true,
        Err(e) if matches!(e.raw_os_error(), Some(1920) | Some(5)) => {
            std::fs::symlink_metadata(p).is_ok()
        }
        Err(_) => false,
    }
}

/// RAII COM apartment guard; only calls `CoUninitialize` when `CoInitializeEx` succeeded.
pub(crate) struct ComGuard(bool);

impl ComGuard {
    pub(crate) fn enter() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self(hr.is_ok())
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide_buf(buf: &[u16]) -> String {
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Expand `%VAR%` environment placeholders using process environment variables (case-insensitive).
fn expand_env_vars(raw: &str) -> String {
    if !raw.contains('%') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%') {
            let name = &after[..end];
            if !name.is_empty() {
                if let Some((_, val)) = std::env::vars().find(|(k, _)| k.eq_ignore_ascii_case(name)) {
                    out.push_str(&val);
                    rest = &after[end + 1..];
                    continue;
                }
            }
            out.push('%');
            out.push_str(name);
            out.push('%');
            rest = &after[end + 1..];
        } else {
            out.push('%');
            rest = after;
            break;
        }
    }
    out.push_str(rest);
    out
}

/// Detailed metadata extracted from a `.lnk` file via COM `IShellLinkW`.
#[derive(Debug, Clone, Default)]
pub struct ShortcutInfo {
    pub target: Option<String>,
    pub args: Option<String>,
    pub icon_path: Option<String>,
    pub icon_index: i32,
}

/// A path resolved into something the folder can launch and display.
#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PathInfo {
    pub path: String,
    pub name: String,
    pub kind: String,
    pub exists: bool,
    /// Target of a `.lnk` shortcut, when it has one (kept for display / diagnostics).
    pub shortcut_target: Option<String>,
    pub shortcut_args: Option<String>,
}

fn file_name_of(path: &str) -> String {
    if is_web_url(path) {
        let stripped = path
            .trim()
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_end_matches('/');
        if let Some((host, rest)) = stripped.split_once('/') {
            let last = rest
                .split(['/', '?', '#'])
                .rev()
                .find(|seg| !seg.is_empty());
            if let Some(seg) = last {
                return seg.to_string();
            }
            if !host.is_empty() {
                return host.to_string();
            }
        }
        if !stripped.is_empty() {
            return stripped.to_string();
        }
    }
    Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.to_string())
}

/// Inspect a `.url` internet/game shortcut (INI format) for `IconFile` and `IconIndex`.
pub fn inspect_url_shortcut(url_file: &str) -> (Option<String>, i32) {
    let Ok(bytes) = std::fs::read(url_file) else {
        return (None, 0);
    };
    let text = if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let u16s: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&u16s)
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let mut icon_file: Option<String> = None;
    let mut icon_index: i32 = 0;
    for line in text.lines() {
        let line = line.trim();
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            let val = v.trim().trim_matches('"').trim();
            if key.eq_ignore_ascii_case("IconFile") && !val.is_empty() {
                icon_file = Some(expand_env_vars(val));
            } else if key.eq_ignore_ascii_case("IconIndex") {
                if let Ok(idx) = val.parse::<i32>() {
                    icon_index = idx;
                }
            }
        }
    }
    (icon_file, icon_index)
}

/// Inspect a `.lnk` shortcut using native COM `IShellLinkW` (no subprocesses).
pub fn inspect_shortcut(lnk: &str) -> ShortcutInfo {
    let _com = ComGuard::enter();
    unsafe {
        let Ok(link) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) else {
            return ShortcutInfo::default();
        };
        let Ok(file) = link.cast::<IPersistFile>() else {
            return ShortcutInfo::default();
        };
        let lnk_w = wide(lnk);
        if file.Load(PCWSTR(lnk_w.as_ptr()), STGM_READ).is_err() {
            return ShortcutInfo::default();
        }

        let mut target_buf = [0u16; 1024];
        let target = if link.GetPath(&mut target_buf, std::ptr::null_mut(), 0).is_ok() {
            let s = expand_env_vars(from_wide_buf(&target_buf).trim().trim_matches('"').trim());
            if s.is_empty() { None } else { Some(s) }
        } else {
            None
        };

        let mut args_buf = [0u16; 1024];
        let args = if link.GetArguments(&mut args_buf).is_ok() {
            let s = from_wide_buf(&args_buf).trim().to_string();
            if s.is_empty() { None } else { Some(s) }
        } else {
            None
        };

        let mut icon_buf = [0u16; 1024];
        let mut icon_index: i32 = 0;
        let icon_path = if link.GetIconLocation(&mut icon_buf, &mut icon_index).is_ok() {
            let s = expand_env_vars(from_wide_buf(&icon_buf).trim().trim_matches('"').trim());
            if s.is_empty() { None } else { Some(s) }
        } else {
            None
        };

        ShortcutInfo {
            target,
            args,
            icon_path,
            icon_index,
        }
    }
}

/// Classify a picked path: folder / app / shortcut / url / file (no disk scanning involved).
pub fn describe(path: &str) -> PathInfo {
    if is_web_url(path) {
        return PathInfo {
            path: path.to_string(),
            name: file_name_of(path),
            kind: "url".to_string(),
            exists: true,
            shortcut_target: None,
            shortcut_args: None,
        };
    }
    let p = Path::new(path);
    let exists = path_exists_win(p);
    let is_dir = p.is_dir();
    let ext = p
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let kind = if is_dir {
        "folder"
    } else if ext == "lnk" || ext == "url" {
        "shortcut"
    } else if ext == "exe" {
        "app"
    } else {
        "file"
    };
    let (shortcut_target, shortcut_args) = if ext == "lnk" {
        let info = inspect_shortcut(path);
        (info.target, info.args)
    } else {
        (None, None)
    };
    PathInfo {
        path: path.to_string(),
        name: file_name_of(path),
        kind: kind.to_string(),
        exists,
        shortcut_target,
        shortcut_args,
    }
}

/// "Open with the system default" for a path (folder / document / shortcut / URL).
pub fn open_path(path: &str) -> Result<(), String> {
    let _com = ComGuard::enter();
    let wpath = wide(path);
    let res = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wpath.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW returns a value > 32 on success.
    if res.0 as usize > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecute 失败（{:#x}）", res.0 as usize))
    }
}

/// Open the native Windows multi-file picker on a clean STA thread, preserving `.lnk` paths.
pub fn pick_files(owner_raw: Option<isize>) -> Vec<String> {
    let handle = std::thread::Builder::new()
        .name("docklet-file-dialog".into())
        .spawn(move || {
            let _com = ComGuard::enter();
            let owner = owner_raw
                .filter(|&raw| raw != 0)
                .map(|raw| HWND(raw as *mut core::ffi::c_void));
            unsafe {
                let Ok(dialog) = CoCreateInstance::<_, IFileOpenDialog>(
                    &FileOpenDialog,
                    None,
                    CLSCTX_INPROC_SERVER,
                ) else {
                    return Vec::new();
                };
                let opts = dialog.GetOptions().unwrap_or_default()
                    | FOS_ALLOWMULTISELECT
                    | FOS_NODEREFERENCELINKS
                    | FOS_FILEMUSTEXIST;
                let _ = dialog.SetOptions(opts);
                if dialog.Show(owner).is_err() {
                    return Vec::new();
                }
                let Ok(results) = dialog.GetResults() else {
                    return Vec::new();
                };
                let count = results.GetCount().unwrap_or(0);
                let mut out = Vec::with_capacity(count as usize);
                for i in 0..count {
                    if let Ok(item) = results.GetItemAt(i) {
                        if let Ok(pwstr) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                            if let Ok(s) = pwstr.to_string() {
                                if !s.is_empty() {
                                    out.push(s);
                                }
                            }
                            CoTaskMemFree(Some(pwstr.0 as *const core::ffi::c_void));
                        }
                    }
                }
                out
            }
        });
    match handle {
        Ok(h) => h.join().unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

/// Read `CF_HDROP` file paths from the Windows clipboard (files copied with Ctrl+C in Explorer).
pub fn read_clipboard_files() -> Vec<String> {
    const CF_HDROP: u32 = 15;
    let mut out = Vec::new();
    unsafe {
        if OpenClipboard(None).is_err() {
            return out;
        }
        if let Ok(handle) = GetClipboardData(CF_HDROP) {
            if !handle.0.is_null() {
                let hdrop = HDROP(handle.0);
                let count = DragQueryFileW(hdrop, u32::MAX, None);
                for i in 0..count {
                    let len = DragQueryFileW(hdrop, i, None) as usize;
                    if len == 0 {
                        continue;
                    }
                    let mut buf = vec![0u16; len + 1];
                    let written = DragQueryFileW(hdrop, i, Some(&mut buf)) as usize;
                    if written > 0 {
                        buf.truncate(written);
                        out.push(String::from_utf16_lossy(&buf));
                    }
                }
            }
        }
        let _ = CloseClipboard();
    }
    out
}
