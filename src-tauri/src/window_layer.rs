//! Native Windows desktop-band window layer & per-pixel hit testing.
//!
//! Each collection card is a borderless, non-topmost `WS_POPUP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`
//! window placed in the native desktop band: **immediately above** the Windows desktop host
//! (`Progman` or the `WorkerW` hosting `SHELLDLL_DefView`) and **strictly below** every normal
//! application window.
//!
//! Because Windows DWM manages occlusion natively in hardware Z-order:
//! * Application windows placed over a card sit naturally on top of it and move/drag at full
//!   refresh rate with zero click blocking.
//! * Opening an application never makes uncovered cards (or uncovered portions of a card) vanish.
//! * `WM_WINDOWPOSCHANGING` locks out accidental Z-order raises on click or focus, while `Win+D`
//!   (which lifts `desktop_host`) is handled automatically by keeping cards just above `desktop_host`.

#![cfg(windows)]

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{OnceLock, RwLock};

use windows::core::{w, BOOL};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_CLOAKED, DWMWA_TRANSITIONS_FORCEDISABLED,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, ScreenToClient, HDC, HMONITOR, MONITORINFO,
};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, CreateWaitableTimerExW, GetCurrentProcess, GetCurrentThreadId,
    OpenProcessToken, SetWaitableTimer, WaitForSingleObject,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForSystem, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SetFocus, VK_LBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, FindWindowExW, FindWindowW, GetAncestor, GetClassNameW,
    GetClientRect, GetCursorPos, GetForegroundWindow, GetWindow, GetWindowLongPtrW,
    GetWindowLongW, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    MessageBoxW, SetForegroundWindow, SetWindowLongPtrW, SetWindowLongW, SetWindowPos,
    ShowWindow, SystemParametersInfoW, WindowFromPoint, GA_ROOT, GWLP_WNDPROC, GWL_EXSTYLE,
    GWL_STYLE, GW_HWNDNEXT, GW_HWNDPREV, HTTRANSPARENT, HWND_BOTTOM, HWND_NOTOPMOST, HWND_TOP,
    HWND_TOPMOST, MB_ICONWARNING, MB_OK, MONITORINFOF_PRIMARY, SPI_GETWORKAREA, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WINDOWPOS, WM_ERASEBKGND, WM_NCACTIVATE, WM_NCCALCSIZE,
    WM_NCHITTEST, WM_NCPAINT, WM_WINDOWPOSCHANGING, WNDPROC, WS_BORDER, WS_CAPTION, WS_CHILD,
    WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_DLGFRAME, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU,
    WS_THICKFRAME,
};

fn class_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

/// True when `class` belongs to non-app shell chrome / helper / wallpaper windows.
pub fn is_shell_class(c: &str) -> bool {
    matches!(
        c,
        "Progman"
            | "WorkerW"
            | "SHELLDLL_DefView"
            | "SysListView32"
            | "SysHeader32"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "TrayNotifyWnd"
            | "NotifyIconOverflowWindow"
            | "Windows.UI.Core.CoreWindow"
            | "Windows.UI.Composition.DesktopWindowContentBridge"
            | "XamlExplorerHostIslandWindow"
            | "TopLevelWindowForOverflowXamlIsland"
            | "MultitaskingViewFrame"
            | "TaskSwitcherWnd"
            | "ForegroundStaging"
            | "Shell_DocsWnd"
            | "ProgmanChild"
            | "ThumbnailDeviceHelperWnd"
            | "tray_icon_app"
            | "DPtoLP"
            | "SysShadow"
            | "MsgrIMEWindowClass"
            | "IME"
            | "MSCTFIME UI"
            | "Default IME"
            | "Engine"
            | "WPEDesktopDX11Window"
            | "WPEDesktop"
            | "WallpaperEngineWindow"
            | "LivelyWallpaper"
            | "livelywpf"
    )
}

/// The desktop wallpaper / icon host classes.
pub fn is_desktop_class(c: &str) -> bool {
    matches!(
        c,
        "Progman" | "WorkerW" | "SHELLDLL_DefView" | "SysListView32" | "SysHeader32"
    )
}

/// Live / animated desktop wallpaper host classes.
pub fn is_wallpaper_class(c: &str) -> bool {
    matches!(
        c,
        "WPEDesktopDX11Window"
            | "WPEDesktop"
            | "WallpaperEngineWindow"
            | "LivelyWallpaper"
            | "livelywpf"
            | "CEF-OSC-WIDGET"
    )
}

/// Locate the top-level window hosting the Windows desktop icon layer (`SHELLDLL_DefView`).
pub fn find_desktop_host() -> Option<HWND> {
    unsafe {
        if let Ok(progman) = FindWindowW(w!("Progman"), None) {
            if !progman.0.is_null()
                && FindWindowExW(Some(progman), None, w!("SHELLDLL_DefView"), None).is_ok()
            {
                return Some(progman);
            }
        }
        let mut worker = HWND::default();
        for _ in 0..64 {
            match FindWindowExW(None, Some(worker), w!("WorkerW"), None) {
                Ok(w) if !w.0.is_null() => {
                    if FindWindowExW(Some(w), None, w!("SHELLDLL_DefView"), None).is_ok() {
                        return Some(w);
                    }
                    worker = w;
                }
                _ => break,
            }
        }
        FindWindowW(w!("Progman"), None)
            .ok()
            .filter(|h| !h.0.is_null())
    }
}

/// True while the primary mouse button is physically down.
pub fn left_button_down() -> bool {
    unsafe { (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0 }
}

/// True while either primary or secondary mouse button is physically down.
pub fn any_mouse_button_down() -> bool {
    unsafe {
        (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_RBUTTON.0 as i32) as u16 & 0x8000) != 0
    }
}

/// Current cursor position in physical screen pixels.
pub fn cursor_screen_pos() -> Option<(f64, f64)> {
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            Some((pt.x as f64, pt.y as f64))
        } else {
            None
        }
    }
}

/// True when the screen point `(px, py)` hits `card_hwnd` itself or the exposed Windows desktop
/// (strictly false when covered by the open `panel`, a sibling card, our Settings/FileDialog, or
/// any third-party application window).
pub fn is_pointer_on_desktop_or_card(px: f64, py: f64, card_hwnd: HWND) -> bool {
    unsafe {
        let pt = POINT {
            x: px.round() as i32,
            y: py.round() as i32,
        };
        let hit = WindowFromPoint(pt);
        if hit.0.is_null() {
            return true;
        }
        let root = GetAncestor(hit, GA_ROOT);
        if hit == card_hwnd || root == card_hwnd {
            return true;
        }
        // Covered by the expanded panel or a sibling card: never leak hover/click through to this card.
        if !root.0.is_null() && (is_panel_hwnd(root) || is_registered_card(root)) {
            return false;
        }
        let cls_hit = class_of(hit);
        if is_desktop_class(&cls_hit) || is_wallpaper_class(&cls_hit) {
            return true;
        }
        if !root.0.is_null() {
            let cls_root = class_of(root);
            if is_desktop_class(&cls_root) || is_wallpaper_class(&cls_root) {
                return true;
            }
        }
        false
    }
}

/// True when the screen point `(px, py)` hits `panel_hwnd`, one of our registered desktop cards,
/// or the exposed Windows desktop (false when hitting `main`, `IFileOpenDialog`, taskbar, or any
/// third-party application window).
pub fn is_pointer_on_desktop_or_panel(px: f64, py: f64, panel_hwnd: HWND) -> bool {
    unsafe {
        let pt = POINT {
            x: px.round() as i32,
            y: py.round() as i32,
        };
        let hit = WindowFromPoint(pt);
        if hit.0.is_null() {
            return true;
        }
        let root = GetAncestor(hit, GA_ROOT);
        if hit == panel_hwnd || root == panel_hwnd {
            return true;
        }
        if !root.0.is_null() && is_registered_card(root) {
            return true;
        }
        let cls_hit = class_of(hit);
        if is_desktop_class(&cls_hit) || is_wallpaper_class(&cls_hit) {
            return true;
        }
        if !root.0.is_null() {
            let cls_root = class_of(root);
            if is_desktop_class(&cls_root) || is_wallpaper_class(&cls_root) {
                return true;
            }
        }
        false
    }
}

/// Make the calling thread per-monitor DPI aware v2 so `GetCursorPos` returns physical pixels.
pub fn set_thread_dpi_awareness() {
    use windows::Win32::UI::HiDpi::{
        SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// Top-level window that owns `hwnd` (maps child `Chrome_RenderWidgetHostHWND` back to card HWND).
pub fn root_of(hwnd: HWND) -> HWND {
    unsafe { GetAncestor(hwnd, GA_ROOT) }
}

pub fn window_is_minimised(hwnd: HWND) -> bool {
    unsafe { IsIconic(hwnd).as_bool() }
}

/// Make the window a tool window (never in Alt+Tab / the taskbar).
pub fn make_tool_window(hwnd: HWND) {
    unsafe {
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
        let next = (ex | WS_EX_TOOLWINDOW.0 as i32) & !(WS_EX_APPWINDOW.0 as i32);
        if next != ex {
            SetWindowLongW(hwnd, GWL_EXSTYLE, next);
        }
    }
}

/// Toggle whether a card/panel window may take keyboard focus (`WS_EX_NOACTIVATE`).
pub fn set_activatable(hwnd: HWND, allow: bool) {
    unsafe {
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
        let next = if allow {
            ex & !(WS_EX_NOACTIVATE.0 as i32)
        } else {
            ex | WS_EX_NOACTIVATE.0 as i32
        };
        if next != ex {
            SetWindowLongW(hwnd, GWL_EXSTYLE, next);
        }
        if allow {
            // Reliably focus even when another process currently owns the foreground.
            // Because WM_WINDOWPOSCHANGING forces SWP_NOZORDER, this never lifts cards above apps.
            let fg = GetForegroundWindow();
            let fg_tid = if !fg.0.is_null() {
                GetWindowThreadProcessId(fg, None)
            } else {
                0
            };
            let our_tid = GetCurrentThreadId();
            let attached = fg_tid != 0
                && fg_tid != our_tid
                && AttachThreadInput(fg_tid, our_tid, true).as_bool();
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(Some(hwnd));
            if attached {
                let _ = AttachThreadInput(fg_tid, our_tid, false);
            }
        }
    }
}

// --------------------------------------------------------------- per-pixel hit testing & subclass

#[derive(Clone)]
pub struct HitRects {
    /// `(x, y, w, h)` in physical client pixels.
    pub rects: Vec<(f64, f64, f64, f64)>,
    pub active: bool,
}

static HIT_TABLE: OnceLock<RwLock<HashMap<isize, HitRects>>> = OnceLock::new();
static PREV_PROC: OnceLock<RwLock<HashMap<isize, isize>>> = OnceLock::new();
/// Set briefly while our own code places a card into the desktop band or raises it for preview.
static ALLOW_ZORDER: AtomicBool = AtomicBool::new(false);

fn hit_table() -> &'static RwLock<HashMap<isize, HitRects>> {
    HIT_TABLE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn prev_proc_table() -> &'static RwLock<HashMap<isize, isize>> {
    PREV_PROC.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Replace the interactive shapes of `hwnd` (coordinates in physical client pixels).
pub fn set_hit_rects(hwnd: HWND, rects: Vec<(f64, f64, f64, f64)>) {
    if let Ok(mut map) = hit_table().write() {
        map.insert(hwnd.0 as isize, HitRects { rects, active: true });
    }
}

fn is_hit_on(hwnd: HWND, x: i32, y: i32) -> bool {
    let Ok(map) = hit_table().read() else {
        return true;
    };
    match map.get(&(hwnd.0 as isize)) {
        None => true,
        Some(h) if !h.active => true,
        Some(h) => {
            let (fx, fy) = (x as f64, y as f64);
            h.rects
                .iter()
                .any(|r| fx >= r.0 && fx < r.0 + r.2 && fy >= r.1 && fy < r.1 + r.3)
        }
    }
}

/// True when physical screen coordinate `(px, py)` falls inside `hwnd`'s interactive shape.
pub fn is_hit_screen(hwnd: HWND, px: f64, py: f64) -> bool {
    let mut pt = POINT {
        x: px.round() as i32,
        y: py.round() as i32,
    };
    unsafe {
        if !ScreenToClient(hwnd, &mut pt).as_bool() {
            return false;
        }
    }
    is_hit_on(hwnd, pt.x, pt.y)
}

unsafe extern "system" fn hit_test_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        // Suppress GDI background erase and all non-client frame painting so clicking or resizing
        // a card can never flash a white background or standard Win32 title bar.
        WM_ERASEBKGND => return LRESULT(1),
        WM_NCPAINT => return LRESULT(0),
        WM_NCACTIVATE => return LRESULT(1),
        WM_NCCALCSIZE if wparam.0 != 0 => return LRESULT(0),
        // Prevent clicks, focus changes, or WebView2 activation from raising a card above apps.
        WM_WINDOWPOSCHANGING if !ALLOW_ZORDER.load(Ordering::Relaxed) && lparam.0 != 0 => {
            let wp = unsafe { &mut *(lparam.0 as *mut WINDOWPOS) };
            wp.flags |= SWP_NOZORDER;
        }
        WM_NCHITTEST => {
            let raw = lparam.0 as u32;
            let mut pt = POINT {
                x: (raw & 0xffff) as i16 as i32,
                y: ((raw >> 16) & 0xffff) as i16 as i32,
            };
            unsafe {
                let _ = ScreenToClient(hwnd, &mut pt);
            }
            if !is_hit_on(hwnd, pt.x, pt.y) {
                return LRESULT(HTTRANSPARENT as isize);
            }
        }
        _ => {}
    }
    let prev = prev_proc_table()
        .read()
        .ok()
        .and_then(|map| map.get(&(hwnd.0 as isize)).copied());
    unsafe {
        match prev {
            Some(raw) if raw != 0 => {
                let proc: WNDPROC = Some(std::mem::transmute::<
                    isize,
                    unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
                >(raw));
                CallWindowProcW(proc, hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// Install the subclass hook on `hwnd` (idempotent, cross-thread safe).
pub fn install_hit_hook(hwnd: HWND) {
    let key = hwnd.0 as isize;
    if let Ok(map) = prev_proc_table().read() {
        if map.contains_key(&key) {
            return;
        }
    }
    unsafe {
        let prev = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
        let ours: isize = hit_test_proc as *const () as usize as isize;
        if prev != ours {
            if let Ok(mut map) = prev_proc_table().write() {
                map.insert(key, prev);
            }
            SetWindowLongPtrW(hwnd, GWLP_WNDPROC, ours);
        }
    }
    if let Ok(mut map) = hit_table().write() {
        map.entry(key).or_insert(HitRects {
            rects: Vec::new(),
            active: false,
        });
    }
}

/// Restore original `WNDPROC` and clear hit-test bookkeeping before a card window closes.
pub fn remove_hit_hook(hwnd: HWND) {
    let key = hwnd.0 as isize;
    if let Ok(mut map) = hit_table().write() {
        map.remove(&key);
    }
    if let Ok(mut map) = prev_proc_table().write() {
        if let Some(prev) = map.remove(&key) {
            if prev != 0 {
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_WNDPROC, prev);
                }
            }
        }
    }
}

// --------------------------------------------------------------- native desktop band Z-order

static CARD_HWNDS: OnceLock<RwLock<HashSet<isize>>> = OnceLock::new();
static PANEL_HWND: AtomicIsize = AtomicIsize::new(0);

fn card_hwnds() -> &'static RwLock<HashSet<isize>> {
    CARD_HWNDS.get_or_init(|| RwLock::new(HashSet::new()))
}

pub fn register_card_hwnd(hwnd: HWND) {
    if !hwnd.0.is_null() {
        if let Ok(mut set) = card_hwnds().write() {
            set.insert(hwnd.0 as isize);
        }
    }
}

pub fn unregister_card_hwnd(hwnd: HWND) {
    if !hwnd.0.is_null() {
        if let Ok(mut set) = card_hwnds().write() {
            set.remove(&(hwnd.0 as isize));
        }
    }
}

pub fn set_panel_hwnd(hwnd: HWND) {
    PANEL_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
}

pub fn is_registered_card(hwnd: HWND) -> bool {
    let raw = hwnd.0 as isize;
    raw != 0
        && card_hwnds()
            .read()
            .map(|set| set.contains(&raw))
            .unwrap_or(false)
}

pub fn is_panel_hwnd(hwnd: HWND) -> bool {
    let raw = hwnd.0 as isize;
    raw != 0 && PANEL_HWND.load(Ordering::Relaxed) == raw
}

fn is_our_desktop_widget(hwnd: HWND) -> bool {
    is_registered_card(hwnd) || is_panel_hwnd(hwnd)
}

const MAX_Z_WALK: usize = 8192;

fn is_real_normal_app(hwnd: HWND, _our_pid: u32, _main_raw: isize) -> bool {
    if is_our_desktop_widget(hwnd) {
        return false;
    }
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return false;
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
        if (ex & WS_EX_TOPMOST.0 as i32) != 0 {
            return false;
        }
        if (ex & WS_EX_TOOLWINDOW.0 as i32) != 0 && (ex & WS_EX_NOACTIVATE.0 as i32) != 0 {
            return false;
        }
        let cls = class_of(hwnd);
        if cls.is_empty() || is_shell_class(&cls) || is_desktop_class(&cls) {
            return false;
        }
        let mut cloaked: u32 = 0;
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut _ as *mut _,
            std::mem::size_of::<u32>() as u32,
        );
        if cloaked != 0 {
            return false;
        }
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() {
            return false;
        }
        (r.right - r.left) >= 60 && (r.bottom - r.top) >= 60 && r.left > -10000 && r.top > -10000
    }
}

/// True when `hwnd` is non-topmost and already sits above `desktop_host` with no real normal app
/// window between `hwnd` and `desktop_host`.
fn is_positioned_in_desktop_band(hwnd: HWND, desktop_host: HWND, main_raw: isize) -> bool {
    let our_pid = std::process::id();
    unsafe {
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
        if (ex & WS_EX_TOPMOST.0 as i32) != 0 {
            return false;
        }
        let mut cur = GetWindow(hwnd, GW_HWNDNEXT).unwrap_or_default();
        for _ in 0..MAX_Z_WALK {
            if cur.0.is_null() {
                // Reached bottom without seeing desktop_host -> we fell BELOW desktop (e.g. Win+D).
                return false;
            }
            if cur == desktop_host {
                return true;
            }
            if is_real_normal_app(cur, our_pid, main_raw) {
                // A normal app window is below our card -> we need to drop below it.
                return false;
            }
            cur = GetWindow(cur, GW_HWNDNEXT).unwrap_or_default();
        }
        false
    }
}

fn place_in_desktop_band(hwnd: HWND, main_hwnd: Option<HWND>, force_top_of_band: bool) {
    let main_raw = main_hwnd.map(|m| m.0 as isize).unwrap_or(0);
    let our_pid = std::process::id();

    if let Some(desktop) = find_desktop_host() {
        if !force_top_of_band && is_positioned_in_desktop_band(hwnd, desktop, main_raw) {
            return;
        }
        unsafe {
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
            ALLOW_ZORDER.store(true, Ordering::Relaxed);
            if (ex & WS_EX_TOPMOST.0 as i32) != 0 {
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_NOTOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            // Walk upwards from desktop_host to find the lowest real normal app above it.
            let mut insert_after = HWND_TOP;
            let mut prev = GetWindow(desktop, GW_HWNDPREV).unwrap_or_default();
            for _ in 0..MAX_Z_WALK {
                if prev.0.is_null() {
                    break;
                }
                if prev != hwnd && is_real_normal_app(prev, our_pid, main_raw) {
                    insert_after = prev;
                    break;
                }
                prev = GetWindow(prev, GW_HWNDPREV).unwrap_or_default();
            }
            let _ = SetWindowPos(
                hwnd,
                Some(insert_after),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            ALLOW_ZORDER.store(false, Ordering::Relaxed);
        }
    } else {
        // Fallback when desktop host is unreachable (e.g., isolated test session): stay below all
        // real normal app windows, no-op when already properly placed.
        unsafe {
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
            let is_topmost = (ex & WS_EX_TOPMOST.0 as i32) != 0;
            let mut app_below = false;
            if !is_topmost {
                let mut cur = GetWindow(hwnd, GW_HWNDNEXT).unwrap_or_default();
                for _ in 0..MAX_Z_WALK {
                    if cur.0.is_null() {
                        break;
                    }
                    if is_real_normal_app(cur, our_pid, main_raw) {
                        app_below = true;
                        break;
                    }
                    cur = GetWindow(cur, GW_HWNDNEXT).unwrap_or_default();
                }
            }
            if !is_topmost && !app_below {
                return;
            }
            ALLOW_ZORDER.store(true, Ordering::Relaxed);
            if is_topmost {
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_NOTOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_BOTTOM),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            ALLOW_ZORDER.store(false, Ordering::Relaxed);
        }
    }
}

/// Keep `hwnd` in the native desktop band: non-topmost, immediately above `desktop_host`,
/// strictly below every normal application window. No-op when already properly placed.
pub fn ensure_desktop_band(hwnd: HWND, main_hwnd: Option<HWND>) {
    place_in_desktop_band(hwnd, main_hwnd, false);
}

/// Raise `hwnd` above sibling card windows while remaining strictly below every normal app window.
pub fn raise_within_desktop_band(hwnd: HWND, main_hwnd: Option<HWND>) {
    place_in_desktop_band(hwnd, main_hwnd, true);
}

/// True when the current process runs below Windows Medium Mandatory Integrity Level (`< 0x2000`),
/// where WebView2 cannot initialize or write user profile data.
pub fn is_low_integrity_process() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut len: u32 = 0;
        let _ = GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut len);
        if len == 0 {
            let _ = CloseHandle(token);
            return false;
        }
        let mut buf = vec![0u8; len as usize];
        let ok = GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buf.as_mut_ptr() as *mut c_void),
            len,
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        if !ok {
            return false;
        }
        let label = &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL);
        let sid = label.Label.Sid;
        if sid.0.is_null() {
            return false;
        }
        let count_ptr = GetSidSubAuthorityCount(sid);
        if count_ptr.is_null() || *count_ptr == 0 {
            return false;
        }
        let rid_ptr = GetSidSubAuthority(sid, (*count_ptr - 1) as u32);
        if rid_ptr.is_null() {
            return false;
        }
        *rid_ptr < 0x2000
    }
}

/// Display a modal Win32 warning message box with UTF-16 text.
pub fn show_warning_box(title: &str, text: &str) {
    let wtitle: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let wtext: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = MessageBoxW(
            None,
            windows::core::PCWSTR(wtext.as_ptr()),
            windows::core::PCWSTR(wtitle.as_ptr()),
            MB_OK | MB_ICONWARNING,
        );
    }
}

/// Show a card non-activating inside the native desktop band.
pub fn show_in_desktop_band(hwnd: HWND, main_hwnd: Option<HWND>) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    ensure_desktop_band(hwnd, main_hwnd);
}

/// Temporarily lift a card into the topmost band (used ONLY for the explicit 30-second Preview).
pub fn raise_for_preview(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        ALLOW_ZORDER.store(true, Ordering::Relaxed);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        ALLOW_ZORDER.store(false, Ordering::Relaxed);
    }
}

/// High-resolution sleeper using `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION` for sub-15.6ms drag polling.
pub struct HighResSleeper {
    timer_raw: isize,
}

impl HighResSleeper {
    pub fn new() -> Self {
        let h = unsafe {
            CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
        }
        .unwrap_or_default();
        let raw = if h.is_invalid() { 0 } else { h.0 as isize };
        Self { timer_raw: raw }
    }

    pub fn sleep_ms(&self, ms: u64) {
        if ms <= 16 && self.timer_raw != 0 {
            let timer = HANDLE(self.timer_raw as *mut c_void);
            let due_100ns = -((ms as i64) * 10_000);
            if unsafe { SetWaitableTimer(timer, &due_100ns, 0, None, None, false).is_ok() } {
                unsafe {
                    let _ = WaitForSingleObject(timer, (ms as u32) + 20);
                }
                return;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}

impl Drop for HighResSleeper {
    fn drop(&mut self) {
        if self.timer_raw != 0 {
            unsafe {
                let _ = CloseHandle(HANDLE(self.timer_raw as *mut c_void));
            }
        }
    }
}

/// Disable Windows DWM show/hide window animations so popup cards and panels never flash on reveal.
pub fn disable_dwm_transitions(hwnd: HWND) {
    unsafe {
        let disable: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TRANSITIONS_FORCEDISABLED,
            &disable as *const _ as *const c_void,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

/// Apply Windows 11 dark titlebar and rounded corners to the Settings Manager window.
pub fn apply_dark_chrome(hwnd: HWND) {
    unsafe {
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const _ as *const c_void,
            std::mem::size_of::<i32>() as u32,
        );
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const c_void,
            std::mem::size_of_val(&corner) as u32,
        );
    }
}

/// Physical work area, full bounds, and effective DPI scale factor for one monitor.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorInfo {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub mon_x: i32,
    pub mon_y: i32,
    pub mon_w: i32,
    pub mon_h: i32,
    pub dpr: f64,
    pub primary: bool,
}

/// Enumerate all connected monitors in physical virtual-screen pixels with per-monitor DPI.
pub fn all_monitors() -> Vec<MonitorInfo> {
    unsafe extern "system" fn enum_proc(
        hmon: HMONITOR,
        _hdc: HDC,
        _clip: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        let out = unsafe { &mut *(data.0 as *mut Vec<MonitorInfo>) };
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetMonitorInfoW(hmon, &mut mi).as_bool() } {
            let mut dpi_x: u32 = 96;
            let mut dpi_y: u32 = 96;
            let dpr = if unsafe {
                GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
            } && dpi_x > 0
            {
                (dpi_x as f64 / 96.0).max(1.0)
            } else {
                let sys = unsafe { GetDpiForSystem() } as f64;
                if sys > 0.0 {
                    (sys / 96.0).max(1.0)
                } else {
                    1.0
                }
            };
            let w = (mi.rcWork.right - mi.rcWork.left).max(100);
            let h = (mi.rcWork.bottom - mi.rcWork.top).max(100);
            let mon_w = (mi.rcMonitor.right - mi.rcMonitor.left).max(100);
            let mon_h = (mi.rcMonitor.bottom - mi.rcMonitor.top).max(100);
            out.push(MonitorInfo {
                x: mi.rcWork.left,
                y: mi.rcWork.top,
                w,
                h,
                mon_x: mi.rcMonitor.left,
                mon_y: mi.rcMonitor.top,
                mon_w,
                mon_h,
                dpr,
                primary: (mi.dwFlags & MONITORINFOF_PRIMARY) != 0,
            });
        }
        BOOL(1)
    }

    let mut list: Vec<MonitorInfo> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(enum_proc),
            LPARAM(&mut list as *mut _ as isize),
        );
    }
    if list.is_empty() {
        let ((x, y, w, h), dpr) = primary_work_area_and_dpi();
        list.push(MonitorInfo {
            x,
            y,
            w,
            h,
            mon_x: x,
            mon_y: y,
            mon_w: w,
            mon_h: h,
            dpr,
            primary: true,
        });
    }
    list
}

/// Find the monitor containing physical screen point `(px, py)`, or the nearest monitor if outside.
pub fn monitor_for_point(px: f64, py: f64) -> MonitorInfo {
    let mons = all_monitors();
    if let Some(hit) = mons.iter().copied().find(|m| {
        px >= m.mon_x as f64
            && px < (m.mon_x + m.mon_w) as f64
            && py >= m.mon_y as f64
            && py < (m.mon_y + m.mon_h) as f64
    }) {
        return hit;
    }
    mons.into_iter()
        .min_by(|a, b| {
            let da = dist_sq_to_work(px, py, a);
            let db = dist_sq_to_work(px, py, b);
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })
        .unwrap_or(MonitorInfo {
            x: 0,
            y: 0,
            w: 1920,
            h: 1040,
            mon_x: 0,
            mon_y: 0,
            mon_w: 1920,
            mon_h: 1080,
            dpr: 1.0,
            primary: true,
        })
}

fn dist_sq_to_work(px: f64, py: f64, m: &MonitorInfo) -> f64 {
    let cx = px.clamp(m.x as f64, (m.x + m.w) as f64);
    let cy = py.clamp(m.y as f64, (m.y + m.h) as f64);
    let dx = px - cx;
    let dy = py - cy;
    dx * dx + dy * dy
}

/// Primary monitor work area in physical pixels plus live per-monitor DPI scale factor.
pub fn primary_work_area_and_dpi() -> ((i32, i32, i32, i32), f64) {
    let mons = all_monitors();
    if let Some(m) = mons.iter().find(|m| m.primary).or_else(|| mons.first()) {
        return ((m.x, m.y, m.w, m.h), m.dpr);
    }
    let mut r = RECT::default();
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut r as *mut _ as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
    };
    let work = if ok && (r.right - r.left) > 100 && (r.bottom - r.top) > 100 {
        (r.left, r.top, r.right - r.left, r.bottom - r.top)
    } else {
        (0, 0, 1920, 1040)
    };
    let dpi = unsafe { GetDpiForSystem() } as f64;
    let dpr = if dpi > 0.0 { (dpi / 96.0).max(1.0) } else { 1.0 };
    (work, dpr)
}

/// Hide a card window cleanly without closing it.
pub fn hide_window(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

/// The window's screen rectangle in physical pixels.
pub fn outer_rect(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    let mut r = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut r) }.ok()?;
    Some((r.left, r.top, r.right - r.left, r.bottom - r.top))
}

/// Ensure a card window stays completely borderless (`WS_POPUP` without any caption, border,
/// thickframe, or system menu chrome) while preserving `WS_EX_TOOLWINDOW`.
pub fn make_framed(hwnd: HWND) {
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE);
        let strip = WS_CAPTION.0 as i32
            | WS_SYSMENU.0 as i32
            | WS_BORDER.0 as i32
            | WS_DLGFRAME.0 as i32
            | WS_THICKFRAME.0 as i32
            | WS_MINIMIZEBOX.0 as i32
            | WS_MAXIMIZEBOX.0 as i32;
        let mut wanted = (style & !strip) | WS_CLIPCHILDREN.0 as i32 | WS_CLIPSIBLINGS.0 as i32;
        if wanted & (WS_CHILD.0 as i32) == 0 {
            wanted |= WS_POPUP.0 as i32;
        }
        if wanted != style {
            SetWindowLongW(hwnd, GWL_STYLE, wanted);
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
            if let Ok(host) = FindWindowExW(Some(hwnd), None, w!("WRY_WEBVIEW"), None) {
                let mut r = RECT::default();
                if GetClientRect(hwnd, &mut r).is_ok() {
                    let _ = SetWindowPos(
                        host,
                        None,
                        0,
                        0,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOACTIVATE | SWP_NOZORDER,
                    );
                }
            }
        }
    }
}
