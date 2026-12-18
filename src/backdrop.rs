//! Background blur for the Glass and Frost themes.
//! Windows' acrylic blur ignores window shapes (it blurs the whole rectangle), so Winotch blurs the
//! background itself: a few times a second it briefly hides its window from screen capture, grabs a
//! small downscaled copy of what is behind the notch, blurs it, and the notch draws that inside its
//! exact shape. Screenshots and screen sharing still show the notch normally.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE};

use crate::imaging::next_id;
use crate::state::Image;
use crate::util;

/// Downscale factor of the capture (also blurs).
pub const DOWN: i32 = 6;

static WANTED: AtomicBool = AtomicBool::new(false);
static RUNNING: AtomicBool = AtomicBool::new(false);
static OWNER: AtomicIsize = AtomicIsize::new(0);
static RECT: [AtomicI32; 4] = [AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0)];
static FRAME: Mutex<Option<Image>> = Mutex::new(None);

/// Ask for blur frames of the window rectangle (device pixels) while `on`.
pub fn want(on: bool, owner: HWND, x: i32, y: i32, w: i32, h: i32) {
    WANTED.store(on, Ordering::Relaxed);
    if !on {
        // drop the old background so the next open grabs a fresh one straight away
        if let Ok(mut f) = FRAME.try_lock() { *f = None; }
        return;
    }
    OWNER.store(owner.0 as isize, Ordering::Relaxed);
    for (a, v) in RECT.iter().zip([x, y, w, h]) { a.store(v, Ordering::Relaxed); }
    if !RUNNING.swap(true, Ordering::SeqCst) {
        std::thread::spawn(|| {
            while WANTED.load(Ordering::Relaxed) {
                if let Some(img) = grab() { *FRAME.lock().unwrap() = Some(img); util::wake(); }
                // a static background rarely changes; once a second keeps the hidden-from-capture moments rare
                std::thread::sleep(Duration::from_millis(if FRAME.lock().unwrap().is_none() { 0 } else { 1000 }));
            }
            RUNNING.store(false, Ordering::SeqCst);
        });
    }
}

pub fn frame() -> Option<Image> { FRAME.lock().unwrap().clone() }

fn grab() -> Option<Image> {
    let owner = HWND(OWNER.load(Ordering::Relaxed) as _);
    let [x, y, w, h] = [0, 1, 2, 3].map(|i| RECT[i].load(Ordering::Relaxed));
    if w <= 0 || h <= 0 { return None; }
    let (sw, sh) = ((w / DOWN).max(1), (h / DOWN).max(1));
    unsafe {
        // hide just Winotch from the capture, grab, show again
        let _ = SetWindowDisplayAffinity(owner, WDA_EXCLUDEFROMCAPTURE);
        // one compositor frame so the capture no longer contains Winotch
        let _ = windows::Win32::Graphics::Dwm::DwmFlush();
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(screen);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: sw, biHeight: -sh, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let dib = CreateDIBSection(mem, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok();
        let mut out = None;
        if let Some(dib) = dib {
            let old = SelectObject(mem, HGDIOBJ(dib.0));
            SetStretchBltMode(mem, HALFTONE);
            let _ = SetBrushOrgEx(mem, 0, 0, None);
            if StretchBlt(mem, 0, 0, sw, sh, screen, x, y, w, h, SRCCOPY).as_bool() {
                let n = (sw * sh * 4) as usize;
                let mut px = std::slice::from_raw_parts(bits as *const u8, n).to_vec();
                blur(&mut px, sw as usize, sh as usize, 2);
                blur(&mut px, sw as usize, sh as usize, 2);
                blur(&mut px, sw as usize, sh as usize, 2);
                for p in px.chunks_exact_mut(4) { p[3] = 255; }
                out = Some(Image { id: next_id(), w: sw as u32, h: sh as u32, px: Arc::new(px) });
            }
            SelectObject(mem, old);
            let _ = DeleteObject(HGDIOBJ(dib.0));
        }
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        let _ = SetWindowDisplayAffinity(owner, WDA_NONE);
        out
    }
}

/// Separable box blur, in place.
fn blur(px: &mut [u8], w: usize, h: usize, r: usize) {
    let mut tmp = vec![0u8; px.len()];
    box_pass(px, &mut tmp, w, h, r, true);
    box_pass(&tmp, px, w, h, r, false);
}

fn box_pass(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize, horizontal: bool) {
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0u32; 3];
            for k in 0..=2 * r {
                let (sx, sy) = if horizontal { ((x + k).saturating_sub(r).min(w - 1), y) } else { (x, (y + k).saturating_sub(r).min(h - 1)) };
                let i = (sy * w + sx) * 4;
                acc[0] += src[i] as u32; acc[1] += src[i + 1] as u32; acc[2] += src[i + 2] as u32;
            }
            let n = (2 * r + 1) as u32;
            let o = (y * w + x) * 4;
            dst[o] = (acc[0] / n) as u8; dst[o + 1] = (acc[1] / n) as u8; dst[o + 2] = (acc[2] / n) as u8;
        }
    }
}