//! Notifications: read (read-only) the Windows notification platform database, which mirrors the
//! Action Center. The UserNotificationListener API only works for packaged apps.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant};

use windows::core::{s, w};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

use crate::state::{self, Banner, Image, Notif};
use crate::{imaging, util};

static CLEARED_BEFORE: AtomicI64 = AtomicI64::new(0);

pub fn clear_all() {
    let newest = state::with(|st| { let m = st.notifs.iter().map(|n| n.time).max().unwrap_or(0); st.notifs.clear(); m });
    CLEARED_BEFORE.store(newest.max(util::now_filetime()), Ordering::Relaxed);
    util::wake();
}

type Open = unsafe extern "C" fn(*const u8, *mut *mut c_void, i32, *const u8) -> i32;
type Prepare = unsafe extern "C" fn(*mut c_void, *const u16, i32, *mut *mut c_void, *mut *const u16) -> i32;
type Step = unsafe extern "C" fn(*mut c_void) -> i32;
type ColI64 = unsafe extern "C" fn(*mut c_void, i32) -> i64;
type ColText = unsafe extern "C" fn(*mut c_void, i32) -> *const u16;
type ColBlob = unsafe extern "C" fn(*mut c_void, i32) -> *const u8;
type ColBytes = unsafe extern "C" fn(*mut c_void, i32) -> i32;
type Fin = unsafe extern "C" fn(*mut c_void) -> i32;

struct Sqlite { open: Open, prepare: Prepare, step: Step, i64_: ColI64, text: ColText, blob: ColBlob, bytes: ColBytes, finalize: Fin, close: Fin }

impl Sqlite {
    fn load() -> Option<Self> {
        unsafe {
            let h = LoadLibraryW(w!("winsqlite3.dll")).ok()?;
            macro_rules! f { ($n:expr) => { std::mem::transmute(GetProcAddress(h, $n)?) } }
            Some(Sqlite {
                open: f!(s!("sqlite3_open_v2")), prepare: f!(s!("sqlite3_prepare16_v2")), step: f!(s!("sqlite3_step")),
                i64_: f!(s!("sqlite3_column_int64")), text: f!(s!("sqlite3_column_text16")), blob: f!(s!("sqlite3_column_blob")),
                bytes: f!(s!("sqlite3_column_bytes")), finalize: f!(s!("sqlite3_finalize")), close: f!(s!("sqlite3_close")),
            })
        }
    }

    /// rows of (id, aumid, arrival filetime, payload)
    fn toasts(&self, path: &str) -> Vec<(i64, String, i64, Vec<u8>)> {
        let mut rows = Vec::new();
        unsafe {
            let uri = format!("file:{}?mode=ro\0", path.replace('\\', "/"));
            let mut db = std::ptr::null_mut();
            if (self.open)(uri.as_ptr(), &mut db, 0x01 | 0x40, std::ptr::null()) != 0 { (self.close)(db); return rows; }
            let sql: Vec<u16> = "SELECT n.Id, h.PrimaryId, n.ArrivalTime, n.Payload FROM Notification n JOIN NotificationHandler h ON h.RecordId = n.HandlerId WHERE n.Type = 'toast' ORDER BY n.ArrivalTime DESC LIMIT 20\0".encode_utf16().collect();
            let mut st = std::ptr::null_mut();
            if (self.prepare)(db, sql.as_ptr(), -1, &mut st, std::ptr::null_mut()) == 0 {
                while (self.step)(st) == 100 {
                    let id = (self.i64_)(st, 0);
                    let p = (self.text)(st, 1);
                    let aumid = if p.is_null() { String::new() } else { let mut n = 0; while *p.add(n) != 0 { n += 1; } String::from_utf16_lossy(std::slice::from_raw_parts(p, n)) };
                    let arrival = (self.i64_)(st, 2);
                    let len = (self.bytes)(st, 3).max(0) as usize;
                    let b = (self.blob)(st, 3);
                    let payload = if b.is_null() || len == 0 { Vec::new() } else { std::slice::from_raw_parts(b, len).to_vec() };
                    rows.push((id, aumid, arrival, payload));
                }
                (self.finalize)(st);
            }
            (self.close)(db);
        }
        rows
    }
}

fn texts(payload: &[u8]) -> Vec<String> {
    let xml = String::from_utf8_lossy(payload);
    let mut out = Vec::new();
    let mut rest: &str = &xml;
    while let Some(i) = rest.find("<text") {
        rest = &rest[i + 5..];
        let Some(gt) = rest.find('>') else { break };
        if rest[..gt].ends_with('/') { rest = &rest[gt + 1..]; continue; }
        rest = &rest[gt + 1..];
        let Some(end) = rest.find("</text>") else { break };
        let t = rest[..end].replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&");
        if !t.trim().is_empty() { out.push(t.trim().to_string()); }
        rest = &rest[end..];
    }
    out
}

fn fallback_name(aumid: &str) -> String {
    let mut a = aumid.split('!').next().unwrap_or(aumid).to_string();
    if let Some(i) = a.rfind('_') { a.truncate(i); }
    let a = a.rsplit(['\\', '/', '.']).find(|s| !s.is_empty() && !s.eq_ignore_ascii_case("exe")).unwrap_or("Notification").to_string();
    let mut c = a.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

fn toasts_disabled() -> bool {
    winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\PushNotifications")
        .and_then(|k| k.get_value::<u32, _>("ToastEnabled")).map(|v| v == 0).unwrap_or(false)
}

pub fn spawn() {
    std::thread::spawn(|| {
        util::init_mta();
        let Some(sql) = Sqlite::load() else { util::log("winsqlite3 unavailable"); return };
        let db = format!("{}\\Microsoft\\Windows\\Notifications\\wpndatabase.db", std::env::var("LOCALAPPDATA").unwrap_or_default());
        let mut apps: HashMap<String, (String, Option<Image>)> = HashMap::new();
        let mut seen: HashSet<i64> = HashSet::new();
        let mut first = true;
        let mut off_checked = Instant::now() - Duration::from_secs(60);
        loop {
            if off_checked.elapsed() > Duration::from_secs(10) {
                let off = toasts_disabled();
                state::with(|st| st.toasts_off = off);
                off_checked = Instant::now();
            }
            let cleared = CLEARED_BEFORE.load(Ordering::Relaxed);
            let mut list = Vec::new();
            let mut fresh: Option<Notif> = None;
            for (id, aumid, arrival, payload) in sql.toasts(&db) {
                if arrival <= cleared { continue; }
                let (name, icon) = apps.entry(aumid.clone()).or_insert_with(|| {
                    (imaging::app_name(&aumid).unwrap_or_else(|| fallback_name(&aumid)), imaging::app_icon(&aumid, 64))
                }).clone();
                let t = texts(&payload);
                let n = Notif {
                    id, app: name.clone(),
                    title: t.first().cloned().unwrap_or_else(|| name.clone()),
                    body: t.iter().skip(1).cloned().collect::<Vec<_>>().join(" \u{00B7} "),
                    icon, time: arrival,
                };
                if seen.insert(id) && !first && fresh.is_none() { fresh = Some(n.clone()); }
                list.push(n);
            }
            first = false;
            let changed = state::with(|st| {
                let changed = st.notifs.len() != list.len() || st.notifs.iter().zip(&list).any(|(a, b)| a.id != b.id);
                st.notifs = list;
                if let Some(n) = fresh.clone() { if !st.focus { st.banner = Some((Banner::Notif(n), Instant::now())); } }
                changed
            });
            if changed || fresh.is_some() { util::wake(); }
            std::thread::sleep(Duration::from_millis(900));
        }
    });
}
