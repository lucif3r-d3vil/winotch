//! Per-app volume: the sound sessions on the default output, grouped by program.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use windows::core::{Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, BOOL};
use windows::Win32::Media::Audio::*;
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};

use crate::state::{self, MixApp};
use crate::{imaging, util};

pub enum Cmd { Volume(String, f32), Mute(String) }

static TX: OnceLock<Mutex<Sender<Cmd>>> = OnceLock::new();
/// Last time the UI showed the mixer (unix seconds); the list is only kept fresh while someone looks.
static WANTED: AtomicU64 = AtomicU64::new(0);

pub fn send(c: Cmd) {
    if let Some(tx) = TX.get() { let _ = tx.lock().unwrap().send(c); }
}

/// Called while the mixer is on screen.
pub fn want() { WANTED.store(util::unix_now(), Ordering::Relaxed); }

pub fn spawn() {
    let (tx, rx) = channel();
    let _ = TX.set(Mutex::new(tx));
    std::thread::spawn(move || run(rx));
}

struct Session { key: String, vol: ISimpleAudioVolume, active: bool }

fn run(rx: Receiver<Cmd>) {
    util::init_mta();
    let mut names: HashMap<String, (String, Option<state::Image>)> = HashMap::new();
    let mut sessions: Vec<Session> = Vec::new();
    loop {
        let looking = util::unix_now().saturating_sub(WANTED.load(Ordering::Relaxed)) < 3;
        if !looking {
            if !sessions.is_empty() { sessions.clear(); state::with(|st| st.mixer.clear()); }
            // still drain commands so nothing piles up
            while rx.try_recv().is_ok() {}
            std::thread::sleep(Duration::from_millis(400));
            continue;
        }
        sessions = list().unwrap_or_default();
        while let Ok(c) = rx.try_recv() {
            unsafe {
                match c {
                    Cmd::Volume(k, v) => for s in sessions.iter().filter(|s| s.key == k) {
                        let _ = s.vol.SetMasterVolume(v.clamp(0.0, 1.0), std::ptr::null());
                        let _ = s.vol.SetMute(BOOL(0), std::ptr::null());
                    },
                    Cmd::Mute(k) => {
                        let m = sessions.iter().find(|s| s.key == k).and_then(|s| s.vol.GetMute().ok()).map(|b| b.as_bool()).unwrap_or(false);
                        for s in sessions.iter().filter(|s| s.key == k) { let _ = s.vol.SetMute(BOOL(!m as i32), std::ptr::null()); }
                    }
                }
            }
        }
        // one row per program: loudest session wins the slider, muted only if all are
        let mut apps: Vec<MixApp> = Vec::new();
        for s in &sessions {
            let (v, m) = unsafe { (s.vol.GetMasterVolume().unwrap_or(1.0), s.vol.GetMute().map(|b| b.as_bool()).unwrap_or(false)) };
            if let Some(a) = apps.iter_mut().find(|a| a.key == s.key) {
                a.volume = a.volume.max(v); a.muted &= m; a.active |= s.active;
                continue;
            }
            let (name, icon) = names.entry(s.key.clone()).or_insert_with(|| describe(&s.key)).clone();
            apps.push(MixApp { key: s.key.clone(), name, icon, volume: v, muted: m, active: s.active });
        }
        apps.sort_by(|a, b| b.active.cmp(&a.active).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        let changed = state::with(|st| {
            let same = st.mixer.len() == apps.len() && st.mixer.iter().zip(&apps).all(|(x, y)| x.key == y.key && (x.volume - y.volume).abs() < 0.005 && x.muted == y.muted && x.active == y.active);
            st.mixer = apps;
            !same
        });
        if changed { util::wake(); }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn list() -> windows::core::Result<Vec<Session>> {
    let mut out = Vec::new();
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let dev = en.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let mgr: IAudioSessionManager2 = dev.Activate(CLSCTX_ALL, None)?;
        let sessions = mgr.GetSessionEnumerator()?;
        let me = std::process::id();
        for i in 0..sessions.GetCount()? {
            let Ok(ctl) = sessions.GetSession(i) else { continue };
            let Ok(c2) = ctl.cast::<IAudioSessionControl2>() else { continue };
            let st = ctl.GetState().unwrap_or(AudioSessionStateExpired);
            if st == AudioSessionStateExpired { continue; }
            let pid = c2.GetProcessId().unwrap_or(0);
            if pid == me { continue; }
            let key = if c2.IsSystemSoundsSession() == windows::Win32::Foundation::S_OK || pid == 0 { "system".to_string() } else {
                match exe_path(pid) { Some(p) => p, None => continue }
            };
            let Ok(vol) = ctl.cast::<ISimpleAudioVolume>() else { continue };
            out.push(Session { key, vol, active: st == AudioSessionStateActive });
        }
    }
    Ok(out)
}

fn exe_path(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// Friendly name ("Spotify", "Google Chrome") and icon of a program.
fn describe(key: &str) -> (String, Option<state::Image>) {
    if key == "system" { return ("System sounds".into(), None); }
    let name = file_description(key).unwrap_or_else(|| {
        let stem = std::path::Path::new(key).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let mut c = stem.chars();
        c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or(stem)
    });
    (name, imaging::file_icon(key, 32))
}

fn file_description(path: &str) -> Option<String> {
    unsafe {
        let p = HSTRING::from(path);
        let size = GetFileVersionInfoSizeW(&p, None);
        if size == 0 { return None; }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&p, 0, size, data.as_mut_ptr() as _).ok()?;
        // first language/codepage pair
        let mut ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        let mut lang = (0x0409u16, 0x04B0u16);
        if VerQueryValueW(data.as_ptr() as _, &HSTRING::from("\\VarFileInfo\\Translation"), &mut ptr, &mut len).as_bool() && len >= 4 {
            let pair = ptr as *const u16;
            lang = (*pair, *pair.add(1));
        }
        for (l, c) in [lang, (0x0409, 0x04B0), (0x0409, 0x04E4)] {
            let q = HSTRING::from(format!("\\StringFileInfo\\{l:04x}{c:04x}\\FileDescription"));
            if VerQueryValueW(data.as_ptr() as _, PCWSTR(q.as_ptr()), &mut ptr, &mut len).as_bool() && len > 1 {
                let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr as *const u16, len as usize - 1)).trim().to_string();
                if !s.is_empty() { return Some(s); }
            }
        }
        None
    }
}
