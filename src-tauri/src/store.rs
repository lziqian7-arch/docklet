//! Persistent store for the desktop collections.
//!
//! One JSON file holds everything the user configured: the collections (each a named set of
//! programs) and the appearance settings. It is written atomically through a temp file so a crash
//! mid-save can never leave a truncated config behind - losing a collection is far worse than
//! losing the last pixel tweak.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const CONFIG_VERSION: u32 = 2;

/// One member of a collection: a program, document, folder or URL.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    pub name: String,
    /// Absolute path, or a `http(s)://` URL. Empty for a placeholder slot.
    #[serde(default)]
    pub path: String,
    /// Original path when a `.lnk`/`.url` shortcut was copied into the private vault.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source_path: String,
}

/// A collection: the thing on the desktop that shows the first two members and opens the rest.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Folder {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub x: f64,
    #[serde(default)]
    pub y: f64,
    #[serde(default = "default_items")]
    pub items: Vec<Item>,
    /// Emoji or single character shown as the category badge, like the glyph Windows puts on a
    /// Start-menu category. Empty means "no badge", so an older config renders exactly as before.
    #[serde(default)]
    pub glyph: String,
    /// Accent colour of the badge, `#rrggbb`. Empty falls back to the default accent.
    #[serde(default)]
    pub accent: String,
}

fn default_items() -> Vec<Item> {
    Vec::new()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    /// Icon edge in logical pixels; 48 matches the Explorer desktop exactly.
    #[serde(default = "d_icon")]
    pub preview_icon_size: f64,
    #[serde(default = "d_true")]
    pub show_labels: bool,
    /// How many icons per row inside the expanded panel.
    #[serde(default = "d_columns")]
    pub icon_columns: u32,
    /// Expand after the pointer rests on a card this long.
    #[serde(default = "d_open")]
    pub hover_open_delay: u64,
    /// Collapse this long after the pointer leaves.
    #[serde(default = "d_close")]
    pub hover_close_delay: u64,
    /// A press must last this long before moving it picks a collection up, so a click never nags
    /// the layout. Same rule Windows uses for dragging things off the desktop.
    #[serde(default = "d_hold")]
    pub drag_hold_delay: u64,
    #[serde(default = "d_expand")]
    pub expand_duration: u64,
    #[serde(default = "d_collapse")]
    pub collapse_duration: u64,
    /// Glass strength of a card, 0..1.
    #[serde(default = "d_opacity")]
    pub card_opacity: f64,
    #[serde(default = "d_radius")]
    pub card_radius: f64,
}

fn d_icon() -> f64 { 48.0 }
fn d_true() -> bool { true }
fn d_columns() -> u32 { 4 }
fn d_open() -> u64 { 220 }
fn d_close() -> u64 { 320 }
fn d_hold() -> u64 { 220 }
fn d_expand() -> u64 { 180 }
fn d_collapse() -> u64 { 150 }
fn d_opacity() -> f64 { 0.72 }
fn d_radius() -> f64 { 20.0 }

impl Default for Settings {
    fn default() -> Self {
        Settings {
            preview_icon_size: d_icon(),
            show_labels: d_true(),
            icon_columns: d_columns(),
            hover_open_delay: d_open(),
            hover_close_delay: d_close(),
            drag_hold_delay: d_hold(),
            expand_duration: d_expand(),
            collapse_duration: d_collapse(),
            card_opacity: d_opacity(),
            card_radius: d_radius(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Store {
    #[serde(default = "version")]
    pub version: u32,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub folders: Vec<Folder>,
}

fn version() -> u32 { CONFIG_VERSION }

impl Default for Store {
    fn default() -> Self {
        Store {
            version: CONFIG_VERSION,
            settings: Settings::default(),
            folders: Vec::new(),
        }
    }
}

pub fn config_path() -> Option<PathBuf> {
    let appdata = std::env::var("APPDATA").ok()?;
    Some(
        PathBuf::from(appdata)
            .join("DockletDesktopFolders")
            .join("config.json"),
    )
}

pub fn shortcuts_dir() -> Option<PathBuf> {
    let appdata = std::env::var("APPDATA").ok()?;
    Some(
        PathBuf::from(appdata)
            .join("DockletDesktopFolders")
            .join("shortcuts"),
    )
}

fn is_shortcut_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("lnk") || e.eq_ignore_ascii_case("url"))
        .unwrap_or(false)
}

/// True when an item's path (and resolved `.lnk` target, when applicable) exists on disk or is a URL.
pub fn item_target_exists(path: &str) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return false;
    }
    if crate::shell::is_web_url(trimmed) {
        return true;
    }
    let p = Path::new(trimmed);
    if !crate::shell::path_exists_win(p) {
        return false;
    }
    let is_lnk = p
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("lnk"))
        .unwrap_or(false);
    if is_lnk {
        let info = crate::shell::inspect_shortcut(trimmed);
        if let Some(ref target) = info.target {
            if !target.is_empty() {
                return crate::shell::path_exists_win(Path::new(target));
            }
        }
    }
    true
}

fn is_in_vault(path: &str) -> bool {
    let Some(dir) = shortcuts_dir() else {
        return false;
    };
    let Some(parent) = Path::new(path).parent() else {
        return false;
    };
    parent
        .to_string_lossy()
        .eq_ignore_ascii_case(&dir.to_string_lossy())
}

/// Copy a `.lnk` / `.url` shortcut into `%APPDATA%\DockletDesktopFolders\shortcuts\<id>.<ext>`
/// so deleting the desktop shortcut later never breaks the icon or launch target.
pub fn vault_shortcut(item_id: &str, src: &str) -> Option<String> {
    if !is_shortcut_path(src) || !Path::new(src).is_file() {
        return None;
    }
    if is_in_vault(src) {
        return Some(src.to_string());
    }
    let dir = shortcuts_dir()?;
    std::fs::create_dir_all(&dir).ok()?;
    let ext = Path::new(src)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_else(|| "lnk".to_string());
    let dest = dir.join(format!("{item_id}.{ext}"));
    std::fs::copy(src, &dest).ok()?;
    Some(dest.to_string_lossy().to_string())
}

/// Remove a previously vaulted shortcut copy (strictly scoped to the private vault directory).
pub fn remove_vaulted_shortcut(path: &str) {
    if is_in_vault(path) {
        let _ = std::fs::remove_file(path);
    }
}

fn walk_for_shortcut(dir: &Path, depth: usize, stems: &[String]) -> Option<PathBuf> {
    if depth > 4 {
        return None;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return None;
    };
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if ft.is_dir() {
            subdirs.push(path);
            continue;
        }
        if !ft.is_file() {
            continue;
        }
        let is_lnk = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("lnk"))
            .unwrap_or(false);
        if !is_lnk {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let lower = stem.to_ascii_lowercase();
        if lower.contains("uninstall") || lower.contains("卸载") {
            continue;
        }
        if stems.iter().any(|cand| *cand == lower) {
            return Some(path);
        }
    }
    for sub in subdirs {
        if let Some(found) = walk_for_shortcut(&sub, depth + 1, stems) {
            return Some(found);
        }
    }
    None
}

/// Search Windows Start Menu & Public Desktop for a `.lnk` matching `name` or `orig_path` stem.
pub fn find_start_menu_shortcut(name: &str, orig_path: &str) -> Option<PathBuf> {
    let mut stems = Vec::new();
    for raw in [
        Some(name.trim()),
        Path::new(orig_path).file_stem().and_then(|s| s.to_str()),
    ]
    .into_iter()
    .flatten()
    {
        let clean = raw.trim().to_ascii_lowercase();
        if !clean.is_empty() && !stems.contains(&clean) {
            stems.push(clean);
        }
    }
    if stems.is_empty() {
        return None;
    }

    let mut roots = Vec::new();
    if let Ok(pd) = std::env::var("ProgramData") {
        roots.push(
            PathBuf::from(pd)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
        );
    }
    if let Ok(ad) = std::env::var("APPDATA") {
        roots.push(
            PathBuf::from(ad)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
        );
    }
    roots.push(PathBuf::from(r"C:\Users\Public\Desktop"));

    for root in roots {
        if root.is_dir() {
            if let Some(found) = walk_for_shortcut(&root, 0, &stems) {
                return Some(found);
            }
        }
    }
    None
}

impl Store {
    /// Ensure all live shortcuts are copied into the private vault and self-heal any missing
    /// `.lnk` paths by matching against Windows Start Menu / Public Desktop shortcuts.
    pub fn heal_and_vault_shortcuts(&mut self) -> usize {
        let mut changed = 0usize;
        for folder in &mut self.folders {
            for item in &mut folder.items {
                if !is_shortcut_path(&item.path) && !is_shortcut_path(&item.source_path) {
                    continue;
                }
                if Path::new(&item.path).is_file() {
                    if !is_in_vault(&item.path) {
                        if let Some(vaulted) = vault_shortcut(&item.id, &item.path) {
                            if item.source_path.is_empty() {
                                item.source_path = item.path.clone();
                            }
                            item.path = vaulted;
                            changed += 1;
                        }
                    }
                } else {
                    let found = find_start_menu_shortcut(&item.name, &item.path).or_else(|| {
                        if !item.source_path.is_empty() {
                            find_start_menu_shortcut(&item.name, &item.source_path)
                        } else {
                            None
                        }
                    });
                    if let Some(found_path) = found {
                        let found_str = found_path.to_string_lossy().to_string();
                        if let Some(vaulted) = vault_shortcut(&item.id, &found_str) {
                            if item.source_path.is_empty() {
                                item.source_path = item.path.clone();
                            }
                            item.path = vaulted;
                            crate::log_line(&format!(
                                "heal: recovered '{}' from '{}'",
                                item.name, found_str
                            ));
                            changed += 1;
                        }
                    }
                }
            }
        }
        if changed > 0 {
            self.save();
        }
        changed
    }
    /// Load, or start from the defaults when the file is missing or unreadable.
    ///
    /// A corrupt file is renamed to `config.broken.json` instead of being silently overwritten,
    /// so the collections are still recoverable by hand.
    pub fn load() -> Self {
        let Some(p) = config_path() else {
            return Store::default();
        };
        let Ok(text) = std::fs::read_to_string(&p) else {
            return Store::default();
        };
        match serde_json::from_str::<Store>(&text) {
            Ok(mut s) => {
                s.version = CONFIG_VERSION;
                s
            }
            Err(_) => {
                let broken = p.with_file_name("config.broken.json");
                let _ = std::fs::rename(&p, &broken);
                Store::default()
            }
        }
    }

    pub fn save(&self) {
        let Some(p) = config_path() else { return };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let Ok(text) = serde_json::to_string_pretty(self) else { return };
        // Write beside the target, then swap: a half-written config.json is unrecoverable.
        let tmp = p.with_extension("json.tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }
}
