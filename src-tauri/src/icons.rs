//! Shell icon extraction: high-DPI icon -> PNG data URL without shortcut arrow overlays.

#![cfg(windows)]

use base64::Engine;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{mpsc, Mutex};
use windows::core::PCWSTR;
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetDIBits, GetObjectW,
    ReleaseDC, SelectObject, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
    HDC, HGDIOBJ,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SHDefExtractIconW, SHGetFileInfoW,
    SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_USEFILEATTRIBUTES, SIIGBF,
    SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, DrawIconEx, DI_NORMAL, HICON};

pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
pub const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Convert a BGRA buffer (possibly premultiplied) into straight RGBA bytes.
fn bgra_to_rgba(bgra: &[u8]) -> Option<Vec<u8>> {
    let px_count = bgra.len() / 4;
    if px_count == 0 {
        return None;
    }
    let mut any_alpha = false;
    let mut any_rgb = false;
    let mut premultiplied = true;
    for chunk in bgra.chunks_exact(4) {
        let (b, g, r, a) = (chunk[0], chunk[1], chunk[2], chunk[3]);
        if a > 0 {
            any_alpha = true;
        }
        if r > 0 || g > 0 || b > 0 {
            any_rgb = true;
        }
        if a > 0 && a < 255 && (r > a || g > a || b > a) {
            premultiplied = false;
        }
    }
    if any_rgb && !any_alpha {
        // Legacy 24bpp icon without alpha mask: let HICON fallback draw proper mask alpha.
        return None;
    }
    let mut rgba = vec![0u8; px_count * 4];
    for (i, chunk) in bgra.chunks_exact(4).enumerate() {
        let (mut b, mut g, mut r, a) = (chunk[0], chunk[1], chunk[2], chunk[3]);
        if a == 0 {
            r = 0;
            g = 0;
            b = 0;
        } else if premultiplied && a < 255 {
            let a32 = a as u32;
            r = (((r as u32) * 255 + a32 / 2) / a32).min(255) as u8;
            g = (((g as u32) * 255 + a32 / 2) / a32).min(255) as u8;
            b = (((b as u32) * 255 + a32 / 2) / a32).min(255) as u8;
        }
        rgba[i * 4] = r;
        rgba[i * 4 + 1] = g;
        rgba[i * 4 + 2] = b;
        rgba[i * 4 + 3] = a;
    }
    Some(rgba)
}

/// Extract an HBITMAP via `IShellItemImageFactory` (high-res icon, no overlay for real targets).
fn image_factory_rgba(path: &str, size: usize) -> Option<(u32, u32, Vec<u8>)> {
    let _com = crate::shell::ComGuard::enter();
    let w = wide(path);
    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None).ok()?;
        let flags = SIIGBF(SIIGBF_ICONONLY.0 | SIIGBF_BIGGERSIZEOK.0);
        let hbm: HBITMAP = factory
            .GetImage(
                SIZE {
                    cx: size as i32,
                    cy: size as i32,
                },
                flags,
            )
            .ok()?;

        let mut bm = BITMAP::default();
        let got = GetObjectW(
            HGDIOBJ(hbm.0),
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bm as *mut BITMAP as *mut _),
        );
        if got == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 {
            let _ = DeleteObject(HGDIOBJ(hbm.0));
            return None;
        }
        let bw = bm.bmWidth as usize;
        let bh = bm.bmHeight as usize;
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = bw as i32;
        bmi.bmiHeader.biHeight = -(bh as i32); // top-down
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB.0;

        let mut bgra = vec![0u8; bw * bh * 4];
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let lines = GetDIBits(
            mem,
            hbm,
            0,
            bh as u32,
            Some(bgra.as_mut_ptr() as *mut _),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        let _ = DeleteObject(HGDIOBJ(hbm.0));

        if lines == 0 {
            return None;
        }
        let rgba = bgra_to_rgba(&bgra)?;
        Some((bw as u32, bh as u32, rgba))
    }
}

/// Extract an icon by file + resource index (`SHDefExtractIconW`).
fn extract_indexed_rgba(icon_file: &str, index: i32, size: usize) -> Option<(u32, u32, Vec<u8>)> {
    let w = wide(icon_file);
    let mut hicon = HICON::default();
    let hr = unsafe {
        SHDefExtractIconW(
            PCWSTR(w.as_ptr()),
            index,
            0,
            Some(&mut hicon),
            None,
            (size as u32).clamp(16, 256),
        )
    };
    if hr.is_err() || hicon.0.is_null() {
        return None;
    }
    let rgba = hicon_to_rgba(hicon, size);
    unsafe {
        let _ = DestroyIcon(hicon);
    }
    rgba.map(|px| (size as u32, size as u32, px))
}

fn shell_hicon(path: &str) -> Option<HICON> {
    let exists = crate::shell::path_exists_win(Path::new(path));
    let attrs = if Path::new(path).is_dir() {
        FILE_ATTRIBUTE_DIRECTORY
    } else {
        FILE_ATTRIBUTE_NORMAL
    };
    let mut flags = SHGFI_ICON | SHGFI_LARGEICON;
    if !exists {
        flags |= SHGFI_USEFILEATTRIBUTES;
    }
    let mut info = SHFILEINFOW::default();
    let w = wide(path);
    let res = unsafe {
        SHGetFileInfoW(
            PCWSTR(w.as_ptr()),
            windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(attrs),
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            flags,
        )
    };
    if res == 0 || info.hIcon.0.is_null() {
        return None;
    }
    Some(info.hIcon)
}

/// Render an HICON into a square RGBA buffer at `size` px, keeping alpha.
fn hicon_to_rgba(icon: HICON, size: usize) -> Option<Vec<u8>> {
    unsafe {
        let screen: HDC = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = size as i32;
        bmi.bmiHeader.biHeight = -(size as i32); // top-down
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB.0;
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0);
        let dib = match dib {
            Ok(h) => h,
            Err(_) => {
                let _ = DeleteDC(mem);
                ReleaseDC(None, screen);
                return None;
            }
        };
        let old: HGDIOBJ = SelectObject(mem, dib.into());
        // Clear to transparent.
        std::ptr::write_bytes(bits as *mut u8, 0, size * size * 4);
        let ok = DrawIconEx(mem, 0, 0, icon, size as i32, size as i32, 0, None, DI_NORMAL).is_ok();
        let mut rgba = vec![0u8; size * size * 4];
        let mut any_rgb = false;
        let mut any_alpha = false;
        if ok && !bits.is_null() {
            let src = std::slice::from_raw_parts(bits as *const u8, size * size * 4);
            for i in 0..(size * size) {
                let b = src[i * 4];
                let g = src[i * 4 + 1];
                let r = src[i * 4 + 2];
                let a = src[i * 4 + 3];
                if a > 0 {
                    any_alpha = true;
                }
                if r > 0 || g > 0 || b > 0 {
                    any_rgb = true;
                }
                rgba[i * 4] = r;
                rgba[i * 4 + 1] = g;
                rgba[i * 4 + 2] = b;
                rgba[i * 4 + 3] = a;
            }
            // Legacy mask-only HICONs draw onto a black DIB leaving alpha = 0 everywhere; re-draw
            // onto white and recover true mask transparency from the delta.
            if any_rgb && !any_alpha {
                std::ptr::write_bytes(bits as *mut u8, 0xFF, size * size * 4);
                if DrawIconEx(mem, 0, 0, icon, size as i32, size as i32, 0, None, DI_NORMAL)
                    .is_ok()
                {
                    let wsrc = std::slice::from_raw_parts(bits as *const u8, size * size * 4);
                    for i in 0..(size * size) {
                        let wb_b = wsrc[i * 4] as i32;
                        let wb_g = wsrc[i * 4 + 1] as i32;
                        let wb_r = wsrc[i * 4 + 2] as i32;
                        let dr = (wb_r - rgba[i * 4] as i32).clamp(0, 255);
                        let dg = (wb_g - rgba[i * 4 + 1] as i32).clamp(0, 255);
                        let db = (wb_b - rgba[i * 4 + 2] as i32).clamp(0, 255);
                        let a = (255 - (dr + dg + db) / 3).clamp(0, 255) as u8;
                        rgba[i * 4 + 3] = a;
                    }
                }
            }
        }
        SelectObject(mem, old);
        let _ = DeleteObject(dib.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        if ok { Some(rgba) } else { None }
    }
}

fn shell_hicon_rgba(path: &str, size: usize) -> Option<(u32, u32, Vec<u8>)> {
    let _com = crate::shell::ComGuard::enter();
    let h = shell_hicon(path)?;
    let rgba = hicon_to_rgba(h, size);
    unsafe {
        let _ = DestroyIcon(h);
    }
    rgba.map(|px| (size as u32, size as u32, px))
}

fn is_icon_library(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            matches!(
                e.to_ascii_lowercase().as_str(),
                "dll" | "icl" | "cpl" | "ocx" | "mun" | "mui"
            )
        })
        .unwrap_or(false)
}

fn extract_icon_location(icon_file: &str, icon_index: i32, render_size: usize) -> Option<(u32, u32, Vec<u8>)> {
    if !crate::shell::path_exists_win(Path::new(icon_file)) {
        return None;
    }
    if icon_index == 0 && !is_icon_library(icon_file) {
        if let Some(res) = image_factory_rgba(icon_file, render_size) {
            return Some(res);
        }
    }
    if let Some(res) = extract_indexed_rgba(icon_file, icon_index, render_size) {
        return Some(res);
    }
    if icon_index == 0 {
        if let Some(res) = image_factory_rgba(icon_file, render_size) {
            return Some(res);
        }
    }
    None
}

fn extract_best_rgba(path: &str, render_size: usize) -> Option<(u32, u32, Vec<u8>)> {
    if crate::shell::is_web_url(path) {
        // Avoid `.com` URLs being misclassified as MS-DOS `.COM` executables by SHGetFileInfoW.
        return shell_hicon_rgba("shortcut.url", render_size);
    }

    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();

    if ext == "lnk" {
        let info = crate::shell::inspect_shortcut(path);
        if let Some(ref icon_file) = info.icon_path {
            if let Some(res) = extract_icon_location(icon_file, info.icon_index, render_size) {
                return Some(res);
            }
        }
        if let Some(ref target) = info.target {
            if crate::shell::path_exists_win(Path::new(target)) {
                if let Some(res) = image_factory_rgba(target, render_size) {
                    return Some(res);
                }
                if let Some(res) = shell_hicon_rgba(target, render_size) {
                    return Some(res);
                }
            }
        }
        // Store / UWP shortcuts (empty GetPath) or missing target: SHGetFileInfoW resolves the
        // real app icon (whereas IShellItemImageFactory(SIIGBF_ICONONLY) on a .lnk returns a blank sheet).
        if let Some(res) = shell_hicon_rgba(path, render_size) {
            return Some(res);
        }
        return image_factory_rgba(path, render_size);
    }

    if ext == "url" {
        let (icon_file, icon_index) = crate::shell::inspect_url_shortcut(path);
        if let Some(ref icon_file) = icon_file {
            if let Some(res) = extract_icon_location(icon_file, icon_index, render_size) {
                return Some(res);
            }
        }
        if let Some(res) = shell_hicon_rgba(path, render_size) {
            return Some(res);
        }
        return image_factory_rgba(path, render_size);
    }

    if crate::shell::path_exists_win(Path::new(path)) {
        if let Some(res) = image_factory_rgba(path, render_size) {
            return Some(res);
        }
    }
    shell_hicon_rgba(path, render_size)
}

fn png_data_url(w: u32, h: u32, target_size: usize, rgba: Vec<u8>) -> Option<String> {
    let img = image::RgbaImage::from_raw(w, h, rgba)?;
    let final_img = if w as usize != target_size || h as usize != target_size {
        image::imageops::resize(
            &img,
            target_size as u32,
            target_size as u32,
            image::imageops::FilterType::CatmullRom,
        )
    } else {
        img
    };
    let mut out = std::io::Cursor::new(Vec::new());
    let enc = image::codecs::png::PngEncoder::new_with_quality(
        &mut out,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::Sub,
    );
    image::ImageEncoder::write_image(
        enc,
        final_img.as_raw(),
        final_img.width(),
        final_img.height(),
        image::ExtendedColorType::Rgba8,
    )
    .ok()?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(out.into_inner());
    Some(format!("data:image/png;base64,{b64}"))
}

type IconJob = (String, usize, mpsc::SyncSender<Option<String>>);

/// Icon cache keyed by path + requested size, backed by a single dedicated STA worker thread
/// so Windows Shell COM calls never contend across pooled threads, and failed lookups are
/// never permanently cached.
pub struct IconCache {
    inner: Mutex<HashMap<(String, usize), String>>,
    tx: Mutex<mpsc::Sender<IconJob>>,
}

impl Default for IconCache {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel::<IconJob>();
        let _ = std::thread::Builder::new()
            .name("docklet-icon-sta".into())
            .spawn(move || {
                let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
                while let Ok((path, size, reply)) = rx.recv() {
                    let render_size = (size.saturating_mul(2)).clamp(64, 256);
                    let data = extract_best_rgba(&path, render_size)
                        .and_then(|(w, h, px)| png_data_url(w, h, render_size, px));
                    let _ = reply.send(data);
                }
            });
        Self {
            inner: Mutex::new(HashMap::new()),
            tx: Mutex::new(tx),
        }
    }
}

impl IconCache {
    pub fn get(&self, path: &str, size: usize) -> Option<String> {
        let key = (path.to_lowercase(), size);
        if let Some(hit) = self.inner.lock().unwrap().get(&key) {
            return Some(hit.clone());
        }
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let sent = {
            let sender = self.tx.lock().unwrap();
            sender.send((path.to_string(), size, reply_tx)).is_ok()
        };
        if !sent {
            return None;
        }
        let data = reply_rx.recv().ok().flatten();
        if let Some(ref url) = data {
            self.inner.lock().unwrap().insert(key, url.clone());
        }
        data
    }
}
