//! Direct2D + DirectWrite drawing into a per-pixel-alpha layered window.

use std::collections::HashMap;

use windows::core::{Interface, HSTRING, PCWSTR};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

use crate::state::Image;

static INTER: [&[u8]; 4] = [
    include_bytes!("../assets/Inter-400.ttf"),
    include_bytes!("../assets/Inter-500.ttf"),
    include_bytes!("../assets/Inter-600.ttf"),
    include_bytes!("../assets/Inter-700.ttf"),
];

#[derive(Clone, Copy)]
pub struct C(pub f32, pub f32, pub f32, pub f32);

impl C {
    pub const fn rgb(r: u8, g: u8, b: u8) -> C { C(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0) }
    pub fn a(self, a: f32) -> C { C(self.0, self.1, self.2, self.3 * a.clamp(0.0, 1.0)) }
    fn d2d(self) -> D2D1_COLOR_F { D2D1_COLOR_F { r: self.0, g: self.1, b: self.2, a: self.3 } }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Align { Left, Center, Right }

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Font { Text, Icons, Symbol }

pub struct Gfx {
    factory: ID2D1Factory,
    dw: IDWriteFactory,
    inter: Option<IDWriteFontCollection>,
    rt: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    formats: HashMap<(Font, u32, u32, Align), IDWriteTextFormat>,
    bitmaps: HashMap<u64, ID2D1Bitmap>,
    live: Option<(u32, u32, ID2D1Bitmap)>,
    blur: Option<(u64, ID2D1Bitmap)>,
    memdc: HDC,
    dib: HBITMAP,
    pub pw: i32,
    pub ph: i32,
    pub scale: f32,
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F { D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h } }
fn pt(x: f32, y: f32) -> D2D_POINT_2F { D2D_POINT_2F { x, y } }

impl Gfx {
    pub fn new(w: i32, h: i32, scale: f32) -> windows::core::Result<Gfx> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let inter = load_inter(&dw).ok();
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0, dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let rt = factory.CreateDCRenderTarget(&props)?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = rt.CreateSolidColorBrush(&C(1.0, 1.0, 1.0, 1.0).d2d(), None)?;
            let memdc = CreateCompatibleDC(None);
            let mut g = Gfx { factory, dw, inter, rt, brush, formats: HashMap::new(), bitmaps: HashMap::new(), live: None, blur: None, memdc, dib: HBITMAP::default(), pw: 0, ph: 0, scale };
            g.resize(w, h, scale)?;
            Ok(g)
        }
    }

    pub fn resize(&mut self, w: i32, h: i32, scale: f32) -> windows::core::Result<()> {
        unsafe {
            self.scale = scale;
            self.pw = (w as f32 * scale).ceil() as i32;
            self.ph = (h as f32 * scale).ceil() as i32;
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: self.pw, biHeight: -self.ph, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let dib = CreateDIBSection(self.memdc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
            SelectObject(self.memdc, HGDIOBJ(dib.0));
            if !self.dib.is_invalid() { let _ = DeleteObject(HGDIOBJ(self.dib.0)); }
            self.dib = dib;
            self.rt.BindDC(self.memdc, &RECT { left: 0, top: 0, right: self.pw, bottom: self.ph })?;
            Ok(())
        }
    }

    pub fn begin(&mut self) {
        unsafe {
            self.rt.BeginDraw();
            self.rt.Clear(Some(&C(0.0, 0.0, 0.0, 0.0).d2d()));
            self.rt.SetTransform(&Matrix3x2 { M11: self.scale, M12: 0.0, M21: 0.0, M22: self.scale, M31: 0.0, M32: 0.0 });
        }
    }

    pub fn end(&mut self, hwnd: HWND, x: i32, y: i32) {
        unsafe {
            if self.rt.EndDraw(None, None).is_err() {
                self.bitmaps.clear();
            }
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
            let _ = UpdateLayeredWindow(hwnd, None, Some(&POINT { x, y }), Some(&SIZE { cx: self.pw, cy: self.ph }), self.memdc, Some(&POINT { x: 0, y: 0 }), COLORREF(0), Some(&blend), ULW_ALPHA);
        }
    }

    /// Offset everything drawn next by (x, y) logical pixels.
    pub fn translate(&mut self, x: f32, y: f32) {
        unsafe { self.rt.SetTransform(&Matrix3x2 { M11: self.scale, M12: 0.0, M21: 0.0, M22: self.scale, M31: x * self.scale, M32: y * self.scale }); }
    }

    fn set(&self, c: C) { unsafe { self.brush.SetColor(&c.d2d()); } }

    pub fn rrect(&self, x: f32, y: f32, w: f32, h: f32, r: f32, c: C) {
        if c.3 <= 0.001 || w <= 0.0 || h <= 0.0 { return; }
        self.set(c);
        let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
        unsafe { self.rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: rect(x, y, w, h), radiusX: r, radiusY: r }, &self.brush); }
    }

    pub fn rrect_stroke(&self, x: f32, y: f32, w: f32, h: f32, r: f32, c: C, width: f32) {
        if c.3 <= 0.001 { return; }
        self.set(c);
        unsafe { self.rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: rect(x, y, w, h), radiusX: r, radiusY: r }, &self.brush, width, None); }
    }

    pub fn circle(&self, cx: f32, cy: f32, r: f32, c: C) {
        if c.3 <= 0.001 { return; }
        self.set(c);
        unsafe { self.rt.FillEllipse(&D2D1_ELLIPSE { point: pt(cx, cy), radiusX: r, radiusY: r }, &self.brush); }
    }

    pub fn ring(&self, cx: f32, cy: f32, r: f32, c: C, width: f32) {
        if c.3 <= 0.001 { return; }
        self.set(c);
        unsafe { self.rt.DrawEllipse(&D2D1_ELLIPSE { point: pt(cx, cy), radiusX: r, radiusY: r }, &self.brush, width, None); }
    }

    /// Arc of a circle (for battery rings), from -90deg clockwise by `frac` of a turn.
    pub fn arc(&self, cx: f32, cy: f32, r: f32, frac: f32, c: C, width: f32) { self.arc_from(cx, cy, r, 0.0, frac, c, width); }

    /// Arc starting at `start` (fraction of a turn from 12 o'clock), `frac` of a turn long.
    pub fn arc_from(&self, cx: f32, cy: f32, r: f32, start: f32, frac: f32, c: C, width: f32) {
        let frac = frac.clamp(0.0, 0.9999);
        if frac <= 0.0 || c.3 <= 0.001 { return; }
        unsafe {
            let Ok(geo) = self.factory.CreatePathGeometry() else { return };
            let Ok(sink) = geo.Open() else { return };
            let a0 = -std::f32::consts::FRAC_PI_2 + start * std::f32::consts::TAU;
            let a1 = a0 + frac * std::f32::consts::TAU;
            sink.BeginFigure(pt(cx + r * a0.cos(), cy + r * a0.sin()), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddArc(&D2D1_ARC_SEGMENT { point: pt(cx + r * a1.cos(), cy + r * a1.sin()), size: D2D_SIZE_F { width: r, height: r }, rotationAngle: 0.0, sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE, arcSize: if frac > 0.5 { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL } });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            self.set(c);
            let style = self.factory.CreateStrokeStyle(&D2D1_STROKE_STYLE_PROPERTIES { startCap: D2D1_CAP_STYLE_ROUND, endCap: D2D1_CAP_STYLE_ROUND, ..Default::default() }, None).ok();
            self.rt.DrawGeometry(&geo, &self.brush, width, style.as_ref());
        }
    }

    pub fn line(&self, x1: f32, y1: f32, x2: f32, y2: f32, c: C, width: f32) {
        self.set(c);
        unsafe { self.rt.DrawLine(pt(x1, y1), pt(x2, y2), &self.brush, width, None); }
    }

    fn notch_geo(&self, cx: f32, w: f32, h: f32, r: f32, ear: f32) -> Option<ID2D1PathGeometry> {
        let r = r.min(h / 2.0).min(w / 2.0).max(0.0);
        let e = ear.min(h / 2.0).max(0.0);
        let (l, rr) = (cx - w / 2.0, cx + w / 2.0);
        unsafe {
            let geo = self.factory.CreatePathGeometry().ok()?;
            let sink = geo.Open().ok()?;
            let arc = |x: f32, y: f32, rad: f32, cw: bool| D2D1_ARC_SEGMENT {
                point: pt(x, y), size: D2D_SIZE_F { width: rad, height: rad }, rotationAngle: 0.0,
                sweepDirection: if cw { D2D1_SWEEP_DIRECTION_CLOCKWISE } else { D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE }, arcSize: D2D1_ARC_SIZE_SMALL,
            };
            sink.BeginFigure(pt(l - e, -1.0), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLine(pt(l - e, 0.0));
            if e > 0.0 { sink.AddArc(&arc(l, e, e, true)); }
            sink.AddLine(pt(l, h - r));
            if r > 0.0 { sink.AddArc(&arc(l + r, h, r, false)); }
            sink.AddLine(pt(rr - r, h));
            if r > 0.0 { sink.AddArc(&arc(rr, h - r, r, false)); }
            sink.AddLine(pt(rr, e));
            if e > 0.0 { sink.AddArc(&arc(rr + e, 0.0, e, true)); }
            sink.AddLine(pt(rr + e, -1.0));
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close().ok()?;
            Some(geo)
        }
    }

    /// The notch: flat top flush with the screen edge, concave "ears", rounded bottom corners.
    /// `backdrop` (a blurred copy of the whole window area) is drawn inside the shape first.
    pub fn notch(&mut self, cx: f32, w: f32, h: f32, r: f32, ear: f32, c: C, border: Option<C>, backdrop: Option<&Image>) {
        if h <= 0.3 || w <= 0.0 { return; }
        let Some(geo) = self.notch_geo(cx, w, h, r, ear) else { return };
        unsafe {
            if let Some(img) = backdrop {
                let bmp = match &self.blur {
                    Some((id, b)) if *id == img.id => Some(b.clone()),
                    _ => {
                        let props = D2D1_BITMAP_PROPERTIES { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0, dpiY: 96.0 };
                        let b = self.rt.CreateBitmap(D2D_SIZE_U { width: img.w, height: img.h }, Some(img.px.as_ptr() as _), img.w * 4, &props).ok();
                        if let Some(b) = &b { self.blur = Some((img.id, b.clone())); }
                        b
                    }
                };
                if let Some(bmp) = bmp {
                    if let Ok(brush) = self.rt.CreateBitmapBrush(&bmp, Some(&D2D1_BITMAP_BRUSH_PROPERTIES { extendModeX: D2D1_EXTEND_MODE_CLAMP, extendModeY: D2D1_EXTEND_MODE_CLAMP, interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_LINEAR }), None) {
                        let s = (self.pw as f32 / self.scale) / img.w as f32;
                        brush.SetTransform(&Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: 0.0, M32: 0.0 });
                        self.rt.FillGeometry(&geo, &brush, None);
                    }
                }
            }
            self.set(c);
            self.rt.FillGeometry(&geo, &self.brush, None);
            if let Some(b) = border {
                self.set(b);
                self.rt.DrawGeometry(&geo, &self.brush, 1.0, None);
            }
        }
    }
    fn has_family(&self, name: &str) -> bool {
        unsafe {
            let mut coll = None;
            if self.dw.GetSystemFontCollection(&mut coll, false).is_err() { return true; }
            let Some(coll) = coll else { return true };
            let (mut idx, mut exists) = (0u32, windows::Win32::Foundation::BOOL(0));
            coll.FindFamilyName(&HSTRING::from(name), &mut idx, &mut exists).is_ok() && exists.as_bool()
        }
    }

    fn format(&mut self, font: Font, size: f32, weight: u32, align: Align) -> Option<IDWriteTextFormat> {
        let key = (font, (size * 10.0) as u32, weight, align);
        if let Some(f) = self.formats.get(&key) { return Some(f.clone()); }
        unsafe {
            let (family, coll) = match font {
                Font::Text if self.inter.is_some() => ("Inter", self.inter.clone()),
                Font::Text => ("Segoe UI Variable Text", None),
                Font::Icons => (if self.has_family("Segoe Fluent Icons") { "Segoe Fluent Icons" } else { "Segoe MDL2 Assets" }, None),
                Font::Symbol => ("Segoe UI Symbol", None),
            };
            let f = self.dw.CreateTextFormat(&HSTRING::from(family), coll.as_ref(), DWRITE_FONT_WEIGHT(weight as i32), DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, &HSTRING::from("en-us")).ok()?;
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = f.SetTextAlignment(match align { Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING, Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER, Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING });
            if let Ok(sign) = self.dw.CreateEllipsisTrimmingSign(&f) {
                let _ = f.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 }, &sign);
            }
            self.formats.insert(key, f.clone());
            Some(f)
        }
    }

    /// Single-line text, vertically centred in the box, trimmed with an ellipsis.
    pub fn text(&mut self, s: &str, x: f32, y: f32, w: f32, h: f32, size: f32, weight: u32, c: C, align: Align) {
        if s.is_empty() || c.3 <= 0.001 { return; }
        let Some(f) = self.format(Font::Text, size, weight, align) else { return };
        self.set(c);
        let u: Vec<u16> = s.encode_utf16().collect();
        unsafe { self.rt.DrawText(&u, &f, &rect(x, y, w, h), &self.brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL); }
    }

    pub fn text_width(&mut self, s: &str, size: f32, weight: u32) -> f32 {
        let Some(f) = self.format(Font::Text, size, weight, Align::Left) else { return 0.0 };
        let u: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            self.dw.CreateTextLayout(&u, &f, 4000.0, 100.0).and_then(|l| { let mut m = DWRITE_TEXT_METRICS::default(); l.GetMetrics(&mut m).map(|_| m.widthIncludingTrailingWhitespace) }).unwrap_or(0.0)
        }
    }

    /// Glyph from Segoe Fluent Icons (or Segoe UI Symbol), centred on (cx, cy).
    pub fn icon(&mut self, font: Font, glyph: char, cx: f32, cy: f32, size: f32, c: C) {
        if c.3 <= 0.001 { return; }
        let Some(f) = self.format(font, size, 400, Align::Center) else { return };
        self.set(c);
        let mut b = [0u16; 2];
        let u = glyph.encode_utf16(&mut b);
        unsafe { self.rt.DrawText(u, &f, &rect(cx - size, cy - size, size * 2.0, size * 2.0), &self.brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL); }
    }

    fn bitmap(&mut self, img: &Image) -> Option<ID2D1Bitmap> {
        if let Some(b) = self.bitmaps.get(&img.id) { return Some(b.clone()); }
        if self.bitmaps.len() > 64 { self.bitmaps.clear(); }
        unsafe {
            let props = D2D1_BITMAP_PROPERTIES { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0, dpiY: 96.0 };
            let b = self.rt.CreateBitmap(D2D_SIZE_U { width: img.w, height: img.h }, Some(img.px.as_ptr() as _), img.w * 4, &props).ok()?;
            self.bitmaps.insert(img.id, b.clone());
            Some(b)
        }
    }

    /// Image drawn into a rounded rectangle.
    pub fn image(&mut self, img: &Image, x: f32, y: f32, w: f32, h: f32, r: f32, opacity: f32) {
        if opacity <= 0.001 { return; }
        let Some(bmp) = self.bitmap(img) else { return };
        unsafe {
            let Ok(brush) = self.rt.CreateBitmapBrush(&bmp, Some(&D2D1_BITMAP_BRUSH_PROPERTIES { extendModeX: D2D1_EXTEND_MODE_CLAMP, extendModeY: D2D1_EXTEND_MODE_CLAMP, interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_LINEAR }), None) else { return };
            let (sx, sy) = (w / img.w as f32, h / img.h as f32);
            brush.SetTransform(&Matrix3x2 { M11: sx, M12: 0.0, M21: 0.0, M22: sy, M31: x, M32: y });
            brush.SetOpacity(opacity);
            self.rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: rect(x, y, w, h), radiusX: r, radiusY: r }, &brush);
        }
    }

    /// Live video frame: one bitmap reused and updated in place every frame.
    fn live_bitmap(&mut self, img: &Image) -> Option<ID2D1Bitmap> {
        unsafe {
            if let Some((w, h, b)) = &self.live {
                if *w == img.w && *h == img.h {
                    b.CopyFromMemory(None, img.px.as_ptr() as _, img.w * 4).ok()?;
                    return Some(b.clone());
                }
            }
            let props = D2D1_BITMAP_PROPERTIES { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0, dpiY: 96.0 };
            let b = self.rt.CreateBitmap(D2D_SIZE_U { width: img.w, height: img.h }, Some(img.px.as_ptr() as _), img.w * 4, &props).ok()?;
            self.live = Some((img.w, img.h, b.clone()));
            Some(b)
        }
    }

    /// Image scaled to cover the box (cropped, centred), optionally mirrored left-right.
    pub fn image_cover(&mut self, img: &Image, x: f32, y: f32, w: f32, h: f32, r: f32, mirror: bool, live: bool, opacity: f32) {
        let bmp = if live { self.live_bitmap(img) } else { self.bitmap(img) };
        let Some(bmp) = bmp else { return };
        unsafe {
            let Ok(brush) = self.rt.CreateBitmapBrush(&bmp, Some(&D2D1_BITMAP_BRUSH_PROPERTIES { extendModeX: D2D1_EXTEND_MODE_CLAMP, extendModeY: D2D1_EXTEND_MODE_CLAMP, interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_LINEAR }), None) else { return };
            let (iw, ih) = (img.w as f32, img.h as f32);
            let s = (w / iw).max(h / ih);
            let (ox, oy) = (x + (w - iw * s) / 2.0, y + (h - ih * s) / 2.0);
            let m = if mirror { Matrix3x2 { M11: -s, M12: 0.0, M21: 0.0, M22: s, M31: ox + iw * s, M32: oy } } else { Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: ox, M32: oy } };
            brush.SetTransform(&m);
            brush.SetOpacity(opacity);
            self.rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: rect(x, y, w, h), radiusX: r, radiusY: r }, &brush);
        }
    }

    /// Sparkline: a line through the points plus a soft fill down to `base`.
    pub fn sparkline(&self, pts: &[(f32, f32)], base: f32, c: C, width: f32) {
        if pts.len() < 2 { return; }
        unsafe {
            let fill = |closed: bool| -> Option<ID2D1PathGeometry> {
                let geo = self.factory.CreatePathGeometry().ok()?;
                let sink = geo.Open().ok()?;
                if closed {
                    sink.BeginFigure(pt(pts[0].0, base), D2D1_FIGURE_BEGIN_FILLED);
                    for p in pts { sink.AddLine(pt(p.0, p.1)); }
                    sink.AddLine(pt(pts[pts.len() - 1].0, base));
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                } else {
                    sink.BeginFigure(pt(pts[0].0, pts[0].1), D2D1_FIGURE_BEGIN_HOLLOW);
                    for p in &pts[1..] { sink.AddLine(pt(p.0, p.1)); }
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                }
                sink.Close().ok()?;
                Some(geo)
            };
            if let Some(g) = fill(true) { self.set(c.a(0.16)); self.rt.FillGeometry(&g, &self.brush, None); }
            if let Some(g) = fill(false) {
                self.set(c);
                let style = self.factory.CreateStrokeStyle(&D2D1_STROKE_STYLE_PROPERTIES { startCap: D2D1_CAP_STYLE_ROUND, endCap: D2D1_CAP_STYLE_ROUND, lineJoin: D2D1_LINE_JOIN_ROUND, ..Default::default() }, None).ok();
                self.rt.DrawGeometry(&g, &self.brush, width, style.as_ref());
            }
        }
    }

    pub fn push_clip(&self, x: f32, y: f32, w: f32, h: f32) {
        unsafe { self.rt.PushAxisAlignedClip(&rect(x, y, w, h), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE); }
    }
    pub fn pop_clip(&self) { unsafe { self.rt.PopAxisAlignedClip(); } }
}

impl Drop for Gfx {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(self.dib.0));
            let _ = DeleteDC(self.memdc);
        }
    }
}

/// Build a private DirectWrite font collection from the embedded Inter files.
fn load_inter(dw: &IDWriteFactory) -> windows::core::Result<IDWriteFontCollection> {
    unsafe {
        let f5: IDWriteFactory5 = dw.cast()?;
        let loader = f5.CreateInMemoryFontFileLoader()?;
        f5.RegisterFontFileLoader(&loader)?;
        let builder: IDWriteFontSetBuilder1 = f5.CreateFontSetBuilder()?.cast()?;
        for data in INTER.iter() {
            let file = loader.CreateInMemoryFontFileReference(&f5, data.as_ptr() as _, data.len() as u32, None)?;
            builder.AddFontFile(&file)?;
        }
        let set = builder.CreateFontSet()?;
        let coll: IDWriteFontCollection1 = f5.CreateFontCollectionFromFontSet(&set)?;
        coll.cast()
    }
}

#[allow(dead_code)]
fn _unused(_: PCWSTR) {}
