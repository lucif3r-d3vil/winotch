//! Calendar subscriptions: iCalendar (.ics) links such as Google Calendar's "secret address in
//! iCal format" or Outlook's published calendar link. No sign-in: the link itself is the key.
//! Recurring events (RRULE) are expanded for the next week, in the event's own time zone.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};

use windows::core::{s, HSTRING};
use windows::Foundation::Uri;
use windows::Web::Http::HttpClient;
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Time::TzSpecificLocalTimeToSystemTime;

use crate::util;

/// Saved calendar links (settings.json "calendars").
pub static LINKS: LazyLock<Mutex<Vec<String>>> = LazyLock::new(|| Mutex::new(Vec::new()));
/// Last fetch result per link: Ok(event count) or Err(message), shown in Settings.
pub static STATUS: LazyLock<Mutex<HashMap<String, Result<usize, String>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

const MAX_BYTES: usize = 16 << 20;

/// webcal:// is https:// in disguise; only https links are accepted.
pub fn normalize(url: &str) -> Option<String> {
    let u = url.trim();
    let u = if let Some(r) = u.strip_prefix("webcal://") { format!("https://{r}") } else { u.to_string() };
    (u.starts_with("https://") && u.len() > 12 && !u.contains(char::is_whitespace)).then_some(u)
}

/// Short label for a link (host + a hint of the path) without showing the secret part.
pub fn label(url: &str) -> String {
    let rest = url.trim_start_matches("https://");
    let host = rest.split('/').next().unwrap_or(rest);
    match host {
        "calendar.google.com" => "Google Calendar".into(),
        h if h.contains("outlook") || h.contains("office365") || h.contains("live.com") => "Outlook calendar".into(),
        h if h.contains("icloud.com") => "iCloud calendar".into(),
        h => h.to_string(),
    }
}

// ------------------------------------------------------------------ parsing

#[derive(Clone, Copy, Debug, PartialEq)]
struct Civil { y: i32, m: u32, d: u32, h: u32, mi: u32, s: u32 }

#[derive(Clone, Debug)]
enum When { Utc(Civil), Zoned(Civil, String), Floating(Civil), Date(Civil) }

impl When {
    fn civil(&self) -> Civil { match self { When::Utc(c) | When::Zoned(c, _) | When::Floating(c) | When::Date(c) => *c } }
    fn all_day(&self) -> bool { matches!(self, When::Date(_)) }
    /// Same kind of time (zone) at another civil time.
    fn with(&self, c: Civil) -> When {
        match self { When::Utc(_) => When::Utc(c), When::Zoned(_, z) => When::Zoned(c, z.clone()), When::Floating(_) => When::Floating(c), When::Date(_) => When::Date(c) }
    }
    fn unix(&self) -> Option<i64> {
        match self {
            When::Utc(c) => Some(civil_unix(c)),
            When::Zoned(c, z) => zoned_unix(c, z).or_else(|| local_unix(c)),
            When::Floating(c) | When::Date(c) => local_unix(c),
        }
    }
}

#[derive(Clone, Debug, Default)]
struct Rule { freq: String, interval: i64, count: Option<u32>, until: Option<i64>, byday: Vec<(i32, u32)>, bymonthday: Vec<i32>, bymonth: Vec<u32> }

#[derive(Clone, Debug)]
pub struct Vevent {
    uid: String,
    title: String,
    texts: Vec<String>,
    start: When,
    end: Option<When>,
    dur: Option<i64>,
    rule: Option<Rule>,
    exdates: Vec<i64>,
    recurrence_id: Option<i64>,
    cancelled: bool,
}

/// One occurrence, in unix seconds.
#[derive(Clone, Debug)]
pub struct Occ { pub start: i64, pub end: i64, pub all_day: bool, pub title: String, pub texts: Vec<String> }

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() { Some('n') | Some('N') => out.push('\n'), Some(o) => out.push(o), None => {} }
        } else { out.push(c); }
    }
    out
}

fn num<T: std::str::FromStr>(s: &str) -> Option<T> { s.parse().ok() }

fn parse_civil(v: &str) -> Option<(Civil, bool, bool)> {
    // 20261219 or 20261219T093000 or 20261219T093000Z
    let v = v.trim();
    let date_only = v.len() == 8;
    let utc = v.ends_with('Z');
    let d = v.get(0..8)?;
    let c = Civil { y: num(&d[0..4])?, m: num(&d[4..6])?, d: num(&d[6..8])?, h: 0, mi: 0, s: 0 };
    if date_only { return Some((c, true, false)); }
    let t = v.get(9..15)?;
    Some((Civil { h: num(&t[0..2])?, mi: num(&t[2..4])?, s: num(&t[4..6])?, ..c }, false, utc))
}

fn parse_when(params: &str, value: &str) -> Option<When> {
    let (c, date, utc) = parse_civil(value)?;
    if date || params.contains("VALUE=DATE") && !params.contains("VALUE=DATE-TIME") { return Some(When::Date(Civil { h: 0, mi: 0, s: 0, ..c })); }
    if utc { return Some(When::Utc(c)); }
    if let Some(tz) = params.split(';').find_map(|p| p.strip_prefix("TZID=")) {
        return Some(When::Zoned(c, tz.trim_matches('"').to_string()));
    }
    Some(When::Floating(c))
}

fn parse_duration(v: &str) -> Option<i64> {
    // P1D, PT1H30M, P1W, -PT15M
    let neg = v.starts_with('-');
    let v = v.trim_start_matches(['+', '-']).strip_prefix('P')?;
    let (mut total, mut n, mut in_time) = (0i64, 0i64, false);
    for ch in v.chars() {
        match ch {
            '0'..='9' => n = n * 10 + ch.to_digit(10)? as i64,
            'T' => in_time = true,
            'W' => { total += n * 7 * 86400; n = 0; }
            'D' => { total += n * 86400; n = 0; }
            'H' if in_time => { total += n * 3600; n = 0; }
            'M' if in_time => { total += n * 60; n = 0; }
            'S' if in_time => { total += n; n = 0; }
            _ => return None,
        }
    }
    Some(if neg { -total } else { total })
}

const DAYS: [&str; 7] = ["SU", "MO", "TU", "WE", "TH", "FR", "SA"];

fn parse_rule(v: &str, start: &When) -> Rule {
    let mut r = Rule { interval: 1, ..Default::default() };
    for part in v.split(';') {
        let Some((k, val)) = part.split_once('=') else { continue };
        match k {
            "FREQ" => r.freq = val.to_string(),
            "INTERVAL" => r.interval = num(val).unwrap_or(1).max(1),
            "COUNT" => r.count = num(val),
            "UNTIL" => r.until = parse_civil(val).and_then(|(c, date, utc)| {
                if utc { Some(civil_unix(&c)) } else if date { start.with(Civil { h: 23, mi: 59, s: 59, ..c }).unix() } else { start.with(c).unix() }
            }),
            "BYDAY" => r.byday = val.split(',').filter_map(|d| {
                let d = d.trim();
                let (ord, wd) = d.split_at(d.len().saturating_sub(2));
                Some((if ord.is_empty() { 0 } else { num(ord)? }, DAYS.iter().position(|x| *x == wd)? as u32))
            }).collect(),
            "BYMONTHDAY" => r.bymonthday = val.split(',').filter_map(num).collect(),
            "BYMONTH" => r.bymonth = val.split(',').filter_map(num).collect(),
            _ => {}
        }
    }
    r
}

pub fn parse(text: &str) -> Vec<Vevent> {
    // unfold continuation lines
    let mut lines: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let l = raw.trim_end_matches('\r');
        if (l.starts_with(' ') || l.starts_with('\t')) && !lines.is_empty() { lines.last_mut().unwrap().push_str(&l[1..]); } else { lines.push(l.to_string()); }
    }
    let mut out = Vec::new();
    let mut cur: Option<HashMap<String, Vec<(String, String)>>> = None;
    let mut depth_other = 0;
    for l in lines {
        if l == "BEGIN:VEVENT" { cur = Some(HashMap::new()); continue; }
        if l == "END:VEVENT" {
            if let Some(p) = cur.take() { if let Some(e) = build(p) { out.push(e); } }
            continue;
        }
        let Some(p) = cur.as_mut() else { continue };
        // skip nested components (VALARM)
        if l.starts_with("BEGIN:") { depth_other += 1; continue; }
        if l.starts_with("END:") { depth_other -= 1; continue; }
        if depth_other > 0 { continue; }
        let Some((head, value)) = l.split_once(':') else { continue };
        let (name, params) = head.split_once(';').unwrap_or((head, ""));
        p.entry(name.to_ascii_uppercase()).or_default().push((params.to_string(), value.to_string()));
    }
    out
}

fn build(p: HashMap<String, Vec<(String, String)>>) -> Option<Vevent> {
    let first = |k: &str| p.get(k).and_then(|v| v.first()).cloned();
    let (sp, sv) = first("DTSTART")?;
    let start = parse_when(&sp, &sv)?;
    let end = first("DTEND").and_then(|(ep, ev)| parse_when(&ep, &ev));
    let dur = first("DURATION").and_then(|(_, v)| parse_duration(&v));
    let rule = first("RRULE").map(|(_, v)| parse_rule(&v, &start));
    let mut exdates = Vec::new();
    for (ep, ev) in p.get("EXDATE").cloned().unwrap_or_default() {
        for one in ev.split(',') { if let Some(w) = parse_when(&ep, one) { if let Some(u) = w.unix() { exdates.push(u); } } }
    }
    let recurrence_id = first("RECURRENCE-ID").and_then(|(rp, rv)| parse_when(&rp, &rv)).and_then(|w| w.unix());
    let mut texts = Vec::new();
    for k in ["LOCATION", "DESCRIPTION", "URL", "X-GOOGLE-CONFERENCE", "X-MICROSOFT-SKYPETEAMSMEETINGURL"] {
        if let Some((_, v)) = first(k) { texts.push(unescape(&v)); }
    }
    Some(Vevent {
        uid: first("UID").map(|x| x.1).unwrap_or_default(),
        title: first("SUMMARY").map(|x| unescape(&x.1)).filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "(No title)".into()),
        texts, start, end, dur, rule, exdates, recurrence_id,
        cancelled: first("STATUS").map(|x| x.1.eq_ignore_ascii_case("CANCELLED")).unwrap_or(false),
    })
}

// ------------------------------------------------------------------ dates

fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y } as i64;
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    ((if m <= 2 { y + 1 } else { y }) as i32, m, d)
}

fn civil_unix(c: &Civil) -> i64 { days_from_civil(c.y, c.m, c.d) * 86400 + (c.h * 3600 + c.mi * 60 + c.s) as i64 }
/// 0 = Sunday
fn weekday(days: i64) -> u32 { (days + 4).rem_euclid(7) as u32 }
fn days_in_month(y: i32, m: u32) -> u32 { (days_from_civil(if m == 12 { y + 1 } else { y }, if m == 12 { 1 } else { m + 1 }, 1) - days_from_civil(y, m, 1)) as u32 }

fn local_unix(c: &Civil) -> Option<i64> {
    let st = SYSTEMTIME { wYear: c.y as u16, wMonth: c.m as u16, wDay: c.d as u16, wHour: c.h as u16, wMinute: c.mi as u16, wSecond: c.s as u16, ..Default::default() };
    let mut utc = SYSTEMTIME::default();
    unsafe { TzSpecificLocalTimeToSystemTime(None, &st, &mut utc).ok()?; }
    Some(civil_unix(&Civil { y: utc.wYear as i32, m: utc.wMonth as u32, d: utc.wDay as u32, h: utc.wHour as u32, mi: utc.wMinute as u32, s: utc.wSecond as u32 }))
}

// ICU (icu.dll, Windows 10 1903+) converts IANA and Windows time zone names; loaded on demand.
type UcalOpen = unsafe extern "C" fn(*const u16, i32, *const u8, i32, *mut i32) -> *mut core::ffi::c_void;
type UcalClose = unsafe extern "C" fn(*mut core::ffi::c_void);
type UcalSetDateTime = unsafe extern "C" fn(*mut core::ffi::c_void, i32, i32, i32, i32, i32, i32, *mut i32);
type UcalGetMillis = unsafe extern "C" fn(*const core::ffi::c_void, *mut i32) -> f64;
type UcalWinId = unsafe extern "C" fn(*const u16, i32, *const u8, *mut u16, i32, *mut i32) -> i32;
struct Icu { open: UcalOpen, close: UcalClose, set: UcalSetDateTime, millis: UcalGetMillis, winid: UcalWinId }
unsafe impl Send for Icu {}
unsafe impl Sync for Icu {}

static ICU: LazyLock<Option<Icu>> = LazyLock::new(|| unsafe {
    let lib = LoadLibraryW(&HSTRING::from("icu.dll")).ok()?;
    Some(Icu {
        open: std::mem::transmute(GetProcAddress(lib, s!("ucal_open"))?),
        close: std::mem::transmute(GetProcAddress(lib, s!("ucal_close"))?),
        set: std::mem::transmute(GetProcAddress(lib, s!("ucal_setDateTime"))?),
        millis: std::mem::transmute(GetProcAddress(lib, s!("ucal_getMillis"))?),
        winid: std::mem::transmute(GetProcAddress(lib, s!("ucal_getTimeZoneIDForWindowsID"))?),
    })
});

fn zoned_unix(c: &Civil, tz: &str) -> Option<i64> {
    let icu = ICU.as_ref()?;
    unsafe {
        let mut id: Vec<u16> = tz.encode_utf16().collect();
        // Outlook uses Windows zone names ("W. Europe Standard Time"): map them to IANA
        if !tz.contains('/') && tz != "UTC" && tz != "GMT" {
            let mut buf = [0u16; 64];
            let mut st = 0i32;
            let n = (icu.winid)(id.as_ptr(), id.len() as i32, std::ptr::null(), buf.as_mut_ptr(), 64, &mut st);
            if st <= 0 && n > 0 { id = buf[..n as usize].to_vec(); } else { return None; }
        }
        let mut st = 0i32;
        let cal = (icu.open)(id.as_ptr(), id.len() as i32, std::ptr::null(), 1, &mut st);
        if cal.is_null() || st > 0 { return None; }
        (icu.set)(cal, c.y, c.m as i32 - 1, c.d as i32, c.h as i32, c.mi as i32, c.s as i32, &mut st);
        let ms = (icu.millis)(cal, &mut st);
        (icu.close)(cal);
        if st > 0 { return None; }
        // setDateTime keeps the calendar's current milliseconds: drop them
        Some((ms / 1000.0).floor() as i64)
    }
}

// ------------------------------------------------------------------ expansion

/// Civil start times of a rule, in order, until `stop` returns true.
fn each_candidate(start: Civil, r: &Rule, mut f: impl FnMut(Civil) -> bool) {
    let sd = days_from_civil(start.y, start.m, start.d);
    let at = |days: i64| { let (y, m, d) = civil_from_days(days); Civil { y, m, d, ..start } };
    let month_days = |y: i32, m: u32| -> Vec<u32> {
        let dim = days_in_month(y, m);
        let mut v: Vec<u32> = Vec::new();
        if !r.bymonthday.is_empty() {
            for &md in &r.bymonthday { let d = if md > 0 { md } else { dim as i32 + 1 + md }; if d >= 1 && d as u32 <= dim { v.push(d as u32); } }
        } else if !r.byday.is_empty() {
            let first = days_from_civil(y, m, 1);
            for &(ord, wd) in &r.byday {
                let all: Vec<u32> = (1..=dim).filter(|d| weekday(first + *d as i64 - 1) == wd).collect();
                match ord { 0 => v.extend(all), o if o > 0 => { if let Some(d) = all.get(o as usize - 1) { v.push(*d); } } o => { if let Some(d) = all.len().checked_sub((-o) as usize).and_then(|i| all.get(i)) { v.push(*d); } } }
            }
        } else if start.d <= dim { v.push(start.d); }
        v.sort(); v.dedup(); v
    };
    for k in 0..20_000i64 {
        let mut days: Vec<i64> = Vec::new();
        match r.freq.as_str() {
            "DAILY" => days.push(sd + k * r.interval),
            "WEEKLY" => {
                let ws = sd - ((weekday(sd) + 6) % 7) as i64 + k * r.interval * 7; // weeks start on Monday
                let wds: Vec<u32> = if r.byday.is_empty() { vec![weekday(sd)] } else { r.byday.iter().map(|x| x.1).collect() };
                for wd in wds { days.push(ws + ((wd + 6) % 7) as i64); }
            }
            "MONTHLY" => {
                let mi = start.m as i64 - 1 + k * r.interval;
                let (y, m) = (start.y + mi.div_euclid(12) as i32, mi.rem_euclid(12) as u32 + 1);
                for d in month_days(y, m) { days.push(days_from_civil(y, m, d)); }
            }
            "YEARLY" => {
                let y = start.y + (k * r.interval) as i32;
                let months = if r.bymonth.is_empty() { vec![start.m] } else { r.bymonth.clone() };
                for m in months { for d in month_days(y, m) { days.push(days_from_civil(y, m, d)); } }
            }
            _ => { f(start); return; }
        }
        days.sort();
        for d in days {
            if d < sd { continue; }
            let c = at(d);
            if r.freq == "DAILY" {
                if !r.bymonth.is_empty() && !r.bymonth.contains(&c.m) { continue; }
                if !r.byday.is_empty() && !r.byday.iter().any(|x| x.1 == weekday(d)) { continue; }
            }
            if f(c) { return; }
        }
    }
}

/// Occurrences overlapping [from, to) (unix seconds).
pub fn occurrences(events: &[Vevent], from: i64, to: i64) -> Vec<Occ> {
    let overridden: HashSet<(String, i64)> = events.iter().filter_map(|e| e.recurrence_id.map(|r| (e.uid.clone(), r))).collect();
    let mut out = Vec::new();
    for e in events.iter().filter(|e| !e.cancelled) {
        let Some(s0) = e.start.unix() else { continue };
        let len = e.end.as_ref().and_then(|x| x.unix()).map(|x| x - s0).or(e.dur).unwrap_or(if e.start.all_day() { 86400 } else { 0 }).max(0);
        let mut push = |s: i64| {
            if s < to && s + len.max(1) > from { out.push(Occ { start: s, end: s + len, all_day: e.start.all_day(), title: e.title.clone(), texts: e.texts.clone() }); }
        };
        match &e.rule {
            None => push(s0),
            Some(r) => {
                let mut n = 0u32;
                each_candidate(e.start.civil(), r, |c| {
                    let Some(s) = e.start.with(c).unix() else { return false };
                    if r.until.map(|u| s > u).unwrap_or(false) || s >= to { return true; }
                    n += 1;
                    if r.count.map(|cn| n > cn).unwrap_or(false) { return true; }
                    if !e.exdates.contains(&s) && !overridden.contains(&(e.uid.clone(), s)) { push(s); }
                    false
                });
            }
        }
    }
    out
}

// ------------------------------------------------------------------ fetching

static CACHE: LazyLock<Mutex<HashMap<String, (std::time::Instant, Vec<Vevent>)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn fetch(url: &str) -> Result<String, String> {
    let client = HttpClient::new().map_err(|e| e.to_string())?;
    if let Ok(h) = client.DefaultRequestHeaders() { if let Ok(ua) = h.UserAgent() { let _ = ua.TryParseAdd(&HSTRING::from("Winotch (desktop notch app)")); } }
    let uri = Uri::CreateUri(&HSTRING::from(url)).map_err(|e| e.to_string())?;
    let resp = client.GetAsync(&uri).map_err(|e| e.to_string())?.get().map_err(|_| "could not reach the calendar".to_string())?;
    let code = resp.StatusCode().map(|c| c.0).unwrap_or(0);
    if !(200..300).contains(&code) { return Err(format!("the calendar server said {code}")); }
    let body = resp.Content().map_err(|e| e.to_string())?.ReadAsStringAsync().map_err(|e| e.to_string())?.get().map_err(|e| e.to_string())?.to_string();
    if body.len() > MAX_BYTES { return Err("calendar is too large".into()); }
    if !body.contains("BEGIN:VCALENDAR") { return Err("that link is not an iCal (.ics) calendar".into()); }
    Ok(body)
}

/// Occurrences from every subscribed calendar between `from` and `to`. Calendars are refetched
/// every 15 minutes (or when `force`).
pub fn upcoming(from: i64, to: i64, force: bool) -> Vec<Occ> {
    let links = LINKS.lock().unwrap().clone();
    let mut out = Vec::new();
    for url in links {
        let fresh = CACHE.lock().unwrap().get(&url).map(|(t, _)| t.elapsed().as_secs() < 900).unwrap_or(false);
        if !fresh || force {
            match fetch(&url) {
                Ok(body) => {
                    let evs = parse(&body);
                    STATUS.lock().unwrap().insert(url.clone(), Ok(evs.len()));
                    CACHE.lock().unwrap().insert(url.clone(), (std::time::Instant::now(), evs));
                }
                Err(e) => {
                    util::log(&format!("calendar link ({}): {e}", label(&url)));
                    STATUS.lock().unwrap().insert(url.clone(), Err(e));
                    // keep the last good copy, retry in a minute
                    if let Some(c) = CACHE.lock().unwrap().get_mut(&url) { c.0 = std::time::Instant::now() - std::time::Duration::from_secs(840); }
                }
            }
        }
        if let Some((_, evs)) = CACHE.lock().unwrap().get(&url) { out.extend(occurrences(evs, from, to)); }
    }
    out
}

pub fn forget(url: &str) {
    CACHE.lock().unwrap().remove(url);
    STATUS.lock().unwrap().remove(url);
}

#[cfg(test)]
mod tests {
    use super::*;
    const CAL: &str = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTART:20261221T090000Z\r\nDTEND:20261221T093000Z\r\nRRULE:FREQ=WEEKLY;BYDAY=MO,WE;COUNT=4\r\nEXDATE:20261223T090000Z\r\nSUMMARY:Stand\r\n -up\r\nBEGIN:VALARM\r\nTRIGGER:-PT10M\r\nEND:VALARM\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:b\r\nDTSTART;VALUE=DATE:20261225\r\nSUMMARY:Holiday\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:c\r\nDTSTART;TZID=America/New_York:20261222T100000\r\nDURATION:PT1H\r\nSUMMARY:NY call\r\nDESCRIPTION:Join https://meet.google.com/abc-defg-hij\\nthanks\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:d\r\nDTSTART;TZID=W. Europe Standard Time:20261222T100000\r\nDTEND;TZID=W. Europe Standard Time:20261222T110000\r\nRRULE:FREQ=MONTHLY;BYDAY=-1MO\r\nSUMMARY:Monthly\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    #[test]
    fn expands() {
        let evs = parse(CAL);
        assert_eq!(evs.len(), 4);
        assert_eq!(evs[0].title, "Stand-up");
        let from = civil_unix(&Civil { y: 2026, m: 12, d: 20, h: 0, mi: 0, s: 0 });
        let to = from + 40 * 86400;
        let o = occurrences(&evs, from, to);
        let stand: Vec<i64> = o.iter().filter(|x| x.title == "Stand-up").map(|x| x.start).collect();
        // Mon 21, (Wed 23 excluded), Mon 28, Wed 30 = COUNT 4 minus the exdate
        assert_eq!(stand.len(), 3, "{stand:?}");
        assert_eq!(stand[0], civil_unix(&Civil { y: 2026, m: 12, d: 21, h: 9, mi: 0, s: 0 }));
        let ny = o.iter().find(|x| x.title == "NY call").unwrap();
        assert_eq!(ny.start, civil_unix(&Civil { y: 2026, m: 12, d: 22, h: 15, mi: 0, s: 0 })); // EST = UTC-5
        assert_eq!(ny.end - ny.start, 3600);
        assert!(ny.texts[0].contains("meet.google.com/abc-defg-hij\nthanks"));
        let monthly: Vec<i64> = o.iter().filter(|x| x.title == "Monthly").map(|x| x.start).collect();
        // last Monday of December 2026 is the 28th, of January 2027 the 25th; CET = UTC+1
        assert_eq!(monthly, vec![civil_unix(&Civil { y: 2026, m: 12, d: 28, h: 9, mi: 0, s: 0 }), civil_unix(&Civil { y: 2027, m: 1, d: 25, h: 9, mi: 0, s: 0 })]);
        assert!(o.iter().any(|x| x.title == "Holiday" && x.all_day));
    }
}
