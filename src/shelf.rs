//! File shelf: drag files onto the notch to park them, drag them back out (or click to open).
//! The shelf keeps references to the files (like NotchNook), it does not copy them.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use windows::core::{implement, HSTRING};
use windows::Win32::Foundation::{HWND, POINTL, SIZE};
use windows::Win32::Graphics::Gdi::{DeleteObject, GetObjectW, BITMAP, HGDIOBJ};
use windows::Win32::System::Com::{IDataObject, DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL};
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::*;

use crate::imaging::next_id;
use crate::state::{self, Image, ShelfItem};
use crate::util;

pub const MAX: usize = 12;

/// True while files are being dragged over the notch.
pub static DROP_HOVER: AtomicBool = AtomicBool::new(false);

fn file() -> std::path::PathBuf { util::data_dir().join("shelf.json") }

fn save() {
    let paths: Vec<String> = state::with(|st| st.shelf.iter().map(|i| i.path.clone()).collect());
    let _ = std::fs::write(file(), serde_json::to_string(&paths).unwrap_or_default());
}

pub fn load() {
    let paths: Vec<String> = std::fs::read_to_string(file()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    add(paths);
}

fn display_name(path: &str) -> String {
    std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.to_string())
}

pub fn add(paths: Vec<String>) {
    let mut fresh = Vec::new();
    state::with(|st| {
        for p in paths {
            if !std::path::Path::new(&p).exists() || st.shelf.iter().any(|i| i.path.eq_ignore_ascii_case(&p)) { continue; }
            st.shelf.push(ShelfItem { name: display_name(&p), path: p.clone(), icon: None });
            fresh.push(p);
        }
        while st.shelf.len() > MAX { st.shelf.remove(0); }
    });
    save();
    util::wake();
    if fresh.is_empty() { return; }
    std::thread::spawn(move || {
        util::init_mta();
        for p in fresh {
            let icon = thumbnail(&p, 96);
            state::with(|st| if let Some(i) = st.shelf.iter_mut().find(|i| i.path == p) { i.icon = icon; });
            util::wake();
        }
    });
}

pub fn remove(i: usize) {
    state::with(|st| if i < st.shelf.len() { st.shelf.remove(i); });
    save();
    util::wake();
}

pub fn clear() {
    state::with(|st| st.shelf.clear());
    save();
    util::wake();
}

/// Thumbnail for images/videos, icon for everything else.
fn thumbnail(path: &str, size: i32) -> Option<Image> {
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None).ok()?;
        let f: IShellItemImageFactory = windows::core::Interface::cast(&item).ok()?;
        let hbm = f.GetImage(SIZE { cx: size, cy: size }, SIIGBF_BIGGERSIZEOK).ok()?;
        let mut bm = BITMAP::default();
        GetObjectW(HGDIOBJ(hbm.0), std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as _));
        let (w, h, stride) = (bm.bmWidth as usize, bm.bmHeight as usize, bm.bmWidthBytes as usize);
        if bm.bmBits.is_null() || w == 0 || h == 0 || bm.bmBitsPixel != 32 { let _ = DeleteObject(HGDIOBJ(hbm.0)); return None; }
        let src = std::slice::from_raw_parts(bm.bmBits as *const u8, stride * h);
        let mut px = vec![0u8; w * h * 4];
        for y in 0..h {
            let sy = h - 1 - y;
            px[y * w * 4..(y + 1) * w * 4].copy_from_slice(&src[sy * stride..sy * stride + w * 4]);
        }
        let _ = DeleteObject(HGDIOBJ(hbm.0));
        // photo thumbnails often come with an empty alpha channel
        if px.chunks_exact(4).all(|p| p[3] == 0) { for p in px.chunks_exact_mut(4) { p[3] = 255; } }
        Some(Image { id: next_id(), w: w as u32, h: h as u32, px: Arc::new(px) })
    }
}

/// Start dragging a shelf item out to Explorer, the desktop, a browser upload box, a chat app...
/// Returns once the drop finished. A file that was moved away leaves the shelf.
pub fn drag_out(hwnd: HWND, i: usize) {
    let Some(path) = state::with(|st| st.shelf.get(i).map(|s| s.path.clone())) else { return };
    unsafe {
        let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(path.as_str()), None) else { return };
        let Ok(data) = item.BindToHandler::<_, IDataObject>(None, &BHID_DataObject) else { return };
        let r = SHDoDragDrop(hwnd, &data, None, DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK);
        let moved = matches!(r, Ok(e) if e == DROPEFFECT_MOVE) || !std::path::Path::new(&path).exists();
        if moved { state::with(|st| st.shelf.retain(|s| s.path != path)); save(); }
    }
    util::wake();
}

fn files_of(data: &IDataObject) -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let fmt = FORMATETC { cfFormat: CF_HDROP.0, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
        let Ok(mut med) = data.GetData(&fmt) else { return out };
        let hdrop = HDROP(med.u.hGlobal.0);
        let n = DragQueryFileW(hdrop, u32::MAX, None);
        for k in 0..n {
            let len = DragQueryFileW(hdrop, k, None) as usize;
            let mut buf = vec![0u16; len + 1];
            DragQueryFileW(hdrop, k, Some(&mut buf));
            out.push(String::from_utf16_lossy(&buf[..len]));
        }
        ReleaseStgMedium(&mut med);
    }
    out
}

fn has_files(data: &IDataObject) -> bool {
    let fmt = FORMATETC { cfFormat: CF_HDROP.0, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
    unsafe { data.QueryGetData(&fmt).is_ok() }
}

#[implement(IDropTarget)]
pub struct DropTarget { accept: std::cell::Cell<bool> }

impl IDropTarget_Impl for DropTarget_Impl {
    fn DragEnter(&self, data: Option<&IDataObject>, _k: MODIFIERKEYS_FLAGS, _pt: &POINTL, effect: *mut DROPEFFECT) -> windows::core::Result<()> {
        let ok = data.map(has_files).unwrap_or(false);
        self.accept.set(ok);
        unsafe { *effect = if ok { DROPEFFECT_COPY } else { DROPEFFECT_NONE }; }
        if ok { DROP_HOVER.store(true, Ordering::Relaxed); util::wake(); }
        Ok(())
    }
    fn DragOver(&self, _k: MODIFIERKEYS_FLAGS, _pt: &POINTL, effect: *mut DROPEFFECT) -> windows::core::Result<()> {
        unsafe { *effect = if self.accept.get() { DROPEFFECT_COPY } else { DROPEFFECT_NONE }; }
        Ok(())
    }
    fn DragLeave(&self) -> windows::core::Result<()> {
        DROP_HOVER.store(false, Ordering::Relaxed);
        util::wake();
        Ok(())
    }
    fn Drop(&self, data: Option<&IDataObject>, _k: MODIFIERKEYS_FLAGS, _pt: &POINTL, effect: *mut DROPEFFECT) -> windows::core::Result<()> {
        DROP_HOVER.store(false, Ordering::Relaxed);
        if let Some(d) = data {
            let files = files_of(d);
            if SEND_TO_PHONE.load(Ordering::Relaxed) {
                let paths: Vec<std::path::PathBuf> = files.iter().map(std::path::PathBuf::from).collect();
                std::thread::spawn(move || crate::phone::send_files(&paths));
            } else {
                add(files);
            }
        }
        unsafe { *effect = DROPEFFECT_COPY; }
        util::wake();
        Ok(())
    }
}

/// Set by the UI while the Phone section is open: drops go to the phone instead of the shelf.
pub static SEND_TO_PHONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn register(hwnd: HWND) {
    let t: IDropTarget = DropTarget { accept: std::cell::Cell::new(false) }.into();
    unsafe {
        if let Err(e) = RegisterDragDrop(hwnd, &t) { util::log(&format!("RegisterDragDrop: {e}")); }
    }
    std::mem::forget(t);
}

fn path_of(i: usize) -> Option<String> { state::with(|st| st.shelf.get(i).map(|s| s.path.clone())) }
fn all_paths() -> Vec<String> { state::with(|st| st.shelf.iter().map(|s| s.path.clone()).collect()) }

fn info(glyph: char, title: &str, body: String, open: Option<String>) {
    state::with(|st| st.banner = Some((state::Banner::Info { glyph, title: title.into(), body, open }, std::time::Instant::now())));
    util::wake();
}

/// "Open with" dialog for a shelf file.
pub fn open_with(hwnd: HWND, i: usize) {
    let Some(p) = path_of(i) else { return };
    let file = HSTRING::from(p);
    let info = OPENASINFO { pcszFile: windows::core::PCWSTR(file.as_ptr()), oaifInFlags: OAIF_EXEC | OAIF_ALLOW_REGISTRATION, ..Default::default() };
    unsafe { let _ = SHOpenWithDialog(hwnd, &info); }
}

/// Show the file selected in Explorer.
pub fn reveal(i: usize) {
    let Some(p) = path_of(i) else { return };
    let _ = std::process::Command::new("explorer.exe").arg(format!("/select,{p}")).spawn();
}

/// Copy the file itself (not its path) to the clipboard.
pub fn copy(i: Option<usize>) {
    let paths = match i { Some(i) => path_of(i).into_iter().collect(), None => all_paths() };
    let n = paths.len();
    crate::clipboard::set_files(&paths);
    info('\u{E8C8}', if n == 1 { "File copied" } else { "Files copied" }, "Paste it anywhere with Ctrl+V".into(), None);
}

pub fn send_to_phone(i: Option<usize>) {
    let paths: Vec<std::path::PathBuf> = match i { Some(i) => path_of(i).into_iter().collect(), None => all_paths() }.into_iter().map(Into::into).collect();
    std::thread::spawn(move || crate::phone::send_files(&paths));
}

/// Zip everything on the shelf into Downloads, then put the zip on the shelf.
pub fn zip_all() {
    let paths = all_paths();
    if paths.is_empty() { return; }
    std::thread::spawn(move || {
        let t = util::local_now();
        let Some(dir) = crate::downloads::downloads_dir() else { return };
        let dest = dir.join(format!("Shelf {:04}-{:02}-{:02} {:02}{:02}{:02}.zip", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond));
        let quote = |s: &str| format!("'{}'", s.replace('\'', "''"));
        let list = paths.iter().map(|p| quote(p)).collect::<Vec<_>>().join(",");
        let cmd = format!("Compress-Archive -LiteralPath {list} -DestinationPath {} -CompressionLevel Optimal", quote(&dest.display().to_string()));
        use std::os::windows::process::CommandExt;
        let ok = std::process::Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", &cmd])
            .creation_flags(0x0800_0000).status().map(|s| s.success()).unwrap_or(false) && dest.exists();
        if ok {
            add(vec![dest.display().to_string()]);
            info('\u{E8B7}', "Zipped", format!("{} items \u{2192} {}", paths.len(), dest.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()), Some(dest.display().to_string()));
        } else {
            info('\u{E783}', "Couldn't zip the shelf", "A file may be open in another app".into(), None);
        }
    });
}
