//! Accept files dropped on a collection card.
//!
//! Explorer delivers a drop as an OLE drag through `IDropTarget`, which has to be registered on the
//! window the pointer is over. Everything above that - Tauri's own drag-drop handler, WebView2's
//! `AllowExternalDrop` switch, the page's HTML5 `drop` event - proved unreliable or unverifiable
//! here, so this registers a target directly on the card window: the shortest path from "the user
//! lets go of the mouse" to "we know the path".
//!
//! Registration must happen on a thread in a single-threaded apartment, so every entry point below
//! begins with `CoInitializeEx`.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use windows::core::{implement, Result as WinResult};
use windows::Win32::Foundation::{HWND, POINTL};
use windows::Win32::System::Com::{
    CoInitializeEx, IDataObject, COINIT_APARTMENTTHREADED, DVASPECT_CONTENT, FORMATETC,
    TYMED_HGLOBAL,
};
use windows::Win32::System::Ole::{
    IDropTarget, IDropTarget_Impl, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop, DROPEFFECT,
    DROPEFFECT_COPY, DROPEFFECT_NONE,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{GetWindow, GW_CHILD, GW_HWNDNEXT};

/// `CF_HDROP`: the clipboard format a file drag carries.
const CF_HDROP: u32 = 15;

/// Paths from the last drop, published for the heartbeat to consume.
///
/// A drop arrives on the window's own thread while the app may be busy elsewhere, so the payload is
/// parked here and collected by the widget loop instead of invoking anything from inside `Drop`.
static PENDING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
/// The card window the most recent drop was offered to, so the paths can be routed back to it.
/// Stored as a raw handle value, not `HWND`: `HWND` is `*mut c_void` and is not `Send`, so it cannot
/// live in a `static`. `isize` round-trips exactly and the thread it is read on only compares it.
static LAST_WINDOW: Mutex<Option<isize>> = Mutex::new(None);

/// Take whatever the last drop delivered, if anything.
/// One completed drop: the paths, and the window OLE attributed them to.
pub struct Dropped {
    pub window: Option<HWND>,
    pub paths: Vec<PathBuf>,
}

/// Drain whatever finished dropping since the last call.
pub fn take_dropped() -> Dropped {
    let paths = match PENDING.lock() {
        Ok(mut p) => std::mem::take(&mut *p),
        Err(_) => Vec::new(),
    };
    let window = LAST_WINDOW
        .lock()
        .ok()
        .and_then(|mut w| w.take())
        .map(|h| HWND(h as *mut core::ffi::c_void));
    Dropped { window, paths }
}

fn publish(from: Option<HWND>, paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    if let Ok(mut p) = PENDING.lock() {
        p.extend(paths);
    }
    if let Ok(mut w) = LAST_WINDOW.lock() {
        *w = from.map(|h| h.0 as isize);
    }
}

/// Pretend a drop happened *on a particular window*, which is what `Drop` reports.
///
/// This exercises the routing half of the pipeline - one card window, one collection - without the
/// OLE hand-off that a script cannot reproduce.
pub fn inject_into(window: HWND, paths: Vec<PathBuf>) {
    publish(Some(window), paths);
}

thread_local! {
    static DRAGGING: RefCell<bool> = const { RefCell::new(false) };
}

static HINT_HWND: Mutex<Option<isize>> = Mutex::new(None);
static HINT_ACTIVE: AtomicBool = AtomicBool::new(false);

fn set_hint(hwnd: HWND, on: bool) {
    HINT_ACTIVE.store(on, Ordering::Relaxed);
    if let Ok(mut slot) = HINT_HWND.lock() {
        *slot = if on { Some(hwnd.0 as isize) } else { None };
    }
    crate::notify_drag_hint(hwnd, on);
}

/// Clear any stuck drop highlight if an external drag cancelled without firing `DragLeave`/`Drop`.
pub fn clear_stale_hint() {
    if !HINT_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let prev = HINT_HWND.lock().ok().and_then(|mut s| s.take());
    HINT_ACTIVE.store(false, Ordering::Relaxed);
    if let Some(raw) = prev {
        crate::notify_drag_hint(HWND(raw as *mut core::ffi::c_void), false);
    }
}

/// Register `hwnd` and all its current descendants as a drop target. Safe to call repeatedly.
pub fn install(hwnd: HWND) -> bool {
    keep_apartment_alive();
    // OLE offers the drop to the window *under the cursor*, which is not our top-level window but
    // the WebView2 child painted inside it. Registering only the top level means the offer goes to
    // the webview and our target never sees a single DragEnter; unregistered children simply refuse.
    let mut targets = vec![hwnd];
    collect_children(hwnd, &mut targets);
    let mut any = false;
    for h in targets {
        unsafe {
            // A stale registration from an earlier attempt must go first, or `RegisterDragDrop`
            // fails with DRAGDROP_E_ALREADYREGISTERED and the new target never sees anything.
            let _ = RevokeDragDrop(h);
            let target: IDropTarget = DropTarget { hwnd }.into();
            match RegisterDragDrop(h, &target) {
                Ok(()) => any = true,
                Err(e) => crate::log_line(&format!("drop: RegisterDragDrop {h:?} failed: {e}")),
            }
        }
    }
    any
}

/// Every descendant window, so the drop is caught whichever child happens to be under the cursor.
fn collect_children(parent: HWND, out: &mut Vec<HWND>) {
    unsafe {
        let mut child = GetWindow(parent, GW_CHILD).unwrap_or_default();
        while !child.0.is_null() {
            out.push(child);
            collect_children(child, out);
            child = GetWindow(child, GW_HWNDNEXT).unwrap_or_default();
        }
    }
}

/// Unregister a window and its children when a card is destroyed.
pub fn uninstall(hwnd: HWND) {
    keep_apartment_alive();
    let mut targets = vec![hwnd];
    collect_children(hwnd, &mut targets);
    unsafe {
        for h in targets {
            let _ = RevokeDragDrop(h);
        }
    }
}

/// Keep the calling thread in an STA for the lifetime of the process.
///
/// `RegisterDragDrop` binds the target to the thread's apartment. On drop, OLE pumps that apartment
/// while it calls into our `IDropTarget`, so the apartment has to still exist and the thread has to
/// still be pumping messages - which the Tauri event loop does.
pub fn keep_apartment_alive() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        crate::log_line(&format!("drop: CoInitializeEx -> {hr:?}"));
    });
}

#[implement(IDropTarget)]
struct DropTarget {
    hwnd: HWND,
}

impl DropTarget {
    /// Read the `CF_HDROP` list out of a data object, leaving the clipboard untouched.
    fn paths_from(&self, data: &IDataObject) -> Vec<PathBuf> {
        let mut out = Vec::new();
        unsafe {
            let fmt = FORMATETC {
                cfFormat: CF_HDROP as u16,
                ptd: std::ptr::null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
            };
            let Ok(mut medium) = data.GetData(&fmt) else {
                return out;
            };
            if medium.tymed == TYMED_HGLOBAL.0 as u32 {
                let hdrop = HDROP(medium.u.hGlobal.0);
                let count = DragQueryFileW(hdrop, u32::MAX, None);
                for i in 0..count {
                    let len = DragQueryFileW(hdrop, i, None) as usize;
                    if len == 0 {
                        continue;
                    }
                    let mut buf = vec![0u16; len + 1];
                    let written = DragQueryFileW(hdrop, i, Some(&mut buf)) as usize;
                    if written == 0 {
                        continue;
                    }
                    buf.truncate(written);
                    out.push(PathBuf::from(String::from_utf16_lossy(&buf)));
                }
            }
            ReleaseStgMedium(&mut medium);
        }
        out
    }
}

impl IDropTarget_Impl for DropTarget_Impl {
    fn DragEnter(
        &self,
        data: windows::core::Ref<'_, IDataObject>,
        _keystate: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        let accepts = data.as_ref().map(|d| !self.paths_from(d).is_empty()).unwrap_or(false);
        crate::log_line(&format!("drop: DragEnter hwnd={:?} accepts={accepts}", self.hwnd));
        DRAGGING.with(|d| *d.borrow_mut() = accepts);
        set_hint(self.hwnd, accepts);
        if accepts {
            // Copy only: dragging a program onto a collection must never move it off the desktop.
            unsafe { *effect = DROPEFFECT_COPY };
        }
        Ok(())
    }

    fn DragOver(
        &self,
        _keystate: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        if DRAGGING.with(|d| *d.borrow()) {
            unsafe { *effect = DROPEFFECT_COPY };
        }
        Ok(())
    }

    fn DragLeave(&self) -> WinResult<()> {
        DRAGGING.with(|d| *d.borrow_mut() = false);
        set_hint(self.hwnd, false);
        Ok(())
    }

    fn Drop(
        &self,
        data: windows::core::Ref<'_, IDataObject>,
        _keystate: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        DRAGGING.with(|d| *d.borrow_mut() = false);
        set_hint(self.hwnd, false);
        let paths = data.as_ref().map(|d| self.paths_from(d)).unwrap_or_default();
        crate::log_line(&format!("drop: Drop hwnd={:?} paths={:?}", self.hwnd, paths));
        if paths.is_empty() {
            unsafe { *effect = DROPEFFECT_NONE };
            return Ok(());
        }
        publish(Some(self.hwnd), paths);
        unsafe { *effect = DROPEFFECT_COPY };
        Ok(())
    }
}
