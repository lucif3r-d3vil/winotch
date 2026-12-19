//! Command bar: a hotkey opens a search box in the notch. Type to launch apps, do maths,
//! convert units and currencies, find files, or run Winotch actions.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::PWSTR;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::*;

use crate::state::Image;
use crate::{imaging, util};

/// Shortcut that opens the bar: 0 off, 1 Alt+Space, 2 Ctrl+Space, 3 Ctrl+Alt+Space
pub static HOTKEY: AtomicU8 = AtomicU8::new(1);
/// Currency conversion (downloads exchange rates once a day, only when used)
pub static CURRENCY: AtomicBool = AtomicBool::new(false);

pub const HOTKEYS: [&str; 4] = ["Off", "Alt+Space", "Ctrl+Space", "Ctrl+Alt+Space"];
/// the chosen shortcut is taken by another app
pub static HOTKEY_BUSY: AtomicBool = AtomicBool::new(false);
/// bumped whenever results can change without typing (apps indexed, files found, rates arrived)
pub static VERSION: AtomicU64 = AtomicU64::new(0);
fn bump() { VERSION.fetch_add(1, Ordering::SeqCst); util::wake(); }

/// (Re)register the command bar shortcut on the notch window (hotkey id 2).
pub fn register_hotkey(hwnd: windows::Win32::Foundation::HWND) {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    unsafe {
        let _ = UnregisterHotKey(hwnd, 2);
        let mods = match HOTKEY.load(Ordering::Relaxed) { 1 => MOD_ALT, 2 => MOD_CONTROL, 3 => MOD_CONTROL | MOD_ALT, _ => { HOTKEY_BUSY.store(false, Ordering::Relaxed); return } };
        let ok = RegisterHotKey(hwnd, 2, mods | MOD_NOREPEAT, VK_SPACE.0 as u32).is_ok();
        HOTKEY_BUSY.store(!ok, Ordering::Relaxed);
        if !ok { util::log(&format!("command: {} is taken by another app", HOTKEYS[HOTKEY.load(Ordering::Relaxed) as usize])); }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Run {
    /// app id under shell:AppsFolder
    App(String),
    File(String),
    /// text to copy (a calculation or conversion result)
    Copy(String),
    Url(String),
    Timer(u32),
    Focus,
    Settings(usize),
    Notes,
    PhoneClipboard,
    RingPhone,
    Lock,
    Tab(&'static str),
}

#[derive(Clone)]
pub struct Item {
    pub title: String,
    pub sub: String,
    /// Segoe Fluent glyph, when there is no icon
    pub glyph: char,
    pub icon: Option<Image>,
    pub run: Run,
}

// ------------------------------------------------------------------ apps

struct App { name: String, id: String, lower: String, initials: String }

static APPS: Mutex<Vec<App>> = Mutex::new(Vec::new());
static INDEXED: Mutex<Option<Instant>> = Mutex::new(None);
static ICONS: Mutex<Option<HashMap<String, Option<Image>>>> = Mutex::new(None);
static USES: Mutex<Option<HashMap<String, u32>>> = Mutex::new(None);

/// (Re)build the app list in the background if it's missing or older than 10 minutes.
pub fn refresh() {
    let stale = INDEXED.lock().unwrap().map(|t| t.elapsed() > Duration::from_secs(600)).unwrap_or(true);
    if !stale { return; }
    *INDEXED.lock().unwrap() = Some(Instant::now());
    std::thread::spawn(|| {
        util::init_mta();
        let apps = index_apps();
        util::log(&format!("command: {} apps indexed", apps.len()));
        *APPS.lock().unwrap() = apps;
        bump();
    });
}

fn index_apps() -> Vec<App> {
    let mut out = Vec::new();
    unsafe {
        let Ok(folder) = SHGetKnownFolderItem::<_, IShellItem>(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, windows::Win32::Foundation::HANDLE::default()) else { return out };
        let Ok(en) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else { return out };
        loop {
            let mut items = [None];
            let mut got = 0u32;
            if en.Next(&mut items, Some(&mut got)).is_err() || got == 0 { break; }
            let Some(item) = items[0].take() else { break };
            let name = display(&item, SIGDN_NORMALDISPLAY);
            let id = display(&item, SIGDN_PARENTRELATIVEPARSING);
            let (Some(name), Some(id)) = (name, id) else { continue };
            let l = name.to_lowercase();
            let idl = id.to_lowercase();
            // documentation, uninstallers and web links aren't apps
            if l.contains("uninstall") || l.starts_with("readme") || l.ends_with(" website") || l.ends_with(" help")
                || [".chm", ".txt", ".pdf", ".htm", ".html", ".url", ".ini", ".rtf"].iter().any(|e| idl.ends_with(e)) { continue; }
            if out.iter().any(|a: &App| a.lower == l) { continue; }
            out.push(App { initials: initials(&name), lower: l, name, id });
        }
    }
    out
}

fn display(item: &IShellItem, kind: SIGDN) -> Option<String> {
    unsafe {
        let p: PWSTR = item.GetDisplayName(kind).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        s.filter(|s| !s.is_empty())
    }
}

fn initials(name: &str) -> String {
    name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).filter_map(|w| w.chars().next()).collect::<String>().to_lowercase()
}

fn uses() -> HashMap<String, u32> {
    let mut g = USES.lock().unwrap();
    if g.is_none() {
        let m = std::fs::read_to_string(util::data_dir().join("launches.json")).ok()
            .and_then(|s| serde_json::from_str::<HashMap<String, u32>>(&s).ok()).unwrap_or_default();
        *g = Some(m);
    }
    g.clone().unwrap_or_default()
}

fn count_use(key: &str) {
    let mut m = uses();
    *m.entry(key.to_string()).or_insert(0) += 1;
    if m.len() > 400 { let min = m.values().copied().min().unwrap_or(0); m.retain(|_, v| *v > min); }
    let _ = std::fs::write(util::data_dir().join("launches.json"), serde_json::to_string(&m).unwrap_or_default());
    *USES.lock().unwrap() = Some(m);
}

/// How well `q` matches `name` (0 = not at all).
fn score(q: &str, lower: &str, ini: &str) -> u32 {
    if lower == q { return 120; }
    if lower.starts_with(q) { return 100; }
    if lower.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(q)) { return 85; }
    if q.len() >= 2 && ini.starts_with(q) { return 80; }
    if lower.contains(q) { return 60; }
    // letters in order, close together ("vscode" -> "Visual Studio Code")
    let qc: Vec<char> = q.chars().filter(|c| !c.is_whitespace()).collect();
    if qc.len() < 4 { return 0; }
    let lc: Vec<char> = lower.chars().collect();
    for start in 0..lc.len() {
        // must begin at the start of a word
        if lc[start] != qc[0] || (start > 0 && lc[start - 1].is_alphanumeric()) { continue; }
        let (mut j, mut i) = (1, start + 1);
        while i < lc.len() && j < qc.len() { if lc[i] == qc[j] { j += 1; } i += 1; }
        if j == qc.len() && i - start <= qc.len() * 2 + 2 { return 30; }
    }
    0
}

fn app_icon(id: &str) -> Option<Image> {
    let mut g = ICONS.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    if let Some(i) = m.get(id) { return i.clone(); }
    let i = imaging::app_icon(id, 32);
    m.insert(id.to_string(), i.clone());
    i
}

// ------------------------------------------------------------------ files

struct FileSearch { query: String, results: Vec<(String, String)>, done: bool }
static FILES: Mutex<FileSearch> = Mutex::new(FileSearch { query: String::new(), results: Vec::new(), done: true });
static FILE_GEN: AtomicU64 = AtomicU64::new(0);

/// Ask Windows Search for files and folders whose name matches (in the background).
fn search_files(q: &str) {
    {
        let mut f = FILES.lock().unwrap();
        if f.query == q { return; }
        f.query = q.to_string();
        f.results.clear();
        f.done = false;
    }
    let gen = FILE_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let q = q.to_string();
    std::thread::spawn(move || {
        // wait for typing to pause
        std::thread::sleep(Duration::from_millis(180));
        if FILE_GEN.load(Ordering::SeqCst) != gen { return; }
        util::init_mta();
        let found = windows_search(&q, 6, gen);
        if FILE_GEN.load(Ordering::SeqCst) != gen { return; }
        let mut f = FILES.lock().unwrap();
        if f.query == q { f.results = found; f.done = true; }
        drop(f);
        bump();
    });
}

fn windows_search(q: &str, max: usize, gen: u64) -> Vec<(String, String)> {
    let t0 = Instant::now();
    let home = std::env::var("USERPROFILE").unwrap_or_default().replace('\\', "/");
    // names only, so typing "notes" doesn't list every file that mentions notes; newest first
    let like: String = q.split_whitespace().map(|w| {
        let w: String = w.chars().filter(|c| !"'%_[]".contains(*c)).collect();
        format!(" AND System.FileName LIKE '%{w}%'")
    }).collect();
    let sql = format!("SELECT TOP {} System.ItemNameDisplay, System.ItemPathDisplay FROM SYSTEMINDEX WHERE SCOPE='file:{home}'{like} \
        AND NOT System.ItemPathDisplay LIKE '%\\AppData\\%' AND NOT System.ItemPathDisplay LIKE '%\\.%' AND NOT System.ItemPathDisplay LIKE '%WebView%' \
        AND NOT System.ItemPathDisplay LIKE '%Cache%' AND NOT System.FileExtension = '.lnk' AND NOT System.FileExtension = '.url' ORDER BY System.DateModified DESC", max * 2);
    let rows = match ado::query(&sql, 2) { Ok(r) => r, Err(e) => { util::log(&format!("command: file search failed ({e})")); return Vec::new() } };
    if FILE_GEN.load(Ordering::SeqCst) != gen { return Vec::new(); }
    let out: Vec<(String, String)> = rows.into_iter().filter(|r| r.len() == 2 && !r[1].is_empty()).map(|r| (r[0].clone(), r[1].clone())).take(max).collect();
    if std::env::var("WINOTCH_DEBUG").is_ok() { util::log(&format!("command: files for {q:?}: {} in {} ms", out.len(), t0.elapsed().as_millis())); }
    out
}

/// Windows Search speaks SQL through OLE DB; ADO (late bound, through IDispatch) is the short way there.
mod ado {
    use windows::core::{Interface, BSTR, GUID, HSTRING, PCWSTR, VARIANT};
    use windows::Win32::System::Com::*;
    use windows::Win32::System::Ole::DISPID_PROPERTYPUT;

    fn id(d: &IDispatch, name: &str) -> windows::core::Result<i32> {
        let h = HSTRING::from(name);
        let names = [PCWSTR(h.as_ptr())];
        let mut id = 0;
        unsafe { d.GetIDsOfNames(&GUID::zeroed(), names.as_ptr(), 1, 0, &mut id)?; }
        Ok(id)
    }

    fn call(d: &IDispatch, name: &str, flags: DISPATCH_FLAGS, args: &[VARIANT]) -> windows::core::Result<VARIANT> {
        let dispid = id(d, name)?;
        // arguments go in reverse order
        let mut rev: Vec<VARIANT> = args.iter().rev().cloned().collect();
        let mut put = DISPID_PROPERTYPUT;
        let params = DISPPARAMS {
            rgvarg: if rev.is_empty() { std::ptr::null_mut() } else { rev.as_mut_ptr() },
            cArgs: rev.len() as u32,
            rgdispidNamedArgs: if flags == DISPATCH_PROPERTYPUT { &mut put } else { std::ptr::null_mut() },
            cNamedArgs: if flags == DISPATCH_PROPERTYPUT { 1 } else { 0 },
        };
        let mut out = VARIANT::default();
        unsafe { d.Invoke(dispid, &GUID::zeroed(), 0, flags, &params, Some(&mut out), None, None)?; }
        Ok(out)
    }

    fn obj(v: &VARIANT) -> windows::core::Result<IDispatch> {
        // objects come back as VT_DISPATCH (9), which the VARIANT conversions don't cover
        unsafe {
            let raw = v.as_raw();
            let p = raw.Anonymous.Anonymous.Anonymous.punkVal;
            if (raw.Anonymous.Anonymous.vt == 9 || raw.Anonymous.Anonymous.vt == 13) && !p.is_null() {
                if let Some(u) = windows::core::IUnknown::from_raw_borrowed(&p) { return u.cast(); }
            }
        }
        Err(windows::core::Error::from_hresult(windows::core::HRESULT(0x80028CA0u32 as i32)))
    }

    fn text(v: &VARIANT) -> String {
        BSTR::try_from(v).map(|b| b.to_string()).unwrap_or_default()
    }

    /// Run `sql` and return the first `cols` columns of each row as text.
    pub fn query(sql: &str, cols: i32) -> windows::core::Result<Vec<Vec<String>>> {
        unsafe {
            let clsid = CLSIDFromProgID(windows::core::w!("ADODB.Connection"))?;
            let conn: IDispatch = CoCreateInstance(&clsid, None, CLSCTX_INPROC_SERVER)?;
            call(&conn, "Open", DISPATCH_METHOD, &[VARIANT::from("Provider=Search.CollatorDSO;Extended Properties='Application=Windows';")])?;
            let rs = obj(&call(&conn, "Execute", DISPATCH_METHOD, &[VARIANT::from(sql)])?)?;
            let mut rows = Vec::new();
            while !bool::try_from(&call(&rs, "EOF", DISPATCH_PROPERTYGET, &[])?).unwrap_or(true) {
                let fields = obj(&call(&rs, "Fields", DISPATCH_PROPERTYGET, &[])?)?;
                let mut row = Vec::new();
                for c in 0..cols {
                    let f = obj(&call(&fields, "Item", DISPATCH_PROPERTYGET | DISPATCH_METHOD, &[VARIANT::from(c)])?)?;
                    row.push(text(&call(&f, "Value", DISPATCH_PROPERTYGET, &[])?));
                }
                rows.push(row);
                call(&rs, "MoveNext", DISPATCH_METHOD, &[])?;
                if rows.len() > 50 { break; }
            }
            let _ = call(&rs, "Close", DISPATCH_METHOD, &[]);
            let _ = call(&conn, "Close", DISPATCH_METHOD, &[]);
            Ok(rows)
        }
    }
}

// ------------------------------------------------------------------ maths

/// Evaluate a calculation; None if `s` isn't one.
pub fn calc(s: &str) -> Option<f64> {
    let s = s.trim().trim_end_matches('=').trim().to_lowercase().replace('×', "*").replace('÷', "/").replace(',', "");
    // "15% of 2400"
    if let Some((p, of)) = s.split_once("% of ") {
        let num = |x: &str| x.trim().parse::<f64>().ok().or_else(|| calc(x));
        return Some(num(p)? / 100.0 * num(of)?);
    }
    if !s.chars().any(|c| c.is_ascii_digit()) && !s.contains("pi") { return None; }
    if !s.chars().any(|c| "+-*/^%(".contains(c)) && !s.contains("sqrt") { return None; }
    let toks = lex(&s)?;
    let mut p = Parser { t: toks, i: 0 };
    let v = p.expr()?;
    if p.i != p.t.len() || !v.is_finite() { return None; }
    Some(v)
}

#[derive(Clone, Debug, PartialEq)]
enum Tok { Num(f64), Op(char), Open, Close, Name(String) }

fn lex(s: &str) -> Option<Vec<Tok>> {
    let mut out = Vec::new();
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() { i += 1; continue; }
        if ch.is_ascii_digit() || ch == '.' {
            let st = i;
            while i < c.len() && (c[i].is_ascii_digit() || c[i] == '.') { i += 1; }
            // scientific notation 1e6
            if i + 1 < c.len() && c[i] == 'e' && (c[i + 1].is_ascii_digit() || c[i + 1] == '-') {
                i += 2;
                while i < c.len() && c[i].is_ascii_digit() { i += 1; }
            }
            out.push(Tok::Num(c[st..i].iter().collect::<String>().parse().ok()?));
            // k / m suffixes: 5k, 2m
            if i < c.len() && (c[i] == 'k' || c[i] == 'm') && (i + 1 >= c.len() || !c[i + 1].is_alphabetic()) {
                if let Some(Tok::Num(n)) = out.last_mut() { *n *= if c[i] == 'k' { 1e3 } else { 1e6 }; }
                i += 1;
            }
            continue;
        }
        if ch.is_alphabetic() {
            let st = i;
            while i < c.len() && c[i].is_alphabetic() { i += 1; }
            out.push(Tok::Name(c[st..i].iter().collect()));
            continue;
        }
        match ch {
            '+' | '-' | '*' | '/' | '^' | '%' => out.push(Tok::Op(ch)),
            '(' => out.push(Tok::Open),
            ')' => out.push(Tok::Close),
            _ => return None,
        }
        i += 1;
    }
    Some(out)
}

struct Parser { t: Vec<Tok>, i: usize }

impl Parser {
    fn peek(&self) -> Option<&Tok> { self.t.get(self.i) }
    fn expr(&mut self) -> Option<f64> {
        let mut v = self.term()?;
        while let Some(Tok::Op(o @ ('+' | '-'))) = self.peek().cloned() {
            self.i += 1;
            let r = self.term()?;
            // "200 + 15%" means 200 plus 15% of 200
            let pct = matches!(self.t.get(self.i.wrapping_sub(1)), Some(Tok::Op('%')));
            let r = if pct { v * r } else { r };
            v = if o == '+' { v + r } else { v - r };
        }
        Some(v)
    }
    fn term(&mut self) -> Option<f64> {
        let mut v = self.power()?;
        loop {
            match self.peek().cloned() {
                Some(Tok::Op(o @ ('*' | '/'))) => { self.i += 1; let r = self.power()?; v = if o == '*' { v * r } else { v / r }; }
                // implicit multiplication: 2(3+4), 2pi
                Some(Tok::Open) | Some(Tok::Name(_)) => { let r = self.power()?; v *= r; }
                _ => return Some(v),
            }
        }
    }
    fn power(&mut self) -> Option<f64> {
        let b = self.unary()?;
        if let Some(Tok::Op('^')) = self.peek() { self.i += 1; let e = self.power()?; return Some(b.powf(e)); }
        Some(b)
    }
    fn unary(&mut self) -> Option<f64> {
        match self.peek().cloned() {
            Some(Tok::Op('-')) => { self.i += 1; Some(-self.unary()?) }
            Some(Tok::Op('+')) => { self.i += 1; self.unary() }
            _ => self.postfix(),
        }
    }
    fn postfix(&mut self) -> Option<f64> {
        let mut v = self.atom()?;
        while let Some(Tok::Op('%')) = self.peek() { self.i += 1; v /= 100.0; }
        Some(v)
    }
    fn atom(&mut self) -> Option<f64> {
        match self.peek().cloned()? {
            Tok::Num(n) => { self.i += 1; Some(n) }
            Tok::Open => {
                self.i += 1;
                let v = self.expr()?;
                if self.peek() == Some(&Tok::Close) { self.i += 1; }
                Some(v)
            }
            Tok::Name(n) => {
                self.i += 1;
                match n.as_str() {
                    "pi" => Some(std::f64::consts::PI),
                    "e" => Some(std::f64::consts::E),
                    f => {
                        let x = self.power()?;
                        Some(match f {
                            "sqrt" => x.sqrt(), "abs" => x.abs(), "round" => x.round(), "floor" => x.floor(), "ceil" => x.ceil(),
                            "ln" => x.ln(), "log" => x.log10(),
                            "sin" => x.to_radians().sin(), "cos" => x.to_radians().cos(), "tan" => x.to_radians().tan(),
                            _ => return None,
                        })
                    }
                }
            }
            _ => None,
        }
    }
}

/// Readable number: up to 10 significant digits, thousands separators, no trailing zeros.
pub fn fmt_num(v: f64) -> String {
    if v != 0.0 && (v.abs() >= 1e15 || v.abs() < 1e-6) { return format!("{v:e}"); }
    let decimals = if v.abs() >= 1.0 { (10 - (v.abs().log10().floor() as i32 + 1)).clamp(0, 8) } else { 8 } as usize;
    let s = format!("{:.*}", decimals, v);
    let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s };
    let (int, frac) = s.split_once('.').map(|(a, b)| (a.to_string(), Some(b.to_string()))).unwrap_or((s.clone(), None));
    let neg = int.starts_with('-');
    let digits: Vec<char> = int.trim_start_matches('-').chars().collect();
    let mut grouped = String::new();
    for (i, d) in digits.iter().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 { grouped.push(','); }
        grouped.push(*d);
    }
    format!("{}{}{}", if neg { "-" } else { "" }, grouped, frac.map(|f| format!(".{f}")).unwrap_or_default())
}

// ------------------------------------------------------------------ units

/// (names, category, factor to the category's base unit)
const UNITS: &[(&[&str], &str, f64)] = &[
    (&["mm", "millimeter", "millimeters", "millimetre", "millimetres"], "length", 0.001),
    (&["cm", "centimeter", "centimeters", "centimetre", "centimetres"], "length", 0.01),
    (&["m", "meter", "meters", "metre", "metres"], "length", 1.0),
    (&["km", "kilometer", "kilometers", "kilometre", "kilometres"], "length", 1000.0),
    (&["in", "inch", "inches", "\""], "length", 0.0254),
    (&["ft", "foot", "feet", "'"], "length", 0.3048),
    (&["yd", "yard", "yards"], "length", 0.9144),
    (&["mi", "mile", "miles"], "length", 1609.344),
    (&["nmi", "nautical mile", "nautical miles"], "length", 1852.0),
    (&["mg", "milligram", "milligrams"], "mass", 1e-6),
    (&["g", "gram", "grams"], "mass", 0.001),
    (&["kg", "kilo", "kilos", "kilogram", "kilograms"], "mass", 1.0),
    (&["t", "tonne", "tonnes", "ton", "tons"], "mass", 1000.0),
    (&["oz", "ounce", "ounces"], "mass", 0.028349523125),
    (&["lb", "lbs", "pound", "pounds"], "mass", 0.45359237),
    (&["st", "stone", "stones"], "mass", 6.35029318),
    (&["ml", "milliliter", "milliliters", "millilitre", "millilitres"], "volume", 0.001),
    (&["l", "liter", "liters", "litre", "litres"], "volume", 1.0),
    (&["cup", "cups"], "volume", 0.2365882365),
    (&["floz", "fl oz", "fluid ounce", "fluid ounces"], "volume", 0.0295735295625),
    (&["pt", "pint", "pints"], "volume", 0.473176473),
    (&["gal", "gallon", "gallons"], "volume", 3.785411784),
    (&["tsp", "teaspoon", "teaspoons"], "volume", 0.00492892159375),
    (&["tbsp", "tablespoon", "tablespoons"], "volume", 0.01478676478125),
    (&["kmh", "km/h", "kph"], "speed", 1.0 / 3.6),
    (&["mph"], "speed", 0.44704),
    (&["m/s", "mps"], "speed", 1.0),
    (&["knot", "knots", "kn"], "speed", 0.514444),
    (&["b", "byte", "bytes"], "data", 1.0),
    (&["kb", "kilobyte", "kilobytes"], "data", 1e3),
    (&["mb", "megabyte", "megabytes"], "data", 1e6),
    (&["gb", "gigabyte", "gigabytes"], "data", 1e9),
    (&["tb", "terabyte", "terabytes"], "data", 1e12),
    (&["kib"], "data", 1024.0),
    (&["mib"], "data", 1048576.0),
    (&["gib"], "data", 1073741824.0),
    (&["tib"], "data", 1099511627776.0),
    (&["sqm", "m2", "m²", "square meter", "square meters", "square metre", "square metres"], "area", 1.0),
    (&["sqft", "ft2", "ft²", "square foot", "square feet"], "area", 0.09290304),
    (&["acre", "acres"], "area", 4046.8564224),
    (&["ha", "hectare", "hectares"], "area", 10000.0),
    (&["sqkm", "km2", "km²", "square kilometer", "square kilometers"], "area", 1e6),
    (&["ms", "millisecond", "milliseconds"], "time", 0.001),
    (&["s", "sec", "secs", "second", "seconds"], "time", 1.0),
    (&["min", "mins", "minute", "minutes"], "time", 60.0),
    (&["h", "hr", "hrs", "hour", "hours"], "time", 3600.0),
    (&["day", "days"], "time", 86400.0),
    (&["week", "weeks"], "time", 604800.0),
    (&["year", "years"], "time", 31557600.0),
    (&["c", "°c", "celsius"], "temp", 0.0),
    (&["f", "°f", "fahrenheit"], "temp", 1.0),
    (&["k", "kelvin"], "temp", 2.0),
];

fn unit(name: &str) -> Option<(&'static str, f64, &'static str)> {
    let n = name.trim().to_lowercase();
    UNITS.iter().find(|(names, _, _)| names.contains(&n.as_str())).map(|(names, cat, f)| (*cat, *f, names[0]))
}

/// "5 km in mi", "100 usd to inr", "72f in c"
fn split_conversion(s: &str) -> Option<(f64, String, String)> {
    let s = s.trim().to_lowercase();
    let (left, to) = s.split_once(" in ").or_else(|| s.split_once(" to ")).or_else(|| s.split_once(" as "))?;
    let left = left.trim();
    let num_end = left.char_indices().find(|(_, c)| !(c.is_ascii_digit() || *c == '.' || *c == ',' || *c == '-')).map(|(i, _)| i).unwrap_or(left.len());
    if num_end == 0 { return None; }
    let n: f64 = left[..num_end].replace(',', "").parse().ok()?;
    let from = left[num_end..].trim().to_string();
    if from.is_empty() || to.trim().is_empty() { return None; }
    Some((n, from, to.trim().to_string()))
}

fn convert(s: &str) -> Option<Item> {
    let (n, from, to) = split_conversion(s)?;
    if let (Some((c1, f1, u1)), Some((c2, f2, u2))) = (unit(&from), unit(&to)) {
        if c1 != c2 { return None; }
        let v = if c1 == "temp" {
            let c = match f1 as u8 { 0 => n, 1 => (n - 32.0) * 5.0 / 9.0, _ => n - 273.15 };
            match f2 as u8 { 0 => c, 1 => c * 9.0 / 5.0 + 32.0, _ => c + 273.15 }
        } else { n * f1 / f2 };
        let label = |u: &str| match u { "c" => "°C".to_string(), "f" => "°F".to_string(), "k" => "K".to_string(), u => u.to_string() };
        // six significant digits is plenty for a conversion
        let v = if v == 0.0 { 0.0 } else { let m = 10f64.powi(5 - v.abs().log10().floor() as i32); (v * m).round() / m };
        let out = format!("{} {}", fmt_num(v), label(u2));
        return Some(Item { title: out.clone(), sub: format!("{} {} \u{2192} {} \u{00B7} Enter to copy", fmt_num(n), label(u1), label(u2)), glyph: '\u{E8EF}', icon: None, run: Run::Copy(fmt_num(v).replace(',', "")) });
    }
    // currencies: three-letter codes
    let (a, b) = (from.to_uppercase(), to.to_uppercase());
    let is_code = |s: &str| s.len() == 3 && s.chars().all(|c| c.is_ascii_alphabetic());
    if !is_code(&a) || !is_code(&b) { return None; }
    if !CURRENCY.load(Ordering::Relaxed) {
        return Some(Item { title: format!("Convert {a} to {b}"), sub: "Currency conversion is off. Enter to turn it on in Settings".into(), glyph: '\u{E8C7}', icon: None, run: Run::Settings(crate::prefs::section_index("extras")) });
    }
    match rates() {
        Some((r, date)) => {
            let (ra, rb) = (r.get(&a)?, r.get(&b)?);
            let v = n / ra * rb;
            Some(Item { title: format!("{} {b}", fmt_num((v * 100.0).round() / 100.0)), sub: format!("{} {a} \u{00B7} rates of {date} \u{00B7} Enter to copy", fmt_num(n)), glyph: '\u{E8C7}', icon: None, run: Run::Copy(format!("{:.2}", v)) })
        }
        None => Some(Item { title: format!("Converting {a} to {b}\u{2026}"), sub: "Getting today's exchange rates".into(), glyph: '\u{E8C7}', icon: None, run: Run::Copy(String::new()) }),
    }
}

static RATES: Mutex<Option<(HashMap<String, f64>, String, Instant)>> = Mutex::new(None);
static RATES_BUSY: AtomicBool = AtomicBool::new(false);

/// Exchange rates against EUR (European Central Bank, via frankfurter.dev), refreshed daily.
fn rates() -> Option<(HashMap<String, f64>, String)> {
    let cur = RATES.lock().unwrap().clone();
    let fresh = cur.as_ref().map(|(_, _, t)| t.elapsed() < Duration::from_secs(6 * 3600)).unwrap_or(false);
    if !fresh && !RATES_BUSY.swap(true, Ordering::SeqCst) {
        std::thread::spawn(|| {
            let path = util::data_dir().join("rates.json");
            // the cached copy is good for a day
            let cached = std::fs::metadata(&path).ok().and_then(|m| m.modified().ok()).map(|t| t.elapsed().map(|e| e < Duration::from_secs(86400)).unwrap_or(false)).unwrap_or(false);
            let body = if cached { std::fs::read_to_string(&path).ok() } else { None }
                .or_else(|| util::http_get("https://api.frankfurter.dev/v1/latest?base=EUR").inspect(|b| { let _ = std::fs::write(&path, b); }))
                .or_else(|| std::fs::read_to_string(&path).ok());
            if let Some(v) = body.and_then(|b| serde_json::from_str::<serde_json::Value>(&b).ok()) {
                let mut m: HashMap<String, f64> = v.get("rates").and_then(|r| r.as_object()).map(|o| o.iter().filter_map(|(k, v)| v.as_f64().map(|f| (k.clone(), f))).collect()).unwrap_or_default();
                m.insert("EUR".into(), 1.0);
                let date = v.get("date").and_then(|d| d.as_str()).unwrap_or("").to_string();
                *RATES.lock().unwrap() = Some((m, date, Instant::now()));
            } else {
                util::log("command: exchange rates unavailable");
            }
            RATES_BUSY.store(false, Ordering::SeqCst);
            bump();
        });
    }
    cur.map(|(m, d, _)| (m, d))
}

// ------------------------------------------------------------------ actions

fn actions(q: &str) -> Vec<Item> {
    let q = q.trim().to_lowercase();
    let mut out = Vec::new();
    let item = |t: &str, s: &str, g: char, r: Run| Item { title: t.into(), sub: s.into(), glyph: g, icon: None, run: r };
    // "timer 10", "timer 25m", "10 min timer"
    let digits: String = q.chars().filter(|c| c.is_ascii_digit()).collect();
    if (q.starts_with("timer") || q.ends_with("timer") || q.starts_with("tim")) && !digits.is_empty() {
        if let Ok(m) = digits.parse::<u32>() { if (1..=600).contains(&m) {
            out.push(item(&format!("Start a {m} minute timer"), "Winotch timer", '\u{E916}', Run::Timer(m)));
        } }
    }
    let list: [(&[&str], &str, &str, char, Run); 9] = [
        (&["focus", "pomodoro", "do not disturb", "dnd"], "Focus mode", "Hold banners and start a 25 minute focus session", '\u{E708}', Run::Focus),
        (&["settings", "preferences", "options", "winotch settings"], "Winotch settings", "Open the Settings window", '\u{E713}', Run::Settings(0)),
        (&["notes", "meeting notes", "take notes", "record meeting"], "Meeting notes", "Start or stop taking notes for a call", '\u{E70B}', Run::Notes),
        (&["send clipboard", "clipboard to phone", "copy to phone"], "Send clipboard to phone", "Sends what you last copied", '\u{E8EA}', Run::PhoneClipboard),
        (&["ring phone", "find phone", "find my phone"], "Ring phone", "Makes your paired phone ring", '\u{E717}', Run::RingPhone),
        (&["lock", "lock pc", "lock screen"], "Lock this PC", "Same as Win+L", '\u{E72E}', Run::Lock),
        (&["mirror", "webcam", "camera"], "Webcam mirror", "Check how you look before a call", '\u{E714}', Run::Tab("mirror")),
        (&["shelf", "file shelf"], "File shelf", "Open the shelf", '\u{E7B8}', Run::Tab("shelf")),
        (&["clipboard", "clipboard history"], "Clipboard history", "Your recent copies", '\u{E77F}', Run::Tab("clipboard")),
    ];
    if q.len() >= 2 {
        for (keys, t, s, g, r) in list {
            if keys.iter().any(|k| k.starts_with(q.as_str()) || (q.len() >= 4 && k.contains(q.as_str()))) { out.push(item(t, s, g, r)); }
        }
    }
    out
}

// ------------------------------------------------------------------ query

/// Results for what's typed: calculation or conversion first, then apps, actions, files, web.
pub fn query(text: &str) -> Vec<Item> {
    let q = text.trim();
    let mut out = Vec::new();
    if q.is_empty() {
        // most-used apps
        let u = uses();
        let apps = APPS.lock().unwrap();
        let mut top: Vec<(&App, u32)> = apps.iter().filter_map(|a| u.get(&format!("app:{}", a.id)).map(|n| (a, *n))).collect();
        top.sort_by(|a, b| b.1.cmp(&a.1));
        for (a, _) in top.into_iter().take(5) {
            out.push(Item { title: a.name.clone(), sub: "Application".into(), glyph: '\u{E71D}', icon: app_icon(&a.id), run: Run::App(a.id.clone()) });
        }
        return out;
    }
    if let Some(v) = calc(q) {
        out.push(Item { title: format!("= {}", fmt_num(v)), sub: format!("{q} \u{00B7} Enter to copy"), glyph: '\u{E8EF}', icon: None, run: Run::Copy(fmt_num(v).replace(',', "")) });
    } else if let Some(c) = convert(q) {
        out.push(c);
    }
    let lq = q.to_lowercase();
    let u = uses();
    {
        let apps = APPS.lock().unwrap();
        let mut hits: Vec<(&App, u32)> = apps.iter().filter_map(|a| {
            let s = score(&lq, &a.lower, &a.initials);
            if s == 0 { return None; }
            let n = u.get(&format!("app:{}", a.id)).copied().unwrap_or(0);
            Some((a, s + (n * 4).min(40)))
        }).collect();
        hits.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.name.len().cmp(&b.0.name.len())));
        for (a, _) in hits.into_iter().take(5) {
            out.push(Item { title: a.name.clone(), sub: "Application".into(), glyph: '\u{E71D}', icon: app_icon(&a.id), run: Run::App(a.id.clone()) });
        }
    }
    out.extend(actions(q));
    if q.chars().count() >= 3 && calc(q).is_none() {
        search_files(q);
        let f = FILES.lock().unwrap();
        if f.query == q {
            for (name, path) in f.results.iter().take(4) {
                let dir = std::path::Path::new(path).parent().map(|p| p.display().to_string()).unwrap_or_default();
                let home = std::env::var("USERPROFILE").unwrap_or_default();
                let dir = if !home.is_empty() && dir.starts_with(&home) { format!("~{}", &dir[home.len()..]) } else { dir };
                out.push(Item { title: name.clone(), sub: dir, glyph: '\u{E8A5}', icon: imaging::file_icon(path, 32), run: Run::File(path.clone()) });
            }
        }
    }
    // the notch has room for six rows
    out.truncate(5);
    out.push(Item { title: format!("Search the web for \u{201C}{}\u{201D}", util::truncate(q, 40)), sub: "Opens your browser".into(), glyph: '\u{E721}', icon: None, run: Run::Url(format!("https://www.google.com/search?q={}", util::url_encode(q))) });
    out
}

/// Are file results for this text still on their way?
pub fn searching(text: &str) -> bool {
    let f = FILES.lock().unwrap();
    f.query == text.trim() && !f.done
}

pub fn run(r: &Run) {
    match r {
        Run::App(id) => { count_use(&format!("app:{id}")); util::open(&format!("shell:AppsFolder\\{id}")); }
        Run::File(p) => util::open(p),
        Run::Copy(s) => { if !s.is_empty() { crate::clipboard::set_text(s); } }
        Run::Url(u) => util::open(u),
        Run::Timer(m) => crate::timer::start(crate::state::Phase::Timer, *m),
        Run::Focus => crate::timer::toggle_focus(),
        Run::Settings(s) => crate::prefs::open_at(*s),
        Run::Notes => { if crate::state::with(|st| st.recording.is_some()) { crate::meeting::stop(); } else { crate::meeting::start(crate::state::with(|st| st.meeting.clone())); } }
        Run::PhoneClipboard => crate::phone::send_clipboard(),
        Run::RingPhone => crate::phone::ring(),
        Run::Lock => unsafe { let _ = windows::Win32::System::Shutdown::LockWorkStation(); },
        Run::Tab(_) => {}
    }
}

/// Test hook: `winotch.exe query <text>` prints what the bar would show.
pub fn debug_query(text: &str) {
    util::init_mta();
    if std::env::var("WINOTCH_CURRENCY").is_ok() { CURRENCY.store(true, Ordering::Relaxed); }
    *APPS.lock().unwrap() = index_apps();
    let mut log = format!("{} apps\n", APPS.lock().unwrap().len());
    let mut items = query(text);
    for _ in 0..30 {
        if !searching(text) && !RATES_BUSY.load(Ordering::SeqCst) { break; }
        std::thread::sleep(Duration::from_millis(100));
        items = query(text);
    }
    for i in items { log += &format!("{:?} | {} | {} | icon={}\n", i.run, i.title, i.sub, i.icon.is_some()); }
    let _ = std::fs::write(util::data_dir().join("query.txt"), log);
}
