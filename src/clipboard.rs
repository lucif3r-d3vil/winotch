//! Clipboard history: the last 15 text copies, kept in memory only (never written to disk).
//! Copies that apps mark as private (password managers) are skipped.

use std::sync::Mutex;
use std::time::Duration;

use windows::core::w;
use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

use crate::state::{self, Clip};
use crate::util;

pub const MAX: usize = 15;
static OWN: Mutex<Option<String>> = Mutex::new(None);

pub fn listen(hwnd: HWND) {
    unsafe { if let Err(e) = AddClipboardFormatListener(hwnd) { util::log(&format!("clipboard listener: {e}")); } }
}

fn open(hwnd: HWND) -> bool {
    for _ in 0..8 {
        if unsafe { OpenClipboard(hwnd) }.is_ok() { return true; }
        std::thread::sleep(Duration::from_millis(15));
    }
    false
}

pub fn on_update(hwnd: HWND) {
    unsafe {
        let excl = RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
        let hist = RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory"));
        if IsClipboardFormatAvailable(excl).is_ok() { return; }
        // a Win+Shift+S snip: the screenshot watcher saves it if Snipping Tool doesn't
        if IsClipboardFormatAvailable(windows::Win32::System::Ole::CF_DIB.0 as u32).is_ok() && from_snipping_tool() {
            crate::screenshots::snip_on_clipboard();
        }
        if !open(hwnd) { return; }
        let mut private = false;
        if IsClipboardFormatAvailable(hist).is_ok() {
            if let Ok(h) = GetClipboardData(hist) {
                let p = GlobalLock(HGLOBAL(h.0)) as *const u32;
                if !p.is_null() { private = *p == 0; let _ = GlobalUnlock(HGLOBAL(h.0)); }
            }
        }
        let mut text = None;
        if !private {
            if let Ok(h) = GetClipboardData(CF_UNICODETEXT.0 as u32) {
                let p = GlobalLock(HGLOBAL(h.0)) as *const u16;
                if !p.is_null() {
                    let mut n = 0;
                    while *p.add(n) != 0 && n < 200_000 { n += 1; }
                    text = Some(String::from_utf16_lossy(std::slice::from_raw_parts(p, n)));
                    let _ = GlobalUnlock(HGLOBAL(h.0));
                }
            }
        }
        let _ = CloseClipboard();
        let Some(t) = text else { return };
        if t.trim().is_empty() { return; }
        let own = OWN.lock().unwrap().take();
        if own.as_deref() == Some(t.as_str()) { return; }
        crate::phone::clipboard_changed(&t);
        push(t);
    }
}

/// Put text on the clipboard (from the phone): it lands in history but is not sent back.
pub fn set_text(t: &str) {
    let hwnd = HWND(util::UI_HWND.load(std::sync::atomic::Ordering::Relaxed) as _);
    unsafe {
        if !open(hwnd) { return; }
        let _ = EmptyClipboard();
        let wide: Vec<u16> = t.encode_utf16().chain(std::iter::once(0)).collect();
        if let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) {
            let p = GlobalLock(h) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
                let _ = GlobalUnlock(h);
                *OWN.lock().unwrap() = Some(t.to_string());
                let _ = SetClipboardData(CF_UNICODETEXT.0 as u32, HANDLE(h.0));
            }
        }
        let _ = CloseClipboard();
    }
    push(t.to_string());
}

fn push(t: String) {
    state::with(|st| {
        st.clips.retain(|c| c.text != t);
        st.clips.insert(0, Clip { text: t, time: util::unix_now() });
        st.clips.truncate(MAX);
    });
    util::wake();
}

pub fn clear() {
    state::with(|st| st.clips.clear());
    util::wake();
}

/// Put item `i` back on the clipboard and paste it into the app you were using.
pub fn paste(hwnd: HWND, i: usize) {
    let Some(t) = state::with(|st| st.clips.get(i).map(|c| c.text.clone())) else { return };
    unsafe {
        if !open(hwnd) { return; }
        let _ = EmptyClipboard();
        let wide: Vec<u16> = t.encode_utf16().chain(std::iter::once(0)).collect();
        if let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) {
            let p = GlobalLock(h) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
                let _ = GlobalUnlock(h);
                *OWN.lock().unwrap() = Some(t.clone());
                let _ = SetClipboardData(CF_UNICODETEXT.0 as u32, HANDLE(h.0));
            }
        }
        let _ = CloseClipboard();
    }
    push(t);
    // the notch never takes focus, so Ctrl+V lands in the app that was already focused
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(80));
        let key = |vk: VIRTUAL_KEY, up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: 0, dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) }, time: 0, dwExtraInfo: 0 } },
        };
        let seq = [key(VK_CONTROL, false), key(VK_V, false), key(VK_V, true), key(VK_CONTROL, true)];
        unsafe { SendInput(&seq, std::mem::size_of::<INPUT>() as i32); }
    });
}

/// Current clipboard text, if any.
pub fn text() -> Option<String> {
    unsafe {
        if OpenClipboard(None).is_err() { return None; }
        let mut out = None;
        if let Ok(h) = GetClipboardData(CF_UNICODETEXT.0 as u32) {
            let p = GlobalLock(HGLOBAL(h.0)) as *const u16;
            if !p.is_null() {
                let mut n = 0;
                while *p.add(n) != 0 { n += 1; }
                out = Some(String::from_utf16_lossy(std::slice::from_raw_parts(p, n)));
                let _ = GlobalUnlock(HGLOBAL(h.0));
            }
        }
        let _ = CloseClipboard();
        out
    }
}

/// Put files on the clipboard (CF_HDROP), so they paste into Explorer, chat apps and upload boxes.
pub fn set_files(paths: &[String]) {
    use windows::Win32::System::Ole::CF_HDROP;
    use windows::Win32::UI::Shell::DROPFILES;
    if paths.is_empty() { return; }
    let hwnd = HWND(util::UI_HWND.load(std::sync::atomic::Ordering::Relaxed) as _);
    let mut list: Vec<u16> = Vec::new();
    for p in paths { list.extend(p.encode_utf16()); list.push(0); }
    list.push(0);
    let head = std::mem::size_of::<DROPFILES>();
    unsafe {
        let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, head + list.len() * 2) else { return };
        let p = GlobalLock(h) as *mut u8;
        if p.is_null() { return; }
        let df = DROPFILES { pFiles: head as u32, fWide: true.into(), ..Default::default() };
        std::ptr::copy_nonoverlapping(&df as *const DROPFILES as *const u8, p, head);
        std::ptr::copy_nonoverlapping(list.as_ptr() as *const u8, p.add(head), list.len() * 2);
        let _ = GlobalUnlock(h);
        if !open(hwnd) { return; }
        let _ = EmptyClipboard();
        let _ = SetClipboardData(CF_HDROP.0 as u32, HANDLE(h.0));
        let _ = CloseClipboard();
    }
}

/// Did the snipping tool put the current clipboard contents there?
fn from_snipping_tool() -> bool {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    unsafe {
        let Ok(owner) = GetClipboardOwner() else { return false };
        let mut pid = 0u32;
        GetWindowThreadProcessId(owner, Some(&mut pid));
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        let exe = String::from_utf16_lossy(&buf[..len as usize]).to_lowercase();
        ok && ["\\snippingtool.exe", "\\screenclippinghost.exe", "\\screensketch.exe"].iter().any(|n| exe.ends_with(n))
    }
}
