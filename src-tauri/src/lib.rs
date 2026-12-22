//! Desktop collection manager.
//!
//! Each collection is a compact borderless glass card window on the desktop. It shows its first
//! two programs as direct-launch icons plus an "all" cell, and expands on hover or click to show
//! the full grid. Cards live in the native Windows desktop band (immediately above `Progman` /
//! `WorkerW`+`SHELLDLL_DefView` and strictly below all normal application windows), so Windows DWM
//! handles occlusion naturally without blocking or hiding cards when applications open.

mod autostart;
mod drop_target;
mod icons;
mod shell;
mod single_instance;
mod store;
mod window_layer;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

// ---------------------------------------------------------------------------------------------
// Logging
// ---------------------------------------------------------------------------------------------

static LOG_LOCK: Mutex<()> = Mutex::new(());

pub(crate) fn log_line(msg: &str) {
    use std::io::Write;
    let _guard = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::var("APPDATA").unwrap_or_else(|_| ".".to_string());
    let dir = PathBuf::from(dir).join("DockletDesktopFolders");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("docklet.log");
    if std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) > 512 * 1024 {
        let backup = dir.join("docklet.log.1");
        let _ = std::fs::remove_file(&backup);
        let _ = std::fs::rename(&path, &backup);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        let _ = writeln!(f, "{stamp:.3} {msg}");
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn press_since(hold: &mut Option<u64>, stamp: u64) -> u64 {
    let started = *hold.get_or_insert(stamp);
    stamp.saturating_sub(started)
}

// ---------------------------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct LayerState {
    shown: bool,
}

const PANEL_BUF_W_CSS: f64 = 520.0;
const PANEL_BUF_H_CSS: f64 = 620.0;
const CARD_PAD_CSS: f64 = 14.0;
const CARD_PAD_BOTTOM_CSS: f64 = 30.0;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActivePanel {
    folder_id: String,
    mode: String, // "panel" | "adder"
    panel_x: f64,
    panel_y: f64,
    panel_w: f64,
    panel_h: f64,
    card_x: f64,
    card_y: f64,
    card_w: f64,
    card_h: f64,
    dir: String, // "left" | "right" | "down" | "up"
}

type MissingCache = Arc<Mutex<HashMap<String, (bool, std::time::Instant)>>>;

struct AppState {
    last_resize_at: Mutex<HashMap<String, std::time::Instant>>,
    store: Mutex<store::Store>,
    icons: Arc<icons::IconCache>,
    missing_cache: MissingCache,
    cards: Mutex<Vec<String>>,
    cards_epoch: AtomicU64,
    layer_state: Mutex<HashMap<String, LayerState>>,
    last_pointer_at: AtomicU64,
    boot_item: Mutex<Option<CheckMenuItem<tauri::Wry>>>,
    card_rects: Mutex<HashMap<String, (i32, i32, i32, i32)>>,
    preview_until: AtomicU64,
    preview_gen: AtomicU64,
    active_panel: Mutex<Option<ActivePanel>>,
    panel_session: AtomicU64,
    panel_buf_phys: Mutex<(i32, i32)>,
    picking_files: Arc<AtomicBool>,
}

impl Default for AppState {
    fn default() -> Self {
        AppState {
            store: Mutex::new(store::Store::default()),
            icons: Arc::new(icons::IconCache::default()),
            missing_cache: Arc::new(Mutex::new(HashMap::new())),
            cards: Mutex::new(Vec::new()),
            cards_epoch: AtomicU64::new(0),
            layer_state: Mutex::new(HashMap::new()),
            last_pointer_at: AtomicU64::new(0),
            boot_item: Mutex::new(None),
            card_rects: Mutex::new(HashMap::new()),
            last_resize_at: Mutex::new(HashMap::new()),
            preview_until: AtomicU64::new(0),
            preview_gen: AtomicU64::new(0),
            active_panel: Mutex::new(None),
            panel_session: AtomicU64::new(0),
            panel_buf_phys: Mutex::new((780, 930)),
            picking_files: Arc::new(AtomicBool::new(false)),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ViewItem {
    id: String,
    name: String,
    path: String,
    missing: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ViewFolder {
    id: String,
    name: String,
    x: f64,
    y: f64,
    items: Vec<ViewItem>,
    glyph: String,
    accent: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    folders: Vec<ViewFolder>,
    settings: store::Settings,
    monitors: Vec<window_layer::MonitorInfo>,
}

const MISSING_TTL_MS: u128 = 2500;

fn check_missing_cached(cache: &MissingCache, path: &str, force_refresh: bool) -> bool {
    let key = path.trim().to_ascii_lowercase();
    if !force_refresh {
        if let Ok(map) = cache.lock() {
            if let Some(&(missing, at)) = map.get(&key) {
                if at.elapsed().as_millis() < MISSING_TTL_MS {
                    return missing;
                }
            }
        }
    }
    let missing = !store::item_target_exists(path);
    if let Ok(mut map) = cache.lock() {
        map.insert(key, (missing, std::time::Instant::now()));
    }
    missing
}

fn build_snapshot(
    folders: Vec<store::Folder>,
    settings: store::Settings,
    missing_cache: &MissingCache,
    force_refresh: bool,
) -> Snapshot {
    let folders = folders
        .into_iter()
        .map(|f| ViewFolder {
            id: f.id,
            name: f.name,
            x: f.x,
            y: f.y,
            items: f
                .items
                .into_iter()
                .map(|it| {
                    let missing = check_missing_cached(missing_cache, &it.path, force_refresh);
                    ViewItem {
                        id: it.id,
                        name: it.name,
                        path: it.path,
                        missing,
                    }
                })
                .collect(),
            glyph: f.glyph,
            accent: f.accent,
        })
        .collect();
    let monitors = window_layer::all_monitors();
    Snapshot {
        folders,
        settings,
        monitors,
    }
}

fn snapshot(state: &AppState) -> Snapshot {
    let (folders, settings) = {
        let store = state.store.lock().unwrap();
        (store.folders.clone(), store.settings.clone())
    };
    build_snapshot(folders, settings, &state.missing_cache, false)
}

#[tauri::command]
fn get_monitors() -> Vec<window_layer::MonitorInfo> {
    window_layer::all_monitors()
}

fn broadcast(app: &AppHandle) {
    let app2 = app.clone();
    std::thread::spawn(move || {
        if let Some(w) = app2.get_webview_window("main") {
            let _ = w.emit("state-changed", ());
        }
        if let Some(w) = app2.get_webview_window("panel") {
            let _ = w.emit("state-changed", ());
        }
        let labels = app2
            .try_state::<AppState>()
            .map(|s| s.cards.lock().unwrap().clone())
            .unwrap_or_default();
        for label in labels {
            if let Some(w) = app2.get_webview_window(&label) {
                let _ = w.emit("state-changed", ());
            }
        }
    });
}

fn broadcast_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.emit("state-changed", ());
    }
}

// ---------------------------------------------------------------------------------------------
// Commands: data
// ---------------------------------------------------------------------------------------------

#[tauri::command]
async fn get_state(
    state: tauri::State<'_, AppState>,
    force_refresh: Option<bool>,
) -> Result<Snapshot, String> {
    let (folders, settings) = {
        let store = state.store.lock().unwrap();
        (store.folders.clone(), store.settings.clone())
    };
    let cache = Arc::clone(&state.missing_cache);
    let force = force_refresh.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || build_snapshot(folders, settings, &cache, force))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn log_ui(message: String) {
    std::thread::spawn(move || log_line(&format!("ui: {message}")));
}

#[tauri::command]
fn save_settings(app: AppHandle, state: tauri::State<AppState>, settings: store::Settings) -> Snapshot {
    {
        let mut s = state.store.lock().unwrap();
        s.settings = settings;
        s.save();
    }
    broadcast(&app);
    snapshot(&state)
}

#[tauri::command]
fn move_folder(app: AppHandle, state: tauri::State<AppState>, id: String, x: f64, y: f64) -> Snapshot {
    {
        let mut s = state.store.lock().unwrap();
        if let Some(f) = s.folders.iter_mut().find(|f| f.id == id) {
            f.x = x;
            f.y = y;
        }
        s.save();
    }
    broadcast_main(&app);
    snapshot(&state)
}

#[tauri::command]
fn rename_folder(app: AppHandle, state: tauri::State<AppState>, id: String, name: String) -> Snapshot {
    {
        let mut s = state.store.lock().unwrap();
        if let Some(f) = s.folders.iter_mut().find(|f| f.id == id) {
            f.name = name;
        }
        s.save();
    }
    broadcast(&app);
    snapshot(&state)
}

#[tauri::command]
fn set_category(
    app: AppHandle,
    state: tauri::State<AppState>,
    id: String,
    glyph: String,
    accent: String,
) -> Snapshot {
    let glyph = glyph.trim().chars().take(4).collect::<String>();
    let accent = normalize_accent(&accent);
    {
        let mut s = state.store.lock().unwrap();
        if let Some(f) = s.folders.iter_mut().find(|f| f.id == id) {
            f.glyph = glyph;
            f.accent = accent;
        }
        s.save();
    }
    broadcast(&app);
    snapshot(&state)
}

fn normalize_accent(raw: &str) -> String {
    let t = raw.trim();
    if t.len() != 7 || !t.starts_with('#') || !t[1..].chars().all(|c| c.is_ascii_hexdigit()) {
        return String::new();
    }
    t.to_ascii_lowercase()
}

static FOLDER_SEQ: AtomicU64 = AtomicU64::new(1);

fn create_folder_locked(store: &mut store::Store, name: String) {
    let ((wx, wy, ww, wh), dpr) = window_layer::primary_work_area_and_dpi();
    let step_x = (240.0 * dpr).round();
    let step_y = (160.0 * dpr).round();
    let pad = (48.0 * dpr).round();
    let cols = ((ww as f64 - 2.0 * pad) / step_x).floor().max(1.0) as usize;
    let rows = ((wh as f64 - 2.0 * pad) / step_y).floor().max(1.0) as usize;
    let max_x = ((wx + ww) as f64 - 240.0 * dpr).max(wx as f64 + pad);
    let max_y = ((wy + wh) as f64 - 160.0 * dpr).max(wy as f64 + pad);

    let mut chosen = (wx as f64 + pad, wy as f64 + pad);
    let mut found = false;
    let max_slots = (cols * rows).max(store.folders.len() + 1).min(200);
    for idx in 0..max_slots {
        let cx = (wx as f64 + pad + (idx % cols) as f64 * step_x).min(max_x);
        let cy = (wy as f64 + pad + (idx / cols) as f64 * step_y).min(max_y);
        let overlaps = store.folders.iter().any(|f| {
            (f.x - cx).abs() < step_x * 0.45 && (f.y - cy).abs() < step_y * 0.45
        });
        if !overlaps {
            chosen = (cx, cy);
            found = true;
            break;
        }
    }
    if !found {
        let n = store.folders.len();
        chosen = (
            (wx as f64 + pad + (n % cols) as f64 * step_x).min(max_x),
            (wy as f64 + pad + (n / cols) as f64 * step_y).min(max_y),
        );
    }
    let (x, y) = chosen;
    let seq = FOLDER_SEQ.fetch_add(1, Ordering::Relaxed) & 0xfff;
    let id = format!("f{:x}{:x}", now_ms(), seq);
    store.folders.push(store::Folder {
        id,
        name,
        x,
        y,
        items: Vec::new(),
        glyph: String::new(),
        accent: String::new(),
    });
    store.save();
}

#[tauri::command]
fn create_folder(app: AppHandle, state: tauri::State<AppState>, name: String) -> Snapshot {
    {
        let mut s = state.store.lock().unwrap();
        create_folder_locked(&mut s, name);
    }
    broadcast(&app);
    snapshot(&state)
}

#[tauri::command]
fn delete_folder(app: AppHandle, state: tauri::State<AppState>, id: String) -> Snapshot {
    let closing_panel = state
        .active_panel
        .lock()
        .unwrap()
        .as_ref()
        .map(|ap| ap.folder_id == id)
        .unwrap_or(false);
    if closing_panel {
        close_panel_and_hide(&app);
    }
    {
        let mut s = state.store.lock().unwrap();
        if let Some(f) = s.folders.iter().find(|f| f.id == id) {
            for it in &f.items {
                store::remove_vaulted_shortcut(&it.path);
            }
        }
        s.folders.retain(|f| f.id != id);
        s.save();
    }
    close_card_for(app.clone(), id);
    broadcast(&app);
    snapshot(&state)
}

#[tauri::command]
fn resolve_path(path: String) -> shell::PathInfo {
    shell::describe(&clean_path(&path))
}

fn clean_path(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"').trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        trimmed.replace('/', "\\")
    }
}

#[tauri::command]
fn drop_onto(app: AppHandle, folder: String, path: String) -> Result<String, String> {
    let label = format!("card-{folder}");
    let win = app
        .get_webview_window(&label)
        .ok_or_else(|| format!("no window for {label}"))?;
    let hwnd = hwnd_of(&win).ok_or("no hwnd")?;
    let p = PathBuf::from(clean_path(&path));
    if !shell::path_exists_win(&p) {
        return Err(format!("找不到：{}", p.display()));
    }
    drop_target::inject_into(hwnd, vec![p]);
    Ok(format!("dropped onto {label}"))
}

#[tauri::command]
fn add_items(app: AppHandle, state: tauri::State<AppState>, id: String, paths: Vec<String>) -> Snapshot {
    static ITEM_SEQ: AtomicU64 = AtomicU64::new(1);
    {
        let mut s = state.store.lock().unwrap();
        if let Some(f) = s.folders.iter_mut().find(|f| f.id == id) {
            for p in paths {
                let clean = clean_path(&p);
                if clean.trim().is_empty() {
                    continue;
                }
                let info = shell::describe(&clean);
                if f.items.iter().any(|i| {
                    i.path.eq_ignore_ascii_case(&clean)
                        || (!i.source_path.is_empty() && i.source_path.eq_ignore_ascii_case(&clean))
                }) {
                    continue;
                }
                let seq = ITEM_SEQ.fetch_add(1, Ordering::Relaxed);
                let item_id = format!("i{:x}{:x}", now_ms(), seq & 0xfff);
                let (stored_path, source_path) = match store::vault_shortcut(&item_id, &clean) {
                    Some(vaulted) => (vaulted, clean),
                    None => (clean, String::new()),
                };
                if let Ok(mut cache) = state.missing_cache.lock() {
                    cache.remove(&stored_path.trim().to_ascii_lowercase());
                }
                f.items.push(store::Item {
                    id: item_id,
                    name: info.name,
                    path: stored_path,
                    source_path,
                });
            }
        }
        s.save();
    }
    broadcast(&app);
    snapshot(&state)
}

#[tauri::command]
fn remove_item(app: AppHandle, state: tauri::State<AppState>, id: String, item: String) -> Snapshot {
    {
        let mut s = state.store.lock().unwrap();
        if let Some(f) = s.folders.iter_mut().find(|f| f.id == id) {
            if let Some(pos) = f.items.iter().position(|i| i.id == item) {
                let removed = f.items.remove(pos);
                store::remove_vaulted_shortcut(&removed.path);
            }
        }
        s.save();
    }
    broadcast(&app);
    snapshot(&state)
}

#[tauri::command]
fn remove_missing_items(app: AppHandle, state: tauri::State<AppState>, id: String) -> Snapshot {
    {
        let mut s = state.store.lock().unwrap();
        if let Some(f) = s.folders.iter_mut().find(|f| f.id == id) {
            let mut removed_paths = Vec::new();
            f.items.retain(|it| {
                let keep = store::item_target_exists(&it.path);
                if !keep {
                    removed_paths.push(it.path.clone());
                }
                keep
            });
            for p in removed_paths {
                if let Ok(mut cache) = state.missing_cache.lock() {
                    cache.remove(&p.trim().to_ascii_lowercase());
                }
                store::remove_vaulted_shortcut(&p);
            }
        }
        s.save();
    }
    broadcast(&app);
    snapshot(&state)
}

#[tauri::command]
fn reorder_item(
    app: AppHandle,
    state: tauri::State<AppState>,
    id: String,
    item: String,
    to: usize,
) -> Snapshot {
    {
        let mut s = state.store.lock().unwrap();
        if let Some(f) = s.folders.iter_mut().find(|f| f.id == id) {
            if let Some(from) = f.items.iter().position(|i| i.id == item) {
                let moved = f.items.remove(from);
                let target = to.min(f.items.len());
                f.items.insert(target, moved);
            }
        }
        s.save();
    }
    broadcast(&app);
    snapshot(&state)
}

#[tauri::command]
fn launch(state: tauri::State<AppState>, path: String) -> Result<(), String> {
    let is_url = shell::is_web_url(&path);
    let mut target = path.clone();
    if !is_url {
        let p = PathBuf::from(&path);
        if !shell::path_exists_win(&p) {
            let is_lnk = p
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("lnk"))
                .unwrap_or(false);
            let fallback = if is_lnk {
                let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                store::find_start_menu_shortcut(stem, &path)
            } else {
                None
            };
            if let Some(found) = fallback {
                target = found.to_string_lossy().to_string();
                log_line(&format!("launch: recovered missing '{path}' -> '{target}'"));
            } else {
                if let Ok(mut cache) = state.missing_cache.lock() {
                    cache.remove(&path.trim().to_ascii_lowercase());
                }
                let err = format!("找不到：{path}");
                log_line(&format!("launch failed for '{path}': {err}"));
                return Err(err);
            }
        }
    }
    shell::open_path(&target).inspect_err(|err| {
        if let Ok(mut cache) = state.missing_cache.lock() {
            cache.remove(&path.trim().to_ascii_lowercase());
        }
        log_line(&format!("launch failed for '{target}': {err}"));
    })
}

#[tauri::command]
async fn icon_for(
    state: tauri::State<'_, AppState>,
    path: String,
    size: Option<u32>,
) -> Result<Option<String>, String> {
    let cache = Arc::clone(&state.icons);
    let sz = size.unwrap_or(48) as usize;
    tauri::async_runtime::spawn_blocking(move || cache.get(&path, sz))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn icons_batch(
    state: tauri::State<'_, AppState>,
    requests: Vec<(String, u32)>,
) -> Result<Vec<Option<String>>, String> {
    let cache = Arc::clone(&state.icons);
    tauri::async_runtime::spawn_blocking(move || {
        requests
            .into_iter()
            .map(|(p, sz)| cache.get(&p, sz as usize))
            .collect()
    })
    .await
    .map_err(|e| e.to_string())
}

struct PickingGuard(Arc<AtomicBool>);
impl Drop for PickingGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

#[tauri::command]
async fn pick_files(
    window: WebviewWindow,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<String>, String> {
    if state
        .picking_files
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Ok(Vec::new());
    }
    let guard = PickingGuard(Arc::clone(&state.picking_files));
    // Parent the modal file dialog to `main` when opened from Settings; keep ownerless from `panel`
    // because `panel` lives in the non-activating desktop band.
    let owner_raw = if window.label() == "main" {
        hwnd_of(&window).map(|h| h.0 as isize)
    } else {
        None
    };
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        shell::pick_files(owner_raw)
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn read_clipboard_files() -> Vec<String> {
    shell::read_clipboard_files()
}

fn arrange_folders_locked(store: &mut store::Store) {
    let ((wx, wy, ww, wh), dpr) = window_layer::primary_work_area_and_dpi();
    let icon = store.settings.preview_icon_size;
    let labels = store.settings.show_labels;
    let cell = icon + 8.0;
    let card_w = 3.0 * cell + 8.0;
    let card_h = cell + if labels { 24.0 } else { 0.0 };
    let pad_px = (28.0 * dpr).round() as i32;
    let step_x = ((card_w + 26.0) * dpr).round() as i32;
    let step_y = ((card_h + 44.0) * dpr).round() as i32;
    let card_w_px = (card_w * dpr).round() as i32;
    let card_h_px = ((card_h + 24.0) * dpr).round() as i32;
    let max_x = wx + ww - pad_px - card_w_px;
    let max_y = wy + wh - pad_px - card_h_px;

    let mut cx = wx + pad_px;
    let mut cy = wy + pad_px;
    for folder in &mut store.folders {
        folder.x = cx as f64;
        folder.y = cy as f64;
        cy += step_y;
        if cy > max_y {
            cy = wy + pad_px;
            cx += step_x;
            if cx > max_x {
                cx = wx + pad_px;
            }
        }
    }
    store.save();
}

fn arrange_folders_inner(app: &AppHandle) {
    close_panel_and_hide(app);
    if let Some(state) = app.try_state::<AppState>() {
        let mut s = state.store.lock().unwrap();
        arrange_folders_locked(&mut s);
    }
    broadcast(app);
}

#[tauri::command]
fn arrange_folders(app: AppHandle, state: tauri::State<AppState>) -> Snapshot {
    close_panel_and_hide(&app);
    {
        let mut s = state.store.lock().unwrap();
        arrange_folders_locked(&mut s);
    }
    broadcast(&app);
    snapshot(&state)
}

// ---------------------------------------------------------------------------------------------
// Commands: window layer
// ---------------------------------------------------------------------------------------------

#[cfg(windows)]
fn allow_external_drop(window: &tauri::WebviewWindow) {
    let _ = window.with_webview(|inner| unsafe {
        use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller4;
        use windows::core::Interface;
        let controller = inner.controller();
        if let Ok(c4) = controller.cast::<ICoreWebView2Controller4>() {
            let _ = c4.SetAllowExternalDrop(true);
        }
    });
}

#[cfg(not(windows))]
fn allow_external_drop(_window: &tauri::WebviewWindow) {}

#[cfg(windows)]
fn set_webview_bg_color(window: &tauri::WebviewWindow, a: u8, r: u8, g: u8, b: u8) {
    let _ = window.with_webview(move |inner| unsafe {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            ICoreWebView2Controller2, COREWEBVIEW2_COLOR,
        };
        use windows::core::Interface;
        let controller = inner.controller();
        if let Ok(c2) = controller.cast::<ICoreWebView2Controller2>() {
            let _ = c2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                A: a,
                R: r,
                G: g,
                B: b,
            });
        }
    });
}

#[cfg(not(windows))]
fn set_webview_bg_color(_window: &tauri::WebviewWindow, _a: u8, _r: u8, _g: u8, _b: u8) {}

fn hwnd_of(window: &WebviewWindow) -> Option<windows::Win32::Foundation::HWND> {
    window
        .hwnd()
        .ok()
        .map(|h| windows::Win32::Foundation::HWND(h.0 as _))
}

fn logical_for(window: &WebviewWindow, x: f64, y: f64, w: f64, h: f64) -> (f64, f64, f64, f64) {
    let dpi = {
        let system = unsafe { windows::Win32::UI::HiDpi::GetDpiForSystem() } as f64;
        let system = if system > 0.0 { system / 96.0 } else { 1.0 };
        match hwnd_of(window) {
            Some(hwnd) => {
                let own = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd) } as f64;
                let own = if own > 0.0 { own / 96.0 } else { 1.0 };
                own.max(system)
            }
            None => window.scale_factor().unwrap_or(system),
        }
    };
    let dpi = if dpi > 0.0 { dpi } else { 1.0 };
    (x / dpi, y / dpi, w / dpi, h / dpi)
}

fn main_hwnd_of(app: &AppHandle) -> Option<windows::Win32::Foundation::HWND> {
    app.get_webview_window("main")
        .filter(|m| m.is_visible().unwrap_or(false))
        .and_then(|m| hwnd_of(&m))
}

fn apply_layer_policy(window: &WebviewWindow) {
    let app = window.app_handle();
    let label = window.label().to_string();
    if label == "main" || label == "panel" {
        return;
    }
    let Some(state) = app.try_state::<AppState>() else { return };
    let Some(hwnd) = hwnd_of(window) else { return };
    let preview_active = now_ms() < state.preview_until.load(Ordering::Relaxed);
    let main_hwnd = main_hwnd_of(app);

    let already_shown = {
        let mut map = state.layer_state.lock().unwrap();
        let st = map.entry(label.clone()).or_default();
        let visible = window.is_visible().unwrap_or(false);
        let minimised = window_layer::window_is_minimised(hwnd);
        let placed = st.shown && visible && !minimised;
        st.shown = true;
        placed
    };

    if !already_shown {
        window_layer::make_tool_window(hwnd);
        window_layer::make_framed(hwnd);
        if preview_active {
            window_layer::raise_for_preview(hwnd);
        } else {
            window_layer::show_in_desktop_band(hwnd, main_hwnd);
        }
    } else if !preview_active {
        // Fast O(1) invariant check: handles Win+D and ensures card stays below all normal apps.
        window_layer::ensure_desktop_band(hwnd, main_hwnd);
    }
}

#[tauri::command]
fn ensure_card_window(
    app: AppHandle,
    folder_id: String,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> Result<String, String> {
    let label = format!("card-{folder_id}");
    if app.get_webview_window(&label).is_some() {
        return Ok(label);
    }
    if let Some(state) = app.try_state::<AppState>() {
        let mut cards = state.cards.lock().unwrap();
        if cards.contains(&label) {
            return Ok(label);
        }
        cards.push(label.clone());
        state.cards_epoch.fetch_add(1, Ordering::Relaxed);
    }
    log_line(&format!(
        "ensure_card_window {} init={}x{}+{}+{}",
        folder_id,
        w.round(),
        h.round(),
        x.round(),
        y.round()
    ));
    spawn_card_window(app, label.clone(), folder_id, x, y, w, h);
    Ok(label)
}

fn spawn_card_window(
    app: AppHandle,
    label: String,
    folder_id: String,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) {
    // Building a WebView2 host blocks the calling thread, so spawn it off the IPC thread.
    std::thread::spawn(move || {
        let url = format!("index.html?folder={folder_id}");
        let built = tauri::WebviewWindowBuilder::new(&app, &label, tauri::WebviewUrl::App(url.into()))
            .title("")
            .inner_size(w.max(32.0), h.max(32.0))
            .position(x, y)
            .decorations(false)
            .transparent(true)
            .shadow(false)
            .always_on_top(false)
            .skip_taskbar(true)
            .resizable(false)
            .focused(false)
            .visible(false)
            .disable_drag_drop_handler()
            .build();
        log_line(&format!("spawn card {label}: built={}", built.is_ok()));
        match built {
            Ok(win) => {
                let win_main = win.clone();
                let label_main = label.clone();
                let _ = win.run_on_main_thread(move || {
                    if let Some(hwnd) = hwnd_of(&win_main) {
                        unsafe {
                            use windows::Win32::UI::WindowsAndMessaging::{
                                SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER,
                            };
                            let _ = SetWindowPos(
                                hwnd,
                                None,
                                x.round() as i32,
                                y.round() as i32,
                                (w.round() as i32).max(32),
                                (h.round() as i32).max(32),
                                SWP_NOACTIVATE | SWP_NOZORDER,
                            );
                        }
                        window_layer::register_card_hwnd(hwnd);
                        window_layer::make_tool_window(hwnd);
                        window_layer::set_activatable(hwnd, false);
                        window_layer::disable_dwm_transitions(hwnd);
                        set_webview_bg_color(&win_main, 0, 0, 0, 0);
                        allow_external_drop(&win_main);
                        window_layer::install_hit_hook(hwnd);
                        if !drop_target::install(hwnd) {
                            log_line(&format!("drop target FAILED: {label_main}"));
                        }
                        window_layer::make_framed(hwnd);
                    }
                });
                if let Some(state) = app.try_state::<AppState>() {
                    state
                        .last_resize_at
                        .lock()
                        .unwrap()
                        .insert(label.clone(), std::time::Instant::now());
                }
            }
            Err(e) => {
                log_line(&format!("card window failed: {label}: {e}"));
                if let Some(state) = app.try_state::<AppState>() {
                    state.cards.lock().unwrap().retain(|l| l != &label);
                    state.cards_epoch.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    });
}

fn spawn_panel_window(app: AppHandle) {
    let ((wx, wy, ww, wh), dpr) = window_layer::primary_work_area_and_dpi();
    let bw = ((PANEL_BUF_W_CSS * dpr).round() as i32).clamp(360, ww);
    let bh = ((PANEL_BUF_H_CSS * dpr).round() as i32).clamp(320, wh);
    if let Some(state) = app.try_state::<AppState>() {
        *state.panel_buf_phys.lock().unwrap() = (bw, bh);
    }
    if app.get_webview_window("panel").is_some() {
        return;
    }
    std::thread::spawn(move || {
        let built = tauri::WebviewWindowBuilder::new(
            &app,
            "panel",
            tauri::WebviewUrl::App("index.html?role=panel".into()),
        )
        .title("")
        .inner_size(bw as f64, bh as f64)
        .position(wx as f64, wy as f64)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(false)
        .skip_taskbar(true)
        .resizable(false)
        .focused(false)
        .visible(false)
        .disable_drag_drop_handler()
        .build();
        log_line(&format!("spawn panel: built={} buf={}x{}", built.is_ok(), bw, bh));
        if let Ok(win) = built {
            let win_main = win.clone();
            let _ = win.run_on_main_thread(move || {
                if let Some(hwnd) = hwnd_of(&win_main) {
                    unsafe {
                        use windows::Win32::UI::WindowsAndMessaging::{
                            SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER,
                        };
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            wx,
                            wy,
                            bw,
                            bh,
                            SWP_NOACTIVATE | SWP_NOZORDER,
                        );
                    }
                    window_layer::set_panel_hwnd(hwnd);
                    window_layer::make_tool_window(hwnd);
                    window_layer::set_activatable(hwnd, false);
                    window_layer::disable_dwm_transitions(hwnd);
                    set_webview_bg_color(&win_main, 0, 0, 0, 0);
                    allow_external_drop(&win_main);
                    window_layer::install_hit_hook(hwnd);
                    window_layer::set_hit_rects(hwnd, Vec::new());
                    if !drop_target::install(hwnd) {
                        log_line("drop target FAILED: panel");
                    }
                    window_layer::make_framed(hwnd);
                    let hwnd_raw = hwnd.0 as isize;
                    let _ = win_main.with_webview(move |inner| {
                        let hwnd = windows::Win32::Foundation::HWND(hwnd_raw as *mut core::ffi::c_void);
                        unsafe {
                            let _ = inner.controller().SetBounds(windows::Win32::Foundation::RECT {
                                left: 0,
                                top: 0,
                                right: bw,
                                bottom: bh,
                            });
                        }
                        let _ = set_view_bounds(hwnd, bw, bh);
                    });
                }
            });
        } else if let Err(e) = built {
            log_line(&format!("panel window failed: {e}"));
        }
    });
}

fn ensure_initial_cards(app: &AppHandle, folders: &[store::Folder], settings: &store::Settings) {
    let cell = settings.preview_icon_size + 8.0;
    let card_w = 3.0 * cell + 8.0;
    let card_h = cell + if settings.show_labels { 24.0 } else { 0.0 };

    for f in folders {
        let mon = window_layer::monitor_for_point(f.x + 1.0, f.y + 1.0);
        let card_w_phys = (card_w * mon.dpr).round();
        let card_h_phys = (card_h * mon.dpr).round();
        let pad_phys = (CARD_PAD_CSS * mon.dpr).round();
        let pad_bot_phys = (CARD_PAD_BOTTOM_CSS * mon.dpr).round();
        let min_x = mon.x as f64 + pad_phys;
        let max_x = ((mon.x + mon.w) as f64 - card_w_phys - pad_phys).max(min_x);
        let min_y = mon.y as f64 + pad_phys;
        let max_y = ((mon.y + mon.h) as f64 - card_h_phys - pad_bot_phys).max(min_y);
        let cx = f.x.clamp(min_x, max_x).round();
        let cy = f.y.clamp(min_y, max_y).round();
        let x = cx - pad_phys;
        let y = cy - pad_phys;
        let w = card_w_phys + 2.0 * pad_phys;
        let h = card_h_phys + pad_phys + pad_bot_phys;
        let _ = ensure_card_window(
            app.clone(),
            f.id.clone(),
            x.round(),
            y.round(),
            w.round(),
            h.round(),
        );
    }
}

fn emit_active_panel_changed(app: &AppHandle, folder_id: Option<&str>) {
    let labels = app
        .try_state::<AppState>()
        .map(|s| s.cards.lock().unwrap().clone())
        .unwrap_or_default();
    for label in labels {
        if let Some(w) = app.get_webview_window(&label) {
            let _ = w.emit("active-panel-changed", folder_id);
        }
    }
}

fn close_panel_inner(app: &AppHandle) -> u64 {
    let Some(state) = app.try_state::<AppState>() else {
        return 0;
    };
    let session = state.panel_session.fetch_add(1, Ordering::Relaxed) + 1;
    *state.active_panel.lock().unwrap() = None;
    if let Some(win) = app.get_webview_window("panel") {
        if let Some(hwnd) = hwnd_of(&win) {
            window_layer::set_hit_rects(hwnd, Vec::new());
            window_layer::set_activatable(hwnd, false);
        }
        let _ = win.emit(
            "panel-state",
            serde_json::json!({
                "session": session,
                "active": Option::<ActivePanel>::None,
            }),
        );
    }
    emit_active_panel_changed(app, None);
    session
}

fn close_panel_and_hide(app: &AppHandle) {
    close_panel_inner(app);
    if let Some(win) = app.get_webview_window("panel") {
        if let Some(hwnd) = hwnd_of(&win) {
            window_layer::hide_window(hwnd);
        }
    }
}

#[tauri::command]
fn open_panel(
    app: AppHandle,
    state: tauri::State<AppState>,
    req: ActivePanel,
) -> Result<u64, String> {
    let Some(win) = app.get_webview_window("panel") else {
        spawn_panel_window(app);
        return Err("panel initializing".into());
    };
    let Some(hwnd) = hwnd_of(&win) else {
        return Err("no panel hwnd".into());
    };
    window_layer::set_panel_hwnd(hwnd);

    let session = state.panel_session.fetch_add(1, Ordering::Relaxed) + 1;
    *state.active_panel.lock().unwrap() = Some(req.clone());

    let mon = window_layer::monitor_for_point(
        req.card_x + req.card_w * 0.5,
        req.card_y + req.card_h * 0.5,
    );
    let want_bw = ((PANEL_BUF_W_CSS * mon.dpr).round() as i32).clamp(360, mon.w);
    let want_bh = ((PANEL_BUF_H_CSS * mon.dpr).round() as i32).clamp(320, mon.h);
    let pad = (CARD_PAD_CSS * mon.dpr).round() as i32;
    let want_x = req.panel_x.round() as i32 - pad;
    let want_y = req.panel_y.round() as i32 - pad;
    let max_x = (mon.x + mon.w - want_bw).max(mon.x);
    let max_y = (mon.y + mon.h - want_bh).max(mon.y);
    let win_x = want_x.clamp(mon.x, max_x);
    let win_y = want_y.clamp(mon.y, max_y);
    let local_left = req.panel_x - win_x as f64;
    let local_top = req.panel_y - win_y as f64;

    let size_changed = {
        let mut buf = state.panel_buf_phys.lock().unwrap();
        let changed = buf.0 != want_bw || buf.1 != want_bh;
        if changed {
            *buf = (want_bw, want_bh);
        }
        changed
    };

    let _ = win.emit(
        "panel-state",
        serde_json::json!({
            "session": session,
            "active": req,
            "winX": win_x,
            "winY": win_y,
            "bufW": want_bw,
            "bufH": want_bh,
            "dpr": mon.dpr,
        }),
    );

    window_layer::set_hit_rects(hwnd, vec![(local_left, local_top, req.panel_w, req.panel_h)]);
    if size_changed {
        resize_card_bounds(&win, hwnd, win_x, win_y, want_bw, want_bh, None);
        unsafe {
            use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_SHOWNOACTIVATE};
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    } else {
        unsafe {
            use windows::Win32::UI::WindowsAndMessaging::{
                SetWindowPos, ShowWindow, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_SHOWNOACTIVATE,
            };
            let _ = SetWindowPos(
                hwnd,
                None,
                win_x,
                win_y,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
            );
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }

    let preview_active = now_ms() < state.preview_until.load(Ordering::Relaxed);
    if preview_active {
        window_layer::raise_for_preview(hwnd);
    } else {
        window_layer::raise_within_desktop_band(hwnd, main_hwnd_of(&app));
    }

    emit_active_panel_changed(&app, Some(&req.folder_id));
    Ok(session)
}

#[tauri::command]
fn close_panel(app: AppHandle) -> u64 {
    close_panel_inner(&app)
}

#[tauri::command]
fn hide_panel_if_idle(app: AppHandle, state: tauri::State<AppState>, session: u64) {
    if state.panel_session.load(Ordering::Relaxed) != session {
        return;
    }
    if state.active_panel.lock().unwrap().is_some() {
        return;
    }
    if let Some(win) = app.get_webview_window("panel") {
        if let Some(hwnd) = hwnd_of(&win) {
            window_layer::set_activatable(hwnd, false);
            window_layer::hide_window(hwnd);
        }
    }
}

#[tauri::command]
fn get_active_panel(state: tauri::State<AppState>) -> Option<ActivePanel> {
    state.active_panel.lock().unwrap().clone()
}

#[tauri::command]
fn close_card_for(app: AppHandle, folder_id: String) {
    let label = format!("card-{folder_id}");
    if let Some(state) = app.try_state::<AppState>() {
        let closing_panel = state
            .active_panel
            .lock()
            .unwrap()
            .as_ref()
            .map(|ap| ap.folder_id == folder_id)
            .unwrap_or(false);
        if closing_panel {
            close_panel_and_hide(&app);
        }
        state.cards.lock().unwrap().retain(|l| l != &label);
        state.cards_epoch.fetch_add(1, Ordering::Relaxed);
        state.layer_state.lock().unwrap().remove(&label);
        state.card_rects.lock().unwrap().remove(&label);
        state.last_resize_at.lock().unwrap().remove(&label);
    }
    if let Some(w) = app.get_webview_window(&label) {
        let _ = w.hide();
        let w2 = w.clone();
        let _ = w.run_on_main_thread(move || {
            if let Some(hwnd) = hwnd_of(&w2) {
                window_layer::unregister_card_hwnd(hwnd);
                drop_target::uninstall(hwnd);
                window_layer::remove_hit_hook(hwnd);
            }
            let _ = w2.close();
        });
    }
}

fn force_view(hwnd: windows::Win32::Foundation::HWND, w: f64, h: f64) {
    let (cw, ch) = ((w.round() as i32).clamp(1, 4096), (h.round() as i32).clamp(1, 4096));
    if cw <= 8 || ch <= 8 {
        return;
    }
    let _ = set_view_bounds(hwnd, cw, ch);
}

fn set_view_bounds(hwnd: windows::Win32::Foundation::HWND, cw: i32, ch: i32) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER};
    unsafe {
        match windows::Win32::UI::WindowsAndMessaging::FindWindowExW(
            Some(hwnd),
            None,
            windows::core::w!("WRY_WEBVIEW"),
            None,
        ) {
            Ok(host) => {
                let _ = SetWindowPos(host, None, 0, 0, cw, ch, SWP_NOACTIVATE | SWP_NOZORDER);
                true
            }
            Err(_) => false,
        }
    }
}

fn client_size(hwnd: windows::Win32::Foundation::HWND) -> Option<(f64, f64)> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
    let mut r = RECT::default();
    unsafe { GetClientRect(hwnd, &mut r).ok()? };
    Some(((r.right - r.left) as f64, (r.bottom - r.top) as f64))
}

#[tauri::command]
fn fit_window(
    window: WebviewWindow,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    _full: Option<bool>,
    _shrink: Option<bool>,
) -> Result<(), String> {
    if let Some(app) = window.app_handle().try_state::<AppState>() {
        let mut map = app.last_resize_at.lock().unwrap();
        let now = std::time::Instant::now();
        if let Some(slot) = map.get_mut(window.label()) {
            *slot = now;
        } else {
            map.insert(window.label().to_string(), now);
        }
    }
    if let Some(hwnd) = hwnd_of(&window) {
        let ix = x.round() as i32;
        let iy = y.round() as i32;
        let iw = (w.round() as i32).max(32);
        let ih = (h.round() as i32).max(32);
        let same_size = window_layer::outer_rect(hwnd)
            .map(|(_, _, cw, ch)| (cw - iw).abs() <= 1 && (ch - ih).abs() <= 1)
            .unwrap_or(false);

        if same_size {
            // Fast drag-move path: zero resize, zero WebView2 re-layout, zero DWM flicker.
            unsafe {
                use windows::Win32::UI::WindowsAndMessaging::{
                    SetWindowPos, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
                };
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    ix,
                    iy,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE,
                );
            }
            let settled = window_layer::outer_rect(hwnd)
                .map(|(rx, ry, rw, rh)| {
                    (rx - ix).abs() <= 1
                        && (ry - iy).abs() <= 1
                        && (rw - iw).abs() <= 1
                        && (rh - ih).abs() <= 1
                })
                .unwrap_or(true);
            if settled {
                return Ok(());
            }
        }

        resize_card_bounds(&window, hwnd, ix, iy, iw, ih, None);
        return Ok(());
    }

    let (lx, ly, lw, lh) = logical_for(&window, x, y, w, h);
    window
        .set_size(tauri::LogicalSize::new(lw.max(32.0), lh.max(32.0)))
        .map_err(|e| e.to_string())?;
    window
        .set_position(tauri::LogicalPosition::new(lx, ly))
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
fn set_card_focusable(window: WebviewWindow, focusable: bool) {
    if let Some(hwnd) = hwnd_of(&window) {
        window_layer::set_activatable(hwnd, focusable);
        if focusable {
            let _ = window.set_focus();
        }
    }
}

#[tauri::command]
fn hide_self(window: WebviewWindow) -> Result<(), String> {
    if let Some(hwnd) = hwnd_of(&window) {
        window_layer::hide_window(hwnd);
        Ok(())
    } else {
        window.hide().map_err(|e| e.to_string())
    }
}

#[tauri::command]
fn set_hit_rects(window: WebviewWindow, rects: Vec<(f64, f64, f64, f64)>) {
    let Some(hwnd) = hwnd_of(&window) else { return };
    window_layer::set_hit_rects(hwnd, rects);
}

#[derive(serde::Serialize)]
struct ClientBox {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

fn resize_card_bounds(
    window: &WebviewWindow,
    hwnd: windows::Win32::Foundation::HWND,
    ix: i32,
    iy: i32,
    iw: i32,
    ih: i32,
    band: Option<(Option<windows::Win32::Foundation::HWND>, bool, bool)>,
) {
    let hwnd_raw = hwnd.0 as isize;
    let label = window.label().to_string();
    let band_info = band.and_then(|(m, preview, raise_siblings)| {
        if preview {
            None
        } else {
            Some((m.map(|h| h.0 as isize).unwrap_or(0), raise_siblings))
        }
    });
    let _ = window.with_webview(move |inner| {
        let hwnd = windows::Win32::Foundation::HWND(hwnd_raw as *mut core::ffi::c_void);
        window_layer::make_framed(hwnd);
        unsafe {
            use windows::Win32::UI::WindowsAndMessaging::{
                SetWindowPos, SWP_NOACTIVATE, SWP_NOCOPYBITS, SWP_NOZORDER,
            };
            if let Err(e) = SetWindowPos(
                hwnd,
                None,
                ix,
                iy,
                iw,
                ih,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOCOPYBITS,
            ) {
                log_line(&format!(
                    "fit warn {label}: SetWindowPos {iw}x{ih} failed: {e:?}"
                ));
            }
            // Crossing a mixed-DPI monitor seam triggers synchronous WM_DPICHANGED whose default
            // Tao handler may apply Windows' suggested rect; pin exact physical bounds once more.
            if let Some((rx, ry, rw, rh)) = window_layer::outer_rect(hwnd) {
                if (rx - ix).abs() > 1
                    || (ry - iy).abs() > 1
                    || (rw - iw).abs() > 1
                    || (rh - ih).abs() > 1
                {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        ix,
                        iy,
                        iw,
                        ih,
                        SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOCOPYBITS,
                    );
                }
            }
        }
        if let Some((mraw, raise_siblings)) = band_info {
            let main_h = if mraw == 0 {
                None
            } else {
                Some(windows::Win32::Foundation::HWND(
                    mraw as *mut core::ffi::c_void,
                ))
            };
            if raise_siblings {
                window_layer::raise_within_desktop_band(hwnd, main_h);
            } else {
                window_layer::ensure_desktop_band(hwnd, main_h);
            }
        }
        let (cw, ch) = client_size(hwnd).unwrap_or((iw as f64, ih as f64));
        let (icw, ich) = ((cw.round() as i32).max(32), (ch.round() as i32).max(32));
        let controller = inner.controller();
        unsafe {
            let mut host = windows::Win32::Foundation::HWND::default();
            if controller.ParentWindow(&mut host).is_ok() && !host.is_invalid() {
                force_view(host, icw as f64, ich as f64);
            }
            let _ = controller.NotifyParentWindowPositionChanged();
            let _ = controller.SetBounds(windows::Win32::Foundation::RECT {
                left: 0,
                top: 0,
                right: icw,
                bottom: ich,
            });
        }
        let _ = set_view_bounds(hwnd, icw, ich);
    });
}

#[tauri::command]
fn restate_card(
    window: WebviewWindow,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    _settle: Option<bool>,
    raise: Option<bool>,
) -> Result<(), String> {
    let Some(hwnd) = hwnd_of(&window) else {
        return Err("no window".into());
    };
    let preview_active = window
        .app_handle()
        .try_state::<AppState>()
        .map(|app| {
            app.last_resize_at
                .lock()
                .unwrap()
                .insert(window.label().to_string(), std::time::Instant::now());
            now_ms() < app.preview_until.load(Ordering::Relaxed)
        })
        .unwrap_or(false);
    let ix = x.round() as i32;
    let iy = y.round() as i32;
    let iw = (w.round() as i32).max(32);
    let ih = (h.round() as i32).max(32);
    let main_hwnd = main_hwnd_of(window.app_handle());
    resize_card_bounds(
        &window,
        hwnd,
        ix,
        iy,
        iw,
        ih,
        Some((main_hwnd, preview_active, raise.unwrap_or(false))),
    );
    Ok(())
}

/// Process-wide handle so OLE drop targets can highlight the hovered card.
pub(crate) static APP_HANDLE: std::sync::OnceLock<AppHandle> = std::sync::OnceLock::new();

pub(crate) fn notify_drag_hint(hwnd: windows::Win32::Foundation::HWND, on: bool) {
    let Some(handle) = APP_HANDLE.get().cloned() else { return };
    let root = window_layer::root_of(hwnd);
    if root.0.is_null() {
        return;
    }
    if let Some(pw) = handle.get_webview_window("panel") {
        if hwnd_of(&pw) == Some(root) {
            let _ = pw.emit("drag-hint", on);
            return;
        }
    }
    let live = handle
        .try_state::<AppState>()
        .map(|s| s.cards.lock().unwrap().clone())
        .unwrap_or_default();
    for label in live {
        if let Some(win) = handle.get_webview_window(&label) {
            if hwnd_of(&win) == Some(root) {
                let _ = win.emit("drag-hint", on);
                break;
            }
        }
    }
}

#[tauri::command]
fn client_rect(window: WebviewWindow) -> Option<ClientBox> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
    let hwnd = hwnd_of(&window)?;
    unsafe {
        let mut r = windows::Win32::Foundation::RECT::default();
        GetClientRect(hwnd, &mut r).ok()?;
        let mut pt = POINT { x: 0, y: 0 };
        if !ClientToScreen(hwnd, &mut pt).as_bool() {
            return None;
        }
        Some(ClientBox {
            x: pt.x as f64,
            y: pt.y as f64,
            w: (r.right - r.left) as f64,
            h: (r.bottom - r.top) as f64,
        })
    }
}

#[tauri::command]
fn covers(
    state: tauri::State<AppState>,
    window: WebviewWindow,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> f64 {
    let label = window.label().to_string();
    let rect = (
        x.round() as i32,
        y.round() as i32,
        w.round() as i32,
        h.round() as i32,
    );
    let mut map = state.card_rects.lock().unwrap();
    map.insert(label, rect);
    let live = state.cards.lock().unwrap().clone();
    map.retain(|l, _| live.contains(l));
    // Native DWM Z-order handles occlusion directly; cards never hide themselves when apps open.
    0.0
}

#[tauri::command]
fn keep_card_alive(_window: WebviewWindow) {}

#[tauri::command]
fn keep_card_topmost(window: WebviewWindow) {
    if let Some(hwnd) = hwnd_of(&window) {
        let main_hwnd = main_hwnd_of(window.app_handle());
        window_layer::ensure_desktop_band(hwnd, main_hwnd);
    }
}

#[tauri::command]
fn frontend_ready(window: WebviewWindow) {
    if window.label() == "panel" {
        let w2 = window.clone();
        let _ = window.run_on_main_thread(move || {
            if let Some(hwnd) = hwnd_of(&w2) {
                let _ = drop_target::install(hwnd);
            }
        });
        return;
    }
    apply_layer_policy(&window);
    if window.label().starts_with("card-") {
        let w2 = window.clone();
        let _ = window.run_on_main_thread(move || {
            if let Some(hwnd) = hwnd_of(&w2) {
                // WebView2 creates Chrome_RenderWidgetHostHWND asynchronously; register once more.
                let _ = drop_target::install(hwnd);
            }
        });
    }
    let app = window.app_handle().clone();
    let labels = app
        .try_state::<AppState>()
        .map(|s| s.cards.lock().unwrap().clone())
        .unwrap_or_default();
    for label in labels {
        if let Some(w) = app.get_webview_window(&label) {
            apply_layer_policy(&w);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Heartbeat: pointer broadcast & layer check
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Serialize)]
struct PointerPayload {
    x: f64,
    y: f64,
    s: f64,
    down: bool,
    held: u64,
    t: u64,
}

fn start_watcher(app: AppHandle) {
    std::thread::spawn(move || {
        #[cfg(windows)]
        window_layer::set_thread_dpi_awareness();
        #[cfg(windows)]
        let sleeper = window_layer::HighResSleeper::new();

        let mut cached: Vec<(String, tauri::WebviewWindow)> = Vec::new();
        let mut last_cards_epoch: u64 = u64::MAX;
        let mut was_near: HashMap<String, bool> = HashMap::new();
        let mut last_pointer: Option<(f64, f64, bool)> = None;
        let mut hold: Option<u64> = None;
        let mut drag_owner: Option<String> = None;

        let mut last_policy = std::time::Instant::now();
        let mut last_mon_check = std::time::Instant::now();
        let mut last_monitors = window_layer::all_monitors();

        loop {
            if let Some(state) = app.try_state::<AppState>() {
                let epoch = state.cards_epoch.load(Ordering::Relaxed);
                if epoch != last_cards_epoch {
                    let labels = state.cards.lock().unwrap().clone();
                    cached = labels
                        .iter()
                        .filter_map(|l| app.get_webview_window(l).map(|w| (l.clone(), w)))
                        .collect();
                    was_near.retain(|k, _| cached.iter().any(|(l, _)| l == k));
                    if cached.len() == labels.len() {
                        last_cards_epoch = epoch;
                    }
                }
            }

            let now = std::time::Instant::now();
            let mut any_near = false;
            let mut is_down = false;
            let active_panel = app
                .try_state::<AppState>()
                .and_then(|s| s.active_panel.lock().unwrap().clone());
            let panel_is_active = active_panel.is_some();

            if let Some((px, py)) = window_layer::cursor_screen_pos() {
                let down = window_layer::left_button_down();
                is_down = down;
                let prev_down = last_pointer.map(|p| p.2).unwrap_or(false);
                let moved = match last_pointer {
                    Some((lx, ly, ld)) => lx != px || ly != py || ld != down,
                    None => true,
                };
                if !down {
                    drag_owner = None;
                    hold = None;
                }
                if moved {
                    last_pointer = Some((px, py, down));
                    let stamp = now_ms();
                    let held = if down { press_since(&mut hold, stamp) } else { 0 };
                    let payload = PointerPayload {
                        x: px,
                        y: py,
                        s: 1.0,
                        down,
                        held,
                        t: stamp,
                    };
                    let leave_payload = PointerPayload {
                        x: -9999.0,
                        y: -9999.0,
                        s: 1.0,
                        down: false,
                        held: 0,
                        t: stamp,
                    };
                    if let Some(state) = app.try_state::<AppState>() {
                        state.last_pointer_at.store(stamp, Ordering::Relaxed);
                    }
                    let main_hwnd = main_hwnd_of(&app);
                    let preview_active = app
                        .try_state::<AppState>()
                        .map(|s| stamp < s.preview_until.load(Ordering::Relaxed))
                        .unwrap_or(false);
                    let picking_files = app
                        .try_state::<AppState>()
                        .map(|s| s.picking_files.load(Ordering::Relaxed))
                        .unwrap_or(false);

                    // Check the active panel BEFORE cards so an expanded panel covering a sibling
                    // card always takes pointer/drag ownership first.
                    if active_panel.is_some() {
                        if let Some(pw) = app.get_webview_window("panel") {
                            if let Some(phwnd) = hwnd_of(&pw) {
                                let exposed_panel = drag_owner.as_deref() == Some("panel")
                                    || window_layer::is_pointer_on_desktop_or_panel(px, py, phwnd);
                                if down
                                    && !prev_down
                                    && exposed_panel
                                    && drag_owner.is_none()
                                    && window_layer::is_hit_screen(phwnd, px, py)
                                {
                                    drag_owner = Some("panel".to_string());
                                }
                                if exposed_panel {
                                    any_near = true;
                                    let _ = pw.emit("cursor-moved", &payload);
                                } else {
                                    let _ = pw.emit("cursor-moved", &leave_payload);
                                    if down && !prev_down && !picking_files {
                                        close_panel_inner(&app);
                                    }
                                }
                            }
                        }
                    }

                    const NEAR_MARGIN: f64 = 240.0;
                    for (label, w) in &cached {
                        let Some(hwnd) = hwnd_of(w) else { continue };
                        let (in_rect, near) = window_layer::outer_rect(hwnd)
                            .map(|(rx, ry, rw, rh)| {
                                let inside = px >= rx as f64
                                    && px <= (rx + rw) as f64
                                    && py >= ry as f64
                                    && py <= (ry + rh) as f64;
                                let nearby = px >= rx as f64 - NEAR_MARGIN
                                    && px <= (rx + rw) as f64 + NEAR_MARGIN
                                    && py >= ry as f64 - NEAR_MARGIN
                                    && py <= (ry + rh) as f64 + NEAR_MARGIN;
                                (inside, nearby)
                            })
                            .unwrap_or((false, false));

                        let is_owner = drag_owner.as_deref() == Some(label.as_str());
                        let exposed = if is_owner {
                            true
                        } else if near || in_rect {
                            window_layer::is_pointer_on_desktop_or_card(px, py, hwnd)
                        } else {
                            false
                        };

                        if down
                            && !prev_down
                            && in_rect
                            && exposed
                            && drag_owner.is_none()
                            && window_layer::is_hit_screen(hwnd, px, py)
                        {
                            drag_owner = Some(label.clone());
                            if !preview_active {
                                window_layer::raise_within_desktop_band(hwnd, main_hwnd);
                            }
                        }

                        let prev_near = was_near.get(label).copied().unwrap_or(false);
                        if is_owner || (near && exposed) {
                            any_near = true;
                            let _ = w.emit("cursor-moved", &payload);
                            was_near.insert(label.clone(), true);
                        } else if prev_near {
                            // Cursor moved onto an app window / panel covering this card (or left its area):
                            // send a clean leave so hover/drag never activates underneath.
                            let _ = w.emit("cursor-moved", &leave_payload);
                            was_near.insert(label.clone(), false);
                        }
                    }
                }

                if !window_layer::any_mouse_button_down() {
                    drop_target::clear_stale_hint();
                }

                let dropped = drop_target::take_dropped();
                if !dropped.paths.is_empty() {
                    let drop_root = dropped
                        .window
                        .filter(|h| !h.0.is_null())
                        .map(window_layer::root_of)
                        .filter(|h| !h.0.is_null());
                    let panel_win = app.get_webview_window("panel");
                    let dropped_on_panel = match (drop_root, panel_win.as_ref().and_then(hwnd_of)) {
                        (Some(dr), Some(ph)) => dr == ph,
                        _ => false,
                    };
                    if dropped_on_panel {
                        if let (Some(ap), Some(pw)) = (active_panel.as_ref(), panel_win.as_ref()) {
                            let _ = pw.emit(
                                "files-dropped",
                                serde_json::json!({
                                    "folder": ap.folder_id,
                                    "paths": dropped
                                        .paths
                                        .iter()
                                        .map(|p| p.to_string_lossy().to_string())
                                        .collect::<Vec<_>>(),
                                }),
                            );
                        }
                    } else {
                        let target = drop_root.and_then(|h| {
                            cached
                                .iter()
                                .find(|(_, w)| hwnd_of(w) == Some(h))
                                .map(|(l, _)| l.clone())
                        });
                        if let Some(t) = target {
                            if let Some((_, w)) = cached.iter().find(|(l, _)| l == &t) {
                                if t.strip_prefix("card-").is_some() {
                                    let _ = w.emit(
                                        "files-dropped",
                                        serde_json::json!({
                                            "folder": t.trim_start_matches("card-"),
                                            "paths": dropped
                                                .paths
                                                .iter()
                                                .map(|p| p.to_string_lossy().to_string())
                                                .collect::<Vec<_>>(),
                                        }),
                                    );
                                }
                            }
                        } else {
                            log_line(&format!(
                                "drop: ignored unmatched drop root={drop_root:?} ({} paths)",
                                dropped.paths.len()
                            ));
                        }
                    }
                }
            }

            // Maintain native desktop band (below all normal apps, above desktop host / Win+D).
            // Never contend with active drags or recent resizes/moves.
            if !(is_down && drag_owner.is_some()) && now.duration_since(last_policy).as_millis() >= 120 {
                last_policy = now;
                let res_map = app
                    .try_state::<AppState>()
                    .map(|state| state.last_resize_at.lock().unwrap().clone())
                    .unwrap_or_default();
                for (label, w) in &cached {
                    if let Some(t) = res_map.get(label) {
                        if now.duration_since(*t).as_millis() < 250 {
                            continue;
                        }
                    }
                    apply_layer_policy(w);
                }
                if panel_is_active {
                    let preview_active = app
                        .try_state::<AppState>()
                        .map(|s| now_ms() < s.preview_until.load(Ordering::Relaxed))
                        .unwrap_or(false);
                    if !preview_active {
                        if let Some(pw) = app.get_webview_window("panel") {
                            if pw.is_visible().unwrap_or(false) {
                                if let Some(phwnd) = hwnd_of(&pw) {
                                    window_layer::ensure_desktop_band(phwnd, main_hwnd_of(&app));
                                }
                            }
                        }
                    }
                }
            }

            // Detect display hot-plug, resolution, DPI, or taskbar work-area changes.
            if now.duration_since(last_mon_check).as_millis() >= 1000 {
                last_mon_check = now;
                let cur_monitors = window_layer::all_monitors();
                if cur_monitors != last_monitors {
                    last_monitors = cur_monitors.clone();
                    close_panel_and_hide(&app);
                    if let Some(w) = app.get_webview_window("main") {
                        let _ = w.emit("monitors-changed", &cur_monitors);
                    }
                    if let Some(w) = app.get_webview_window("panel") {
                        let _ = w.emit("monitors-changed", &cur_monitors);
                    }
                    for (_, w) in &cached {
                        let _ = w.emit("monitors-changed", &cur_monitors);
                    }
                }
            }

            // Dynamic cadence: 4ms (~250Hz) while dragging, hovering, or panel open; 8ms (~125Hz) idle.
            let sleep_ms = if (is_down && drag_owner.is_some()) || any_near || panel_is_active {
                4
            } else {
                8
            };
            #[cfg(windows)]
            sleeper.sleep_ms(sleep_ms);
            #[cfg(not(windows))]
            std::thread::sleep(std::time::Duration::from_millis(sleep_ms));
        }
    });
}

// ---------------------------------------------------------------------------------------------
// Tray / lifecycle
// ---------------------------------------------------------------------------------------------

pub(crate) fn show_manager(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

const PREVIEW_MS: u64 = 30_000;

fn start_preview(app: &AppHandle) {
    let app2 = app.clone();
    let my_gen = if let Some(state) = app.try_state::<AppState>() {
        state
            .preview_until
            .store(now_ms() + PREVIEW_MS, Ordering::Relaxed);
        state.preview_gen.fetch_add(1, Ordering::Relaxed) + 1
    } else {
        return;
    };
    std::thread::spawn(move || {
        let deadline = now_ms() + PREVIEW_MS;
        while now_ms() < deadline {
            let active = app2
                .try_state::<AppState>()
                .map(|s| s.preview_gen.load(Ordering::Relaxed) == my_gen)
                .unwrap_or(false);
            if !active {
                return;
            }
            if let Some(state) = app2.try_state::<AppState>() {
                let labels = state.cards.lock().unwrap().clone();
                for label in labels {
                    if let Some(w) = app2.get_webview_window(&label) {
                        if let Some(hwnd) = hwnd_of(&w) {
                            window_layer::raise_for_preview(hwnd);
                        }
                    }
                }
                if let Some(pw) = app2.get_webview_window("panel") {
                    if pw.is_visible().unwrap_or(false) {
                        if let Some(hwnd) = hwnd_of(&pw) {
                            window_layer::raise_for_preview(hwnd);
                        }
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        if let Some(state) = app2.try_state::<AppState>() {
            if state.preview_gen.load(Ordering::Relaxed) != my_gen {
                return;
            }
            state.preview_until.store(0, Ordering::Relaxed);
            let main_hwnd = main_hwnd_of(&app2);
            let labels = state.cards.lock().unwrap().clone();
            for label in labels {
                if let Some(w) = app2.get_webview_window(&label) {
                    if let Some(hwnd) = hwnd_of(&w) {
                        window_layer::ensure_desktop_band(hwnd, main_hwnd);
                    }
                }
            }
            if let Some(pw) = app2.get_webview_window("panel") {
                if pw.is_visible().unwrap_or(false) {
                    if let Some(hwnd) = hwnd_of(&pw) {
                        window_layer::ensure_desktop_band(hwnd, main_hwnd);
                    }
                }
            }
        }
    });
}

#[tauri::command]
fn preview_seconds() -> u64 {
    PREVIEW_MS / 1000
}

#[tauri::command]
fn start_desktop_preview(app: AppHandle) -> u64 {
    start_preview(&app);
    PREVIEW_MS / 1000
}

#[tauri::command]
fn autostart_enabled() -> bool {
    autostart::enabled()
}

#[tauri::command]
fn set_autostart(state: tauri::State<AppState>, on: bool) -> Result<bool, String> {
    autostart::set_enabled(on)?;
    let now_on = autostart::enabled();
    if let Some(check) = state.boot_item.lock().unwrap().clone() {
        let _ = check.set_checked(now_on);
    }
    Ok(now_on)
}

fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "打开设置", true, None::<&str>)?;
    let add = MenuItem::with_id(app, "add", "新建集合", true, None::<&str>)?;
    let reload = MenuItem::with_id(app, "reload", "重新排列卡片", true, None::<&str>)?;
    let preview = MenuItem::with_id(app, "preview", "预览集合（30 秒）", true, None::<&str>)?;
    let boot = CheckMenuItem::with_id(
        app,
        "boot",
        "开机自动启动",
        true,
        autostart::enabled(),
        None::<&str>,
    )?;
    if let Some(state) = app.try_state::<AppState>() {
        *state.boot_item.lock().unwrap() = Some(boot.clone());
    }
    let quit = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &open,
            &add,
            &reload,
            &preview,
            &PredefinedMenuItem::separator(app)?,
            &boot,
            &PredefinedMenuItem::separator(app)?,
            &quit,
        ],
    )?;

    let mut builder = TrayIconBuilder::with_id("docklet-tray")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .tooltip("桌面集合");
    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }
    builder
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show_manager(app),
            "add" => {
                if let Some(state) = app.try_state::<AppState>() {
                    let mut s = state.store.lock().unwrap();
                    let name = format!("集合 {}", s.folders.len() + 1);
                    create_folder_locked(&mut s, name);
                }
                broadcast(app);
            }
            "reload" => arrange_folders_inner(app),
            "preview" => start_preview(app),
            "boot" => {
                let want = !autostart::enabled();
                let _ = autostart::set_enabled(want);
                let now_on = autostart::enabled();
                if let Some(state) = app.try_state::<AppState>() {
                    if let Some(check) = state.boot_item.lock().unwrap().clone() {
                        let _ = check.set_checked(now_on);
                    }
                }
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.emit("autostart-changed", now_on);
                }
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_manager(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(windows)]
    {
        if window_layer::is_low_integrity_process() {
            window_layer::show_warning_box(
                "桌面集合 - 无法在受限目录运行",
                "当前程序位于 Windows 低完整性（受限权限）目录，WebView2 无法在此运行。\n\n请将程序移动到常规目录（或使用安装包安装到默认目录）后再启动。",
            );
            return;
        }
        if !single_instance::acquire_or_notify() {
            return;
        }
    }

    unsafe {
        let extra = "--disable-renderer-backgrounding --disable-background-timer-throttling --disable-backgrounding-occluded-windows --disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,CalculateNativeWinOcclusion";
        std::env::set_var(
            "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
            std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS")
                .map(|v| format!("{v} {extra}"))
                .unwrap_or_else(|_| extra.to_string()),
        );
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            get_state,
            get_monitors,
            log_ui,
            save_settings,
            move_folder,
            rename_folder,
            set_category,
            create_folder,
            delete_folder,
            resolve_path,
            add_items,
            drop_onto,
            remove_item,
            remove_missing_items,
            reorder_item,
            launch,
            icon_for,
            icons_batch,
            pick_files,
            read_clipboard_files,
            arrange_folders,
            ensure_card_window,
            close_card_for,
            open_panel,
            close_panel,
            hide_panel_if_idle,
            get_active_panel,
            fit_window,
            set_card_focusable,
            preview_seconds,
            start_desktop_preview,
            autostart_enabled,
            set_autostart,
            hide_self,
            keep_card_alive,
            keep_card_topmost,
            set_hit_rects,
            restate_card,
            client_rect,
            covers,
            frontend_ready,
        ])
        .setup(|app| {
            log_line("setup: starting");
            let _ = APP_HANDLE.set(app.handle().clone());
            let mut store = store::Store::load();
            let healed = store.heal_and_vault_shortcuts();
            log_line(&format!("setup: loaded {} collections", store.folders.len()));
            if healed > 0 {
                log_line(&format!("setup: vaulted/healed {healed} shortcuts"));
            }
            #[cfg(windows)]
            autostart::sync_on_startup();
            #[cfg(windows)]
            single_instance::start_wake_listener(app.handle().clone());
            let folders_clone = store.folders.clone();
            let settings_clone = store.settings.clone();
            let icon_cache = {
                let state = app.state::<AppState>();
                *state.store.lock().unwrap() = store;
                Arc::clone(&state.icons)
            };
            {
                let warm_folders = folders_clone.clone();
                let icon_sz = settings_clone.preview_icon_size as usize;
                std::thread::spawn(move || {
                    for f in warm_folders {
                        for it in f.items {
                            if !it.path.is_empty() {
                                let _ = icon_cache.get(&it.path, icon_sz);
                                let _ = icon_cache.get(&it.path, 32);
                            }
                        }
                    }
                });
            }
            if let Some(w) = app.get_webview_window("main") {
                #[cfg(windows)]
                {
                    if let Some(hwnd) = hwnd_of(&w) {
                        window_layer::apply_dark_chrome(hwnd);
                    }
                    set_webview_bg_color(&w, 255, 20, 23, 32);
                }
                let _ = w.hide();
            }
            ensure_initial_cards(app.handle(), &folders_clone, &settings_clone);
            spawn_panel_window(app.handle().clone());
            build_tray(app.handle())?;
            start_watcher(app.handle().clone());
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
