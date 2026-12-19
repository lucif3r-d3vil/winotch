//! Image decoding (WIC), accent-colour sampling and app icons from the shell.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use windows::core::{Interface, HSTRING, PWSTR};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{DeleteObject, GetObjectW, BITMAP, HGDIOBJ};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::{IShellItem, IShellItemImageFactory, SHCreateItemFromParsingName, SIGDN_NORMALDISPLAY, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY};

use crate::state::Image;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
pub fn next_id() -> u64 { NEXT_ID.fetch_add(1, Ordering::Relaxed) }

/// Decode any image WIC understands, centre-crop to a square and scale to `size`.
pub fn decode_square(bytes: &[u8], size: u32) -> Option<Image> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let stream = wic.CreateStream().ok()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let decoder = wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand).ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h).ok()?;
        let side = w.min(h).max(1);
        let clip = wic.CreateBitmapClipper().ok()?;
        let rect = WICRect { X: ((w - side) / 2) as i32, Y: ((h - side) / 2) as i32, Width: side as i32, Height: side as i32 };
        clip.Initialize(&frame, &rect).ok()?;
        let scaler = wic.CreateBitmapScaler().ok()?;
        scaler.Initialize(&clip, size, size, WICBitmapInterpolationModeHighQualityCubic).ok()?;
        let conv = wic.CreateFormatConverter().ok()?;
        conv.Initialize(&scaler, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
        let mut px = vec![0u8; (size * size * 4) as usize];
        conv.CopyPixels(std::ptr::null(), size * 4, &mut px).ok()?;
        Some(Image { id: next_id(), w: size, h: size, px: Arc::new(px) })
    }
}

/// A vivid accent colour from an image, like the macOS notch's tinted waveform.
pub fn accent(img: &Image) -> [f32; 3] {
    let (mut r, mut g, mut b, mut wsum) = (0f32, 0f32, 0f32, 0f32);
    for p in img.px.chunks_exact(16) {
        let (pb, pg, pr, pa) = (p[0] as f32, p[1] as f32, p[2] as f32, p[3] as f32);
        if pa < 128.0 { continue; }
        let mx = pr.max(pg).max(pb);
        let mn = pr.min(pg).min(pb);
        let sat = if mx > 0.0 { (mx - mn) / mx } else { 0.0 };
        let w = sat * sat * (mx / 255.0) + 0.02;
        r += pr * w; g += pg * w; b += pb * w; wsum += w;
    }
    if wsum <= 0.0 { return [1.0, 1.0, 1.0]; }
    let (mut r, mut g, mut b) = (r / wsum / 255.0, g / wsum / 255.0, b / wsum / 255.0);
    // lift to a readable brightness on black
    let mx = r.max(g).max(b).max(0.001);
    let lift = (0.85 / mx).min(3.0);
    r = (r * lift).min(1.0); g = (g * lift).min(1.0); b = (b * lift).min(1.0);
    [r, g, b]
}

fn shell_item(aumid: &str) -> Option<IShellItem> {
    unsafe { SHCreateItemFromParsingName(&HSTRING::from(format!("shell:AppsFolder\\{aumid}")), None).ok() }
}

/// Friendly display name of an app user model id ("Discord", "Microsoft Teams" ...).
pub fn app_name(aumid: &str) -> Option<String> {
    unsafe {
        let item = shell_item(aumid)?;
        let p: PWSTR = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        s.filter(|s| !s.is_empty() && s != aumid)
    }
}

/// App icon (premultiplied BGRA) of an app user model id.
pub fn app_icon(aumid: &str, size: i32) -> Option<Image> { icon_of(shell_item(aumid)?, size) }

/// Icon of a file or program on disk.
pub fn file_icon(path: &str, size: i32) -> Option<Image> {
    let item: IShellItem = unsafe { SHCreateItemFromParsingName(&HSTRING::from(path), None).ok()? };
    icon_of(item, size)
}

fn icon_of(item: IShellItem, size: i32) -> Option<Image> {
    unsafe {
        let f: IShellItemImageFactory = item.cast().ok()?;
        let hbm = f.GetImage(SIZE { cx: size, cy: size }, SIIGBF_BIGGERSIZEOK | SIIGBF_ICONONLY).ok()?;
        let mut bm = BITMAP::default();
        GetObjectW(HGDIOBJ(hbm.0), std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as _));
        let (w, h, stride) = (bm.bmWidth as usize, bm.bmHeight as usize, bm.bmWidthBytes as usize);
        if bm.bmBits.is_null() || w == 0 || h == 0 { let _ = DeleteObject(HGDIOBJ(hbm.0)); return None; }
        let src = std::slice::from_raw_parts(bm.bmBits as *const u8, stride * h);
        let mut px = vec![0u8; w * h * 4];
        for y in 0..h {
            let sy = h - 1 - y; // bottom-up DIB
            px[y * w * 4..(y + 1) * w * 4].copy_from_slice(&src[sy * stride..sy * stride + w * 4]);
        }
        let _ = DeleteObject(HGDIOBJ(hbm.0));
        Some(Image { id: next_id(), w: w as u32, h: h as u32, px: Arc::new(px) })
    }
}
