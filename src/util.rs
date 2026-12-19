//! Small helpers: logging, wake-up of the UI thread, time formatting, URL handling.

use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{FILETIME, HWND, LPARAM, SYSTEMTIME, WPARAM};
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, SW_SHOWNORMAL, WM_APP};

pub const WM_WAKE: u32 = WM_APP + 1;
/// re-register the command bar shortcut (sent by Settings)
pub const WM_HOTKEYS: u32 = WM_APP + 3;
pub static UI_HWND: AtomicIsize = AtomicIsize::new(0);

/// Ask the UI thread to redraw (services call this after changing state).
pub fn wake() {
    let h = UI_HWND.load(Ordering::Relaxed);
    if h != 0 {
        unsafe { let _ = PostMessageW(HWND(h as _), WM_WAKE, WPARAM(0), LPARAM(0)); }
    }
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    let p = PathBuf::from(base).join("Winotch");
    let _ = std::fs::create_dir_all(&p);
    p
}

pub fn log(msg: &str) {
    let p = data_dir().join("winotch.log");
    if let Ok(meta) = std::fs::metadata(&p) {
        if meta.len() > 512 * 1024 { let _ = std::fs::remove_file(&p); }
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(f, "[{}] {}", now_clock(), msg);
    }
}

pub fn now_filetime() -> i64 {
    unsafe {
        let ft = GetSystemTimeAsFileTime();
        ((ft.dwHighDateTime as i64) << 32) | ft.dwLowDateTime as i64
    }
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// UTC FILETIME -> local SYSTEMTIME
pub fn local_from_filetime(ft: i64) -> SYSTEMTIME {
    unsafe {
        let f = FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 };
        let mut utc = SYSTEMTIME::default();
        let mut local = SYSTEMTIME::default();
        let _ = FileTimeToSystemTime(&f, &mut utc);
        let _ = SystemTimeToTzSpecificLocalTime(None, &utc, &mut local);
        local
    }
}

pub fn local_now() -> SYSTEMTIME { local_from_filetime(now_filetime()) }

/// Day number of a (local) SYSTEMTIME, for comparing calendar days.
pub fn day_number(st: &SYSTEMTIME) -> i64 {
    let mut d = *st;
    d.wHour = 0; d.wMinute = 0; d.wSecond = 0; d.wMilliseconds = 0;
    let mut ft = FILETIME::default();
    unsafe { let _ = SystemTimeToFileTime(&d, &mut ft); }
    let v = ((ft.dwHighDateTime as i64) << 32) | ft.dwLowDateTime as i64;
    v / 864_000_000_000
}

pub const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
pub const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

pub fn clock12(h: u16, m: u16) -> String {
    let (hh, ap) = match h { 0 => (12, "AM"), 1..=11 => (h, "AM"), 12 => (12, "PM"), _ => (h - 12, "PM") };
    format!("{}:{:02} {}", hh, m, ap)
}

pub fn now_clock() -> String {
    let t = local_now();
    clock12(t.wHour, t.wMinute)
}

pub fn mmss(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

pub fn ago(unix: u64) -> String {
    let d = unix_now().saturating_sub(unix);
    if d < 60 { "now".into() } else if d < 3600 { format!("{}m", d / 60) } else if d < 86400 { format!("{}h", d / 3600) } else { format!("{}d", d / 86400) }
}

pub fn ago_filetime(ft: i64) -> String {
    let secs = ((now_filetime() - ft) / 10_000_000).max(0) as u64;
    ago(unix_now() - secs)
}

pub fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

pub fn open(target: &str) {
    unsafe {
        ShellExecuteW(None, &HSTRING::from("open"), &HSTRING::from(target), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

pub fn truncate(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= max { s } else { s.chars().take(max - 1).collect::<String>() + "\u{2026}" }
}

pub fn init_mta() {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
    }
}

/// Connected displays in Windows' order: (bounds, is the main display).
pub fn monitors() -> Vec<(windows::Win32::Foundation::RECT, bool)> {
    use windows::Win32::Foundation::{BOOL, LPARAM, RECT};
    use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO};
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<(RECT, bool)>);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(m, &mut mi).as_bool() { v.push((mi.rcMonitor, mi.dwFlags & 1 != 0)); }
        true.into()
    }
    let mut v: Vec<(RECT, bool)> = Vec::new();
    unsafe { let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut v as *mut _ as isize)); }
    v
}

/// Post a message to the notch window (main thread).
pub fn post_main(msg: u32) {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    let h = UI_HWND.load(std::sync::atomic::Ordering::Relaxed);
    unsafe { let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(HWND(h as _), msg, WPARAM(0), LPARAM(0)); }
}

/// HTTPS GET returning the body (call from a background thread).
pub fn http_get(url: &str) -> Option<String> {
    use windows::core::HSTRING;
    // some servers answer with an encoding WinINet can't decode (0x80072F8F); ask for plain bytes
    let filter = windows::Web::Http::Filters::HttpBaseProtocolFilter::new().ok()?;
    let _ = filter.SetAutomaticDecompression(false);
    let client = windows::Web::Http::HttpClient::Create(&filter).ok()?;
    let _ = client.DefaultRequestHeaders().ok()?.UserAgent().ok()?.TryParseAdd(&HSTRING::from("Winotch (desktop notch app)"));
    let uri = windows::Foundation::Uri::CreateUri(&HSTRING::from(url)).ok()?;
    match client.GetStringAsync(&uri).and_then(|op| op.get()) {
        Ok(h) => Some(h.to_string()),
        Err(e) => { log(&format!("http: {} failed: {} ({:?})", uri.Host().map(|h| h.to_string()).unwrap_or_default(), e.message(), e.code())); None }
    }
}

/// HTTPS POST of a JSON body with extra headers; returns (status, body). Call from a background thread.
pub fn http_post_json(url: &str, headers: &[(&str, &str)], body: &str) -> Result<(u16, String), String> {
    use windows::core::HSTRING;
    use windows::Web::Http::{HttpClient, HttpMethod, HttpRequestMessage, HttpStringContent};
    use windows::Storage::Streams::UnicodeEncoding;
    let err = |e: windows::core::Error| e.message().to_string();
    let client = HttpClient::new().map_err(err)?;
    let uri = windows::Foundation::Uri::CreateUri(&HSTRING::from(url)).map_err(err)?;
    let req = HttpRequestMessage::Create(&HttpMethod::Post().map_err(err)?, &uri).map_err(err)?;
    let h = req.Headers().map_err(err)?;
    let _ = h.UserAgent().map_err(err)?.TryParseAdd(&HSTRING::from("Winotch (desktop notch app)"));
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("authorization") {
            h.SetAuthorization(&windows::Web::Http::Headers::HttpCredentialsHeaderValue::Parse(&HSTRING::from(*v)).map_err(err)?).map_err(err)?;
        } else {
            h.TryAppendWithoutValidation(&HSTRING::from(*k), &HSTRING::from(*v)).map_err(err)?;
        }
    }
    let content = HttpStringContent::CreateFromStringWithEncodingAndMediaType(&HSTRING::from(body), UnicodeEncoding::Utf8, &HSTRING::from("application/json")).map_err(err)?;
    req.SetContent(&content).map_err(err)?;
    let resp = client.SendRequestAsync(&req).map_err(err)?.get().map_err(err)?;
    let status = resp.StatusCode().map_err(err)?.0 as u16;
    let text = resp.Content().map_err(err)?.ReadAsStringAsync().map_err(err)?.get().map_err(err)?.to_string();
    Ok((status, text))
}

/// Encrypt a secret for this Windows user (DPAPI) and hex-encode it.
pub fn protect(secret: &str) -> Option<String> {
    use windows::Win32::Security::Cryptography::{CryptProtectData, CRYPT_INTEGER_BLOB};
    unsafe {
        let mut data = secret.as_bytes().to_vec();
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_mut_ptr() };
        let mut out = CRYPT_INTEGER_BLOB::default();
        CryptProtectData(&input, windows::core::w!("Winotch"), None, None, None, 0, &mut out).ok()?;
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize);
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let _ = windows::Win32::Foundation::LocalFree(windows::Win32::Foundation::HLOCAL(out.pbData as _));
        Some(hex)
    }
}

/// Reverse of `protect`.
pub fn unprotect(hex: &str) -> Option<String> {
    use windows::Win32::Security::Cryptography::{CryptUnprotectData, CRYPT_INTEGER_BLOB};
    let mut bytes: Vec<u8> = (0..hex.len() / 2).filter_map(|i| u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()).collect();
    if bytes.is_empty() { return None; }
    unsafe {
        let input = CRYPT_INTEGER_BLOB { cbData: bytes.len() as u32, pbData: bytes.as_mut_ptr() };
        let mut out = CRYPT_INTEGER_BLOB::default();
        CryptUnprotectData(&input, None, None, None, None, 0, &mut out).ok()?;
        let s = String::from_utf8(std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec()).ok();
        let _ = windows::Win32::Foundation::LocalFree(windows::Win32::Foundation::HLOCAL(out.pbData as _));
        s
    }
}
