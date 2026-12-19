//! The Settings window: every option in one place, drawn like the notch.

use std::sync::atomic::Ordering;
use std::time::Duration;

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_BACK, VK_CONTROL, VK_DELETE, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::gfx::{Align, Font, Gfx, C};
use crate::theme::{self, Theme};
use crate::{agents, ai, battery, clipboard, ics, kdc, meeting, phone, screenshots, settings, state, tray, util, weather, whisper};

const W: f32 = 820.0;
const H: f32 = 560.0;
/// room around the window for its shadow
const M: f32 = 24.0;
const SIDE: f32 = 200.0;
const TITLE: f32 = 52.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Section { General, Appearance, Alerts, Calendar, Meetings, Extras, Phone, Claude, About }
const SECTIONS: [(Section, &str, char); 9] = [
    (Section::General, "General", '\u{E713}'), (Section::Appearance, "Appearance", '\u{E790}'), (Section::Alerts, "Alerts & battery", '\u{EA8F}'),
    (Section::Calendar, "Calendar", '\u{E787}'), (Section::Meetings, "Meetings", '\u{E8AA}'), (Section::Extras, "Extras", '\u{E9CA}'),
    (Section::Phone, "Phone", '\u{E8EA}'), (Section::Claude, "Claude Code", '\u{2733}'), (Section::About, "About", '\u{E946}'),
];

/// The text boxes in Settings.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fid { Calendar, City, Key, Model }

#[derive(Clone, PartialEq, Debug)]
enum Act {
    Section(Section), Close,
    Startup, Osd, Fullscreen, Monitor(u8),
    Theme(Theme), Accent(usize),
    Battery, BatteryLow(u8), BatteryFull, NotifSettings,
    Field(Fid), CalAdd, CalRemove(usize), CalRefresh,
    Meeting, Speech(u8), NotesBy(Option<ai::Provider>), SaveField, ClearKey, OpenNotes,
    Weather, City, Units(bool), Rain, Shots, ShotsKeep(u8), CmdKey(u8), Currency,
    PhoneLink, PhoneClip, PhoneCalls, PhoneUnpair(String),
    ClaudeConnect, ClaudeReply,
    Updates, Download, Repo, DataFolder, Uninstall,
}

struct Hit { x: f32, y: f32, w: f32, h: f32, a: Act }

struct Prefs {
    hwnd: HWND,
    gfx: Gfx,
    scale: f32,
    section: Section,
    hits: Vec<Hit>,
    mouse: (f32, f32),
    pressed: Option<Act>,
    field: Vec<char>,
    caret: usize,
    focused: bool,
    fid: Fid,
    note: Option<(String, bool)>,
    update: Option<Result<Option<String>, String>>,
}

static mut PREFS: Option<Box<Prefs>> = None;
#[allow(static_mut_refs)]
fn me() -> Option<&'static mut Prefs> { unsafe { PREFS.as_deref_mut() } }

const REPO: &str = "https://github.com/lucif3r-d3vil/winotch";
const WM_UPDATE: u32 = WM_APP + 41;

// ------------------------------------------------------------------ palette (follows Windows' app mode)

fn dark() -> bool { theme::SYSTEM_DARK.load(Ordering::Relaxed) }
fn bg() -> C { if dark() { C::rgb(28, 28, 30) } else { C::rgb(242, 242, 247) } }
fn side_bg() -> C { if dark() { C::rgb(22, 22, 24) } else { C::rgb(232, 232, 237) } }
fn card() -> C { if dark() { C::rgb(44, 44, 46) } else { C(1.0, 1.0, 1.0, 1.0) } }
fn line() -> C { if dark() { C(1.0, 1.0, 1.0, 0.08) } else { C(0.0, 0.0, 0.0, 0.08) } }
fn ink() -> C { if dark() { C(1.0, 1.0, 1.0, 0.95) } else { C::rgb(29, 29, 31) } }
fn grey() -> C { if dark() { C::rgb(152, 152, 159) } else { C::rgb(108, 108, 114) } }
fn chip() -> C { if dark() { C(1.0, 1.0, 1.0, 0.08) } else { C(0.0, 0.0, 0.0, 0.06) } }
const RED: C = C::rgb(255, 69, 58);
const GREEN: C = C::rgb(48, 209, 88);

/// Section index for `winotch.exe settings <name>`.
pub fn section_index(name: &str) -> usize {
    SECTIONS.iter().position(|(_, l, _)| l.to_lowercase().starts_with(&name.to_lowercase())).map(|i| i + 1).unwrap_or(0)
}

/// Open the window at a section (1-based, 0 = keep), or bring it forward if it is already open.
pub fn open_at(section: usize) {
    open();
    if let (Some(p), Some((s, _, _))) = (me(), section.checked_sub(1).and_then(|i| SECTIONS.get(i))) { p.section = *s; p.render(); }
}

/// Open the window, or bring it forward if it is already open.
pub fn open() {
    if let Some(p) = me() { unsafe { let _ = ShowWindow(p.hwnd, SW_SHOWNORMAL); let _ = SetForegroundWindow(p.hwnd); } return; }
    unsafe {
        let inst = GetModuleHandleW(None).unwrap_or_default();
        let class = w!("WinotchSettings");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: tray::app_icon(32),
            hIconSm: tray::app_icon(16),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let Ok(hwnd) = CreateWindowExW(WS_EX_LAYERED | WS_EX_APPWINDOW, class, w!("Winotch Settings"), WS_POPUP | WS_MINIMIZEBOX | WS_SYSMENU, 0, 0, 10, 10, None, None, inst, None) else { return };
        let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
        let Ok(gfx) = Gfx::new((W + 2.0 * M) as i32, (H + 2.0 * M) as i32, scale) else { let _ = DestroyWindow(hwnd); return };
        // centre on the main display
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let _ = SetWindowPos(hwnd, None, (sw - gfx.pw) / 2, (sh - gfx.ph) / 2, gfx.pw, gfx.ph, SWP_NOZORDER | SWP_NOACTIVATE);
        PREFS = Some(Box::new(Prefs { hwnd, gfx, scale, section: Section::General, hits: Vec::new(), mouse: (-1.0, -1.0), pressed: None, field: Vec::new(), caret: 0, focused: false, fid: Fid::Calendar, note: None, update: None }));
        SetTimer(hwnd, 1, 1000, None);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        if let Some(p) = me() { p.render(); }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let xy = |lp: LPARAM| {
        let s = me().map(|p| p.scale).unwrap_or(1.0);
        ((lp.0 & 0xFFFF) as i16 as f32 / s - M, ((lp.0 >> 16) & 0xFFFF) as i16 as f32 / s - M)
    };
    match msg {
        WM_NCHITTEST => {
            if let Some(p) = me() {
                let mut pt = POINT { x: (lp.0 & 0xFFFF) as i16 as i32, y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32 };
                let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
                let (x, y) = (pt.x as f32 / p.scale - M, pt.y as f32 / p.scale - M);
                if x >= 0.0 && x <= W && y >= 0.0 && y < TITLE && p.hit(x, y).is_none() { return LRESULT(HTCAPTION as isize); }
            }
        }
        WM_MOUSEMOVE => {
            if let Some(p) = me() {
                p.mouse = xy(lp);
                let mut tme = windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT { cbSize: 16, dwFlags: windows::Win32::UI::Input::KeyboardAndMouse::TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::TrackMouseEvent(&mut tme);
                p.render();
            }
            return LRESULT(0);
        }
        0x02A3 /* WM_MOUSELEAVE */ => { if let Some(p) = me() { p.mouse = (-1.0, -1.0); p.render(); } }
        WM_LBUTTONDOWN => {
            if let Some(p) = me() {
                p.mouse = xy(lp);
                p.pressed = p.hit(p.mouse.0, p.mouse.1).map(|h| h.a.clone());
                if !matches!(p.pressed, Some(Act::Field(_))) && p.focused { p.focused = false; }
                SetCapture(hwnd);
                p.render();
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            if let Some(p) = me() {
                p.mouse = xy(lp);
                let hit = p.hit(p.mouse.0, p.mouse.1).map(|h| h.a.clone());
                if let Some(a) = p.pressed.take() { if hit.as_ref() == Some(&a) { p.act(a); } }
                if let Some(p) = me() { p.render(); }
            }
            return LRESULT(0);
        }
        WM_CHAR => { if let Some(p) = me() { if p.focused { p.on_char(wp.0 as u16); p.render(); } } return LRESULT(0); }
        WM_KEYDOWN => {
            if let Some(p) = me() {
                if wp.0 as u16 == VK_ESCAPE.0 && !p.focused { let _ = DestroyWindow(hwnd); return LRESULT(0); }
                if p.focused && p.on_key(wp.0 as u16) { p.render(); return LRESULT(0); }
            }
        }
        WM_TIMER | WM_ACTIVATE | WM_SETTINGCHANGE => { if let Some(p) = me() { p.render(); } }
        WM_UPDATE => { if let Some(p) = me() { p.render(); } }
        WM_DPICHANGED => {
            if let Some(p) = me() {
                p.scale = ((wp.0 & 0xFFFF) as f32 / 96.0).max(1.0);
                let _ = p.gfx.resize((W + 2.0 * M) as i32, (H + 2.0 * M) as i32, p.scale);
                p.render();
            }
        }
        WM_CLOSE => { let _ = DestroyWindow(hwnd); return LRESULT(0); }
        WM_DESTROY => { let _ = KillTimer(hwnd, 1); PREFS = None; }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

impl Prefs {
    fn hit(&self, x: f32, y: f32) -> Option<&Hit> { self.hits.iter().rev().find(|h| x >= h.x && x <= h.x + h.w && y >= h.y && y <= h.y + h.h) }
    fn hot(&self, x: f32, y: f32, w: f32, h: f32) -> bool { self.mouse.0 >= x && self.mouse.0 <= x + w && self.mouse.1 >= y && self.mouse.1 <= y + h }
    /// Register a clickable box; returns 1.0 hovered, 0.6 pressed, 0.0 idle.
    fn button(&mut self, a: Act, x: f32, y: f32, w: f32, h: f32) -> f32 {
        let hot = self.hot(x, y, w, h);
        let k = if hot && self.pressed.as_ref() == Some(&a) { 0.6 } else if hot { 1.0 } else { 0.0 };
        self.hits.push(Hit { x, y, w, h, a });
        k
    }

    // ------------------------------------------------------------------ actions

    fn act(&mut self, a: Act) {
        self.note = None;
        match a {
            Act::Section(s) => { self.section = s; self.focused = false; }
            Act::Close => unsafe { let _ = DestroyWindow(self.hwnd); },
            Act::Startup => tray::toggle_startup(),
            Act::Osd => flip(&settings::REPLACE_VOLUME_OSD),
            Act::Fullscreen => flip(&settings::HIDE_FULLSCREEN),
            Act::Monitor(i) => { settings::MONITOR.store(i, Ordering::Relaxed); settings::save(); util::post_main(WM_DISPLAYCHANGE); }
            Act::Theme(t) => { theme::set_theme(t); settings::save(); util::wake(); }
            Act::Accent(i) => { theme::set_accent(i); settings::save(); util::wake(); }
            Act::Battery => flip(&battery::ENABLED),
            Act::BatteryFull => flip(&battery::FULL),
            Act::BatteryLow(v) => { battery::LOW.store(v, Ordering::Relaxed); settings::save(); }
            Act::NotifSettings => util::open("ms-settings:notifications"),
            Act::Field(f) => {
                if !self.focused || self.fid != f {
                    let init = match f {
                        Fid::Calendar | Fid::Key => String::new(),
                        Fid::City => weather::PLACE.lock().unwrap().clone().map(|p| p.0.split(',').next().unwrap_or("").to_string()).unwrap_or_default(),
                        Fid::Model => notes_provider().map(ai::model).unwrap_or_default(),
                    };
                    self.field = init.chars().collect();
                    self.caret = self.field.len();
                }
                self.fid = f;
                self.focused = true;
                unsafe { let _ = SetFocus(self.hwnd); }
            }
            Act::SaveField => self.commit(),
            Act::Meeting => flip(&meeting::ENABLED),
            Act::Speech(m) => { whisper::MODEL.store(m, Ordering::Relaxed); settings::save(); }
            Act::NotesBy(p) => { ai::CONFIG.lock().unwrap().provider = p; settings::save(); self.focused = false; }
            Act::ClearKey => { if let Some(p) = notes_provider() { ai::set_key(p, ""); settings::save(); self.note = Some(("Key removed".into(), true)); } }
            Act::OpenNotes => { let d = meeting::notes_dir(); let _ = std::fs::create_dir_all(&d); util::open(&d.display().to_string()); }
            Act::Weather => { flip(&weather::ENABLED); weather::changed(); }
            Act::City => self.commit(),
            Act::Units(f) => { weather::FAHRENHEIT.store(f, Ordering::Relaxed); settings::save(); weather::changed(); }
            Act::Rain => flip(&weather::RAIN_ALERTS),
            Act::Shots => flip(&screenshots::ENABLED),
            Act::CmdKey(k) => { crate::command::HOTKEY.store(k, Ordering::Relaxed); settings::save(); util::post_main(util::WM_HOTKEYS); }
            Act::Currency => flip(&crate::command::CURRENCY),
            Act::ShotsKeep(n) => { screenshots::KEEP.store(n, Ordering::Relaxed); settings::save(); }
            Act::CalAdd => { self.fid = Fid::Calendar; self.add_calendar(); }
            Act::CalRemove(i) => {
                let gone = { let mut l = ics::LINKS.lock().unwrap(); (i < l.len()).then(|| l.remove(i)) };
                if let Some(u) = gone { ics::forget(&u); }
                settings::save();
            }
            Act::CalRefresh => { let l: Vec<String> = ics::LINKS.lock().unwrap().clone(); for u in &l { ics::forget(u); } self.refresh_calendars(); }
            Act::PhoneLink => {
                let on = !settings::PHONE_LINK.load(Ordering::Relaxed);
                settings::PHONE_LINK.store(on, Ordering::Relaxed);
                settings::save();
                if on { phone::spawn(); } else { self.note = Some(("The phone link closes the next time Winotch starts".into(), false)); }
            }
            Act::PhoneClip => flip(&phone::CLIP_SYNC),
            Act::PhoneCalls => flip(&phone::CALLS_TEXTS),
            Act::PhoneUnpair(id) => kdc::unpair(&id),
            Act::ClaudeConnect => tray::connect_claude(self.hwnd),
            Act::ClaudeReply => { if agents::hooks_installed() { flip(&settings::CLAUDE_REPLY); } }
            Act::Updates => self.check_updates(),
            Act::Download => util::open(&format!("{REPO}/releases/latest")),
            Act::Repo => util::open(REPO),
            Act::DataFolder => util::open(&util::data_dir().display().to_string()),
            Act::Uninstall => {
                if tray::uninstall(self.hwnd) { util::post_main(WM_CLOSE); unsafe { let _ = DestroyWindow(self.hwnd); } }
            }
        }
    }

    /// Enter in a text box, or its Save button.
    fn commit(&mut self) {
        let text: String = self.field.iter().collect();
        match self.fid {
            Fid::Calendar => self.add_calendar(),
            Fid::Key => {
                let Some(p) = notes_provider() else { return };
                if text.trim().is_empty() { return; }
                if ai::set_key(p, &text) { settings::save(); self.note = Some(("Key saved, encrypted for your Windows account".into(), true)); }
                else { self.note = Some(("Couldn't store the key".into(), false)); }
                self.field.clear(); self.caret = 0; self.focused = false;
            }
            Fid::Model => {
                let Some(p) = notes_provider() else { return };
                ai::set_model(p, &text);
                settings::save();
                self.note = Some((format!("Notes will use {}", ai::model(p)), true));
                self.focused = false;
            }
            Fid::City => {
                if text.trim().is_empty() { return; }
                self.note = Some(("Looking it up\u{2026}".into(), true));
                self.focused = false;
                let hwnd = self.hwnd.0 as isize;
                std::thread::spawn(move || {
                    util::init_mta();
                    let res = weather::geocode(&text);
                    let note = match res {
                        Ok(place) => {
                            let n = place.0.clone();
                            *weather::PLACE.lock().unwrap() = Some(place);
                            weather::ENABLED.store(true, Ordering::Relaxed);
                            settings::save();
                            weather::changed();
                            (format!("Weather for {n}"), true)
                        }
                        Err(e) => (e, false),
                    };
                    if let Some(p) = me() { p.note = Some(note); }
                    unsafe { let _ = PostMessageW(HWND(hwnd as _), WM_UPDATE, WPARAM(0), LPARAM(0)); }
                });
            }
        }
    }

    /// A one-line text box. `masked` shows dots instead of the text.
    fn text_field(&mut self, f: Fid, x: f32, y: f32, w: f32, placeholder: &str, masked: bool) {
        let focused = self.focused && self.fid == f;
        let k = self.button(Act::Field(f), x, y, w, 36.0);
        self.gfx.rrect(x, y, w, 36.0, 9.0, card());
        self.gfx.rrect_stroke(x + 0.5, y + 0.5, w - 1.0, 35.0, 9.0, if focused { theme::accent() } else if k > 0.0 { grey().a(0.5) } else { line() }, if focused { 2.0 } else { 1.0 });
        let shown: Vec<char> = if focused { if masked { vec!['\u{2022}'; self.field.len()] } else { self.field.clone() } } else { Vec::new() };
        let text: String = shown.iter().collect();
        if text.is_empty() {
            self.gfx.text(placeholder, x + 12.0, y, w - 24.0, 36.0, 12.5, 400, grey(), Align::Left);
            if focused { self.gfx.line(x + 12.0, y + 10.0, x + 12.0, y + 26.0, theme::accent(), 1.5); }
            return;
        }
        let before: String = shown[..self.caret.min(shown.len())].iter().collect();
        let wb = self.gfx.text_width(&before, 12.5, 400);
        let shift = (wb - (w - 34.0)).max(0.0);
        self.gfx.push_clip(x + 10.0, y, w - 20.0, 36.0);
        self.gfx.text(&text, x + 12.0 - shift, y, 4000.0, 36.0, 12.5, 400, ink(), Align::Left);
        self.gfx.pop_clip();
        self.gfx.line(x + 12.0 + wb - shift, y + 10.0, x + 12.0 + wb - shift, y + 26.0, theme::accent(), 1.5);
    }

    fn meetings(&mut self, x0: f32, cw: f32) {
        let mut y = self.heading(x0, "Meetings", "A countdown before calls, a reminder a minute before, and notes when you ask for them");
        let on = meeting::ENABLED.load(Ordering::Relaxed);
        y = self.toggle_row(x0, cw, y, "Meeting mode", "For calendar events with a Teams, Meet, Zoom or Webex link", Act::Meeting, on, true);
        let m = whisper::model();
        let ready = whisper::model_ready(m) && whisper::engine_ready();
        self.row_w(x0, cw, y, 62.0, "Speech recognition", if ready { "On this PC (whisper.cpp). Ready" } else { "On this PC (whisper.cpp). Downloads on first use" }, false, 300.0);
        let opts = vec![(Act::Speech(0), whisper::Model::Base.label().to_string()), (Act::Speech(1), whisper::Model::Small.label().to_string())];
        self.segmented(&opts, if m == whisper::Model::Small { 1 } else { 0 }, x0 + cw - 16.0, y + 16.0);
        y += 70.0;
        let prov = notes_provider();
        self.row_w(x0, cw, y, 62.0, "Notes written by", if prov.is_some() { "Your API key; only the transcript is sent" } else { "Transcript only; nothing leaves this PC" }, false, 330.0);
        let mut opts = vec![(Act::NotesBy(None), "None".to_string())];
        for (p, name) in ai::PROVIDERS { opts.push((Act::NotesBy(Some(p)), name.to_string())); }
        let sel = prov.and_then(|p| ai::PROVIDERS.iter().position(|x| x.0 == p)).map(|i| i + 1).unwrap_or(0);
        self.segmented(&opts, sel, x0 + cw - 16.0, y + 16.0);
        y += 70.0;
        if let Some(p) = prov {
            let has = ai::has_key(p);
            self.gfx.text("API key", x0, y, 90.0, 36.0, 12.5, 600, grey(), Align::Left);
            let fw = cw - 90.0 - 160.0;
            self.text_field(Fid::Key, x0 + 90.0, y, fw, if has { "Saved \u{2022}\u{2022}\u{2022}\u{2022}  (paste a new one to replace it)" } else { p.key_hint() }, true);
            let r = x0 + cw;
            let sw = self.pill(Act::SaveField, "Save", r, y + 3.0, true);
            if has { self.pill(Act::ClearKey, "Remove", r - sw - 8.0, y + 3.0, false); }
            y += 46.0;
            self.gfx.text("Model", x0, y, 90.0, 36.0, 12.5, 600, grey(), Align::Left);
            let cur = ai::model(p);
            self.text_field(Fid::Model, x0 + 90.0, y, fw, &cur, false);
            if self.focused && self.fid == Fid::Model { self.pill(Act::SaveField, "Save", r, y + 3.0, true); }
            else { self.gfx.text(&format!("default {}", p.default_model()), x0 + 90.0 + fw + 10.0, y, r - (x0 + 90.0 + fw + 10.0), 36.0, 11.0, 500, grey(), Align::Right); }
            y += 50.0;
        }
        let lines = [
            "Start notes from the meeting banner, the Home tab or the tray menu (works for any call).",
            "Audio is recorded on this PC and deleted once transcribed. Let people know you're taking notes.",
        ];
        for l in lines { self.gfx.text(l, x0, y, cw, 18.0, 11.5, 400, grey(), Align::Left); y += 20.0; }
        self.pill(Act::OpenNotes, "Open notes folder", x0 + cw, y + 4.0, false);
    }

    fn extras(&mut self, x0: f32, cw: f32) {
        let mut y = self.heading(x0, "Weather, screenshots & more", "");
        let on = weather::ENABLED.load(Ordering::Relaxed);
        y = self.toggle_row(x0, cw, y, "Weather on Home", "From Open-Meteo: free, no account, about one request every 30 minutes", Act::Weather, on, true);
        let place = weather::PLACE.lock().unwrap().clone();
        self.gfx.text("City", x0, y, 60.0, 36.0, 12.5, 600, grey(), Align::Left);
        let fw = cw - 60.0 - 200.0;
        let ph = place.as_ref().map(|p| p.0.clone()).unwrap_or_else(|| "Type your city, then Enter".into());
        self.text_field(Fid::City, x0 + 60.0, y, fw, &ph, false);
        let setw = self.pill(Act::City, "Set", x0 + 60.0 + fw + 8.0 + 46.0, y + 3.0, true);
        let _ = setw;
        let f = weather::FAHRENHEIT.load(Ordering::Relaxed);
        self.segmented(&[(Act::Units(false), "\u{00B0}C".into()), (Act::Units(true), "\u{00B0}F".into())], if f { 1 } else { 0 }, x0 + cw, y + 3.0);
        y += 50.0;
        y = self.toggle_row(x0, cw, y, "Rain alerts", "A banner when rain is about to start where you are", Act::Rain, weather::RAIN_ALERTS.load(Ordering::Relaxed), on);
        y += 6.0;
        let shots = screenshots::ENABLED.load(Ordering::Relaxed);
        y = self.toggle_row(x0, cw, y, "Screenshots go to the shelf", "Print Screen, Win+Shift+S and Snipping Tool, ready to drag into chats", Act::Shots, shots, true);
        self.row(x0, cw, y, 62.0, "Keep on the shelf", "Older ones leave the shelf; the files stay put", !shots);
        let keep = screenshots::KEEP.load(Ordering::Relaxed);
        let opts = vec![(Act::ShotsKeep(5), "Last 5".to_string()), (Act::ShotsKeep(10), "Last 10".to_string()), (Act::ShotsKeep(0), "All".to_string())];
        if shots { self.segmented(&opts, match keep { 5 => 0, 10 => 1, _ => 2 }, x0 + cw - 16.0, y + 16.0); }
        y += 70.0;
        self.toggle_row(x0, cw, y, "Currency in the command bar", "\u{201C}100 usd in inr\u{201D}: ECB rates, fetched once a day when used", Act::Currency, crate::command::CURRENCY.load(Ordering::Relaxed), true);
    }

    fn add_calendar(&mut self) {
        let text: String = self.field.iter().collect();
        match ics::normalize(&text) {
            Some(u) => {
                let mut l = ics::LINKS.lock().unwrap();
                if !l.contains(&u) { l.push(u); }
                drop(l);
                settings::save();
                self.field.clear(); self.caret = 0; self.focused = false;
                self.note = Some(("Calendar added. Its events appear on the Home tab within a few seconds".into(), true));
            }
            None => self.note = Some(("Paste an https:// or webcal:// calendar link (.ics)".into(), false)),
        }
    }

    fn refresh_calendars(&mut self) {
        // the calendar thread notices the change and refetches
        let l: Vec<String> = ics::LINKS.lock().unwrap().clone();
        *ics::LINKS.lock().unwrap() = Vec::new();
        std::thread::sleep(Duration::from_millis(30));
        *ics::LINKS.lock().unwrap() = l;
    }

    fn check_updates(&mut self) {
        self.update = Some(Ok(Some("checking".into())));
        let hwnd = self.hwnd.0 as isize;
        std::thread::spawn(move || {
            util::init_mta();
            let res = util::http_get("https://api.github.com/repos/lucif3r-d3vil/winotch/releases/latest")
                .ok_or_else(|| "Couldn't reach GitHub".to_string())
                .and_then(|body| serde_json::from_str::<serde_json::Value>(&body).map_err(|e| e.to_string()))
                .and_then(|v| v.get("tag_name").and_then(|t| t.as_str()).map(|s| s.trim_start_matches('v').to_string()).ok_or_else(|| "No release found".to_string()))
                .map(|latest| (newer(&latest, env!("CARGO_PKG_VERSION"))).then_some(latest));
            if let Some(p) = me() { p.update = Some(res); }
            unsafe { let _ = PostMessageW(HWND(hwnd as _), WM_UPDATE, WPARAM(0), LPARAM(0)); }
        });
    }

    fn on_char(&mut self, c: u16) {
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        if c == 22 || (ctrl && c == 'v' as u16) {
            if let Some(t) = clipboard::text() { for ch in t.trim().chars().filter(|c| !c.is_control()) { self.field.insert(self.caret, ch); self.caret += 1; } }
            return;
        }
        if c < 32 { return; }
        if let Some(ch) = char::from_u32(c as u32) { if self.field.len() < 2048 { self.field.insert(self.caret, ch); self.caret += 1; } }
    }

    fn on_key(&mut self, vk: u16) -> bool {
        match vk {
            x if x == VK_RETURN.0 => { self.commit(); true }
            x if x == VK_ESCAPE.0 => { self.focused = false; true }
            x if x == VK_BACK.0 => { if self.caret > 0 { self.caret -= 1; self.field.remove(self.caret); } true }
            x if x == VK_DELETE.0 => { if self.caret < self.field.len() { self.field.remove(self.caret); } true }
            x if x == VK_LEFT.0 => { self.caret = self.caret.saturating_sub(1); true }
            x if x == VK_RIGHT.0 => { self.caret = (self.caret + 1).min(self.field.len()); true }
            _ => false,
        }
    }

    // ------------------------------------------------------------------ drawing

    fn render(&mut self) {
        let mut r = RECT::default();
        unsafe { let _ = GetWindowRect(self.hwnd, &mut r); }
        self.hits.clear();
        self.gfx.begin();
        // soft shadow, then the window
        for i in 0..12 {
            let f = i as f32;
            self.gfx.rrect(M - 12.0 + f, M - 9.0 + f, W + 24.0 - 2.0 * f, H + 24.0 - 2.0 * f, 22.0 - f, C(0.0, 0.0, 0.0, 0.012 + 0.004 * f));
        }
        let g = &self.gfx;
        g.rrect(M, M, W, H, 12.0, bg());
        g.push_clip(M, M, W, H);
        g.rrect(M, M, SIDE + 12.0, H, 12.0, side_bg());
        g.pop_clip();
        g.rrect_stroke(M + 0.5, M + 0.5, W - 1.0, H - 1.0, 12.0, line(), 1.0);
        // everything below is drawn in window coordinates (0,0 = top-left of the window body)
        self.gfx.translate(M, M);
        self.sidebar();
        let x0 = SIDE + 32.0;
        let cw = W - x0 - 32.0;
        match self.section {
            Section::General => self.general(x0, cw),
            Section::Appearance => self.appearance(x0, cw),
            Section::Alerts => self.alerts(x0, cw),
            Section::Calendar => self.calendar(x0, cw),
            Section::Meetings => self.meetings(x0, cw),
            Section::Extras => self.extras(x0, cw),
            Section::Phone => self.phone(x0, cw),
            Section::Claude => self.claude(x0, cw),
            Section::About => self.about(x0, cw),
        }
        if let Some((n, good)) = self.note.clone() {
            self.gfx.rrect(x0, H - 50.0, cw, 34.0, 10.0, (if good { GREEN } else { RED }).a(0.14));
            self.gfx.text(&n, x0 + 14.0, H - 50.0, cw - 28.0, 34.0, 12.5, 500, ink(), Align::Left);
        }
        // close button
        let k = self.button(Act::Close, W - 46.0, 10.0, 34.0, 30.0);
        if k > 0.0 { self.gfx.rrect(W - 46.0, 10.0, 34.0, 30.0, 8.0, RED.a(0.85 * k)); }
        self.gfx.icon(Font::Icons, '\u{E8BB}', W - 29.0, 25.0, 10.0, if k > 0.0 { C(1.0, 1.0, 1.0, 1.0) } else { grey() });
        self.gfx.translate(0.0, 0.0);
        self.gfx.end(self.hwnd, r.left, r.top);
    }

    fn sidebar(&mut self) {
        self.gfx.text("Winotch", 24.0, 16.0, SIDE - 40.0, 24.0, 17.0, 700, ink(), Align::Left);
        self.gfx.text("Settings", 24.0, 38.0, SIDE - 40.0, 16.0, 11.5, 500, grey(), Align::Left);
        let mut y = 78.0;
        for (s, label, glyph) in SECTIONS {
            let k = self.button(Act::Section(s), 12.0, y, SIDE - 24.0, 34.0);
            let sel = self.section == s;
            if sel { self.gfx.rrect(12.0, y, SIDE - 24.0, 34.0, 8.0, theme::accent().a(0.9)); }
            else if k > 0.0 { self.gfx.rrect(12.0, y, SIDE - 24.0, 34.0, 8.0, chip()); }
            let col = if sel { C(1.0, 1.0, 1.0, 1.0) } else { ink() };
            let font = if glyph == '\u{2733}' { Font::Symbol } else { Font::Icons };
            self.gfx.icon(font, glyph, 34.0, y + 17.0, 13.0, col);
            self.gfx.text(label, 54.0, y, SIDE - 70.0, 34.0, 13.0, if sel { 600 } else { 500 }, col, Align::Left);
            y += 38.0;
        }
        self.gfx.text(&format!("Version {}", env!("CARGO_PKG_VERSION")), 24.0, H - 36.0, SIDE - 40.0, 18.0, 11.0, 500, grey(), Align::Left);
    }

    fn heading(&mut self, x0: f32, title: &str, sub: &str) -> f32 {
        self.gfx.text(title, x0, 22.0, 400.0, 28.0, 21.0, 700, ink(), Align::Left);
        if !sub.is_empty() { self.gfx.text(sub, x0, 50.0, W - x0 - 80.0, 18.0, 12.0, 400, grey(), Align::Left); }
        80.0
    }

    /// A settings row: label + description on the left, the control is drawn by the caller at the right.
    fn row(&mut self, x0: f32, cw: f32, y: f32, h: f32, label: &str, desc: &str, dim: bool) { self.row_w(x0, cw, y, h, label, desc, dim, 190.0) }

    fn row_w(&mut self, x0: f32, cw: f32, y: f32, h: f32, label: &str, desc: &str, dim: bool, ctrl: f32) {
        self.gfx.rrect(x0, y, cw, h, 10.0, card());
        let c = if dim { grey() } else { ink() };
        if desc.is_empty() {
            self.gfx.text(label, x0 + 16.0, y, cw - ctrl, h, 13.5, 600, c, Align::Left);
        } else {
            self.gfx.text(label, x0 + 16.0, y + h / 2.0 - 20.0, cw - ctrl, 20.0, 13.5, 600, c, Align::Left);
            self.gfx.text(desc, x0 + 16.0, y + h / 2.0 + 1.0, cw - ctrl, 18.0, 11.5, 400, grey(), Align::Left);
        }
    }

    fn switch(&mut self, a: Act, on: bool, x: f32, y: f32, enabled: bool) {
        let (w, h) = (42.0, 24.0);
        if enabled { self.button(a, x - 6.0, y - 6.0, w + 12.0, h + 12.0); }
        let alpha = if enabled { 1.0 } else { 0.4 };
        self.gfx.rrect(x, y, w, h, h / 2.0, if on { theme::accent().a(alpha) } else { chip().a(alpha * 2.0) });
        let kx = if on { x + w - h / 2.0 } else { x + h / 2.0 };
        self.gfx.circle(kx, y + h / 2.0, h / 2.0 - 3.0, C(1.0, 1.0, 1.0, alpha));
    }

    fn toggle_row(&mut self, x0: f32, cw: f32, y: f32, label: &str, desc: &str, a: Act, on: bool, enabled: bool) -> f32 {
        let h = if desc.is_empty() { 50.0 } else { 62.0 };
        self.row_w(x0, cw, y, h, label, desc, !enabled, 96.0);
        self.switch(a, on, x0 + cw - 58.0, y + h / 2.0 - 12.0, enabled);
        y + h + 8.0
    }

    /// A pill button; returns its width.
    fn pill(&mut self, a: Act, label: &str, right: f32, y: f32, primary: bool) -> f32 {
        let w = self.gfx.text_width(label, 12.5, 600) + 28.0;
        let x = right - w;
        let k = self.button(a, x, y, w, 30.0);
        let fillc = if primary { theme::accent() } else { chip() };
        self.gfx.rrect(x, y, w, 30.0, 15.0, fillc.a(if primary { 0.9 + 0.1 * k } else { 1.0 + 0.8 * k }));
        self.gfx.text(label, x, y, w, 30.0, 12.5, 600, if primary { C(1.0, 1.0, 1.0, 1.0) } else { ink() }, Align::Center);
        w
    }

    /// Segmented control; options laid out from the right edge.
    fn segmented(&mut self, opts: &[(Act, String)], selected: usize, right: f32, y: f32) {
        let widths: Vec<f32> = opts.iter().map(|(_, l)| self.gfx.text_width(l, 12.0, 600) + 24.0).collect();
        let total: f32 = widths.iter().sum::<f32>() + 4.0;
        let mut x = right - total;
        self.gfx.rrect(x, y, total, 30.0, 9.0, chip());
        x += 2.0;
        for (i, (a, l)) in opts.iter().enumerate() {
            let k = self.button(a.clone(), x, y + 2.0, widths[i], 26.0);
            if i == selected { self.gfx.rrect(x, y + 2.0, widths[i], 26.0, 7.0, theme::accent()); }
            else if k > 0.0 { self.gfx.rrect(x, y + 2.0, widths[i], 26.0, 7.0, chip()); }
            self.gfx.text(l, x, y + 2.0, widths[i], 26.0, 12.0, 600, if i == selected { C(1.0, 1.0, 1.0, 1.0) } else { ink() }, Align::Center);
            x += widths[i];
        }
    }

    // ------------------------------------------------------------------ sections

    fn general(&mut self, x0: f32, cw: f32) {
        let mut y = self.heading(x0, "General", "How Winotch starts and where it lives");
        y = self.toggle_row(x0, cw, y, "Start with Windows", "Open Winotch when you sign in", Act::Startup, tray::startup_enabled(), true);
        let mons = util::monitors();
        self.row(x0, cw, y, 62.0, "Display", if mons.len() > 1 { "The screen the notch sits on" } else { "Connect another display to choose" }, false);
        let mut opts = vec![(Act::Monitor(0), "Main display".to_string())];
        if mons.len() > 1 { for i in 0..mons.len().min(4) { opts.push((Act::Monitor(i as u8 + 1), format!("Display {}", i + 1))); } }
        let sel = (settings::MONITOR.load(Ordering::Relaxed) as usize).min(opts.len() - 1);
        self.segmented(&opts, sel, x0 + cw - 16.0, y + 16.0);
        y += 70.0;
        y = self.toggle_row(x0, cw, y, "Hide in fullscreen apps and games", "The notch steps aside while something runs fullscreen", Act::Fullscreen, settings::HIDE_FULLSCREEN.load(Ordering::Relaxed), true);
        y = self.toggle_row(x0, cw, y, "Replace Windows volume and media pop-ups", "Volume and media keys show their pop-up in the notch", Act::Osd, settings::REPLACE_VOLUME_OSD.load(Ordering::Relaxed), true);
        self.row(x0, cw, y, 62.0, "Keyboard shortcut", "Open or close the notch from anywhere", false);
        let kw = self.gfx.text_width("Ctrl + Alt + N", 12.5, 600) + 24.0;
        self.gfx.rrect(x0 + cw - 16.0 - kw, y + 17.0, kw, 28.0, 8.0, chip());
        self.gfx.text("Ctrl + Alt + N", x0 + cw - 16.0 - kw, y + 17.0, kw, 28.0, 12.5, 600, ink(), Align::Center);
        y += 70.0;
        let busy = crate::command::HOTKEY_BUSY.load(Ordering::Relaxed);
        self.row_w(x0, cw, y, 62.0, "Command bar", if busy { "Taken by another app. Pick another" } else { "Apps, files, sums and conversions" }, false, 200.0);
        let opts: Vec<(Act, String)> = crate::command::HOTKEYS.iter().enumerate().map(|(i, s)| (Act::CmdKey(i as u8), s.to_string())).collect();
        self.segmented(&opts, crate::command::HOTKEY.load(Ordering::Relaxed) as usize, x0 + cw - 16.0, y + 16.0);
    }

    fn appearance(&mut self, x0: f32, cw: f32) {
        let mut y = self.heading(x0, "Appearance", "The notch's look. This window follows Windows' light or dark mode");
        self.gfx.text("Theme", x0, y, 200.0, 20.0, 13.0, 600, grey(), Align::Left);
        y += 28.0;
        let tw = (cw - 5.0 * 10.0) / 6.0;
        for (i, (t, name)) in theme::THEMES.iter().enumerate() {
            let x = x0 + i as f32 * (tw + 10.0);
            let k = self.button(Act::Theme(*t), x, y, tw, 96.0);
            let sel = theme::chosen() == *t;
            self.gfx.rrect(x, y, tw, 72.0, 12.0, card());
            if sel { self.gfx.rrect_stroke(x + 1.0, y + 1.0, tw - 2.0, 70.0, 11.0, theme::accent(), 2.0); }
            else if k > 0.0 { self.gfx.rrect_stroke(x + 1.0, y + 1.0, tw - 2.0, 70.0, 11.0, line(), 1.5); }
            // little notch preview
            let (fillc, border) = match t {
                Theme::Dark => (C(0.0, 0.0, 0.0, 1.0), None),
                Theme::Light => (C::rgb(246, 246, 248), Some(C(0.0, 0.0, 0.0, 0.15))),
                Theme::Translucent => (C(0.0, 0.0, 0.0, 0.55), None),
                Theme::Glass => (C(0.25, 0.25, 0.3, 0.6), Some(C(1.0, 1.0, 1.0, 0.3))),
                Theme::Frost => (C(0.95, 0.95, 0.97, 0.85), Some(C(0.0, 0.0, 0.0, 0.12))),
                Theme::Auto => (if dark() { C(0.0, 0.0, 0.0, 1.0) } else { C::rgb(246, 246, 248) }, Some(C(0.5, 0.5, 0.5, 0.3))),
            };
            let (nx, nw) = (x + tw * 0.18, tw * 0.64);
            self.gfx.rrect(nx, y + 18.0, nw, 30.0, 10.0, fillc);
            if let Some(b) = border { self.gfx.rrect_stroke(nx + 0.5, y + 18.5, nw - 1.0, 29.0, 10.0, b, 1.0); }
            self.gfx.text(name, x, y + 76.0, tw, 20.0, 12.0, if sel { 700 } else { 500 }, if sel { ink() } else { grey() }, Align::Center);
        }
        y += 120.0;
        self.gfx.text("Accent colour", x0, y, 200.0, 20.0, 13.0, 600, grey(), Align::Left);
        y += 30.0;
        for (i, (name, c)) in theme::ACCENTS.iter().enumerate() {
            let x = x0 + 18.0 + i as f32 * 56.0;
            let k = self.button(Act::Accent(i), x - 18.0, y - 4.0, 44.0, 64.0);
            if theme::accent_index() == i { self.gfx.ring(x + 4.0, y + 14.0, 17.0, ink(), 2.0); }
            self.gfx.circle(x + 4.0, y + 14.0, 13.0 + k, *c);
            self.gfx.text(name, x - 18.0, y + 34.0, 44.0, 18.0, 11.0, 500, grey(), Align::Center);
        }
    }

    fn alerts(&mut self, x0: f32, cw: f32) {
        let mut y = self.heading(x0, "Alerts & battery", "Banners that drop out of the notch");
        let on = battery::ENABLED.load(Ordering::Relaxed);
        y = self.toggle_row(x0, cw, y, "Low battery alerts", "This PC, Bluetooth devices, controllers and your phone", Act::Battery, on, true);
        self.row(x0, cw, y, 62.0, "Warn me at", "Plus a second warning at 10%", !on);
        let low = battery::LOW.load(Ordering::Relaxed);
        let opts: Vec<(Act, String)> = battery::LOW_CHOICES.iter().map(|v| (Act::BatteryLow(*v), format!("{v}%"))).collect();
        let sel = battery::LOW_CHOICES.iter().position(|v| *v == low).unwrap_or(2);
        if on { self.segmented(&opts, sel, x0 + cw - 16.0, y + 16.0); }
        y += 70.0;
        y = self.toggle_row(x0, cw, y, "Fully charged", "Tell me when a charging laptop or phone reaches 100%", Act::BatteryFull, battery::FULL.load(Ordering::Relaxed), on);
        let off = state::with(|st| st.toasts_off);
        self.row(x0, cw, y, 62.0, "Windows notifications", if off { "Turned off in Windows, so the notch can't show them" } else { "Shown in Alerts and as banners. Focus mode holds them back" }, false);
        self.pill(Act::NotifSettings, "Windows settings", x0 + cw - 16.0, y + 16.0, false);
    }

    fn calendar(&mut self, x0: f32, cw: f32) {
        let mut y = self.heading(x0, "Calendar", "Add calendars by their private iCal link. No sign-in needed");
        // link field + Add
        let fw = cw - 90.0;
        self.text_field(Fid::Calendar, x0, y + 2.0, fw, "Paste a calendar link (https:// or webcal://)", false);
        self.pill(Act::CalAdd, "Add", x0 + cw, y + 5.0, true);
        y += 56.0;
        let links = ics::LINKS.lock().unwrap().clone();
        let status = ics::STATUS.lock().unwrap().clone();
        if links.is_empty() {
            self.gfx.text("No calendars added yet", x0, y, cw, 20.0, 12.5, 500, grey(), Align::Left);
            y += 30.0;
        }
        for (i, u) in links.iter().enumerate().take(4) {
            self.gfx.rrect(x0, y, cw, 52.0, 10.0, card());
            self.gfx.icon(Font::Icons, '\u{E787}', x0 + 26.0, y + 26.0, 14.0, theme::accent());
            self.gfx.text(&ics::label(u), x0 + 48.0, y + 8.0, cw - 200.0, 18.0, 13.0, 600, ink(), Align::Left);
            let (msg, col) = match status.get(u) {
                Some(Ok(n)) => (format!("Synced \u{00B7} {n} events"), grey()),
                Some(Err(e)) => (e.clone(), RED),
                None => ("Syncing\u{2026}".into(), grey()),
            };
            self.gfx.text(&msg, x0 + 48.0, y + 27.0, cw - 200.0, 16.0, 11.5, 500, col, Align::Left);
            self.pill(Act::CalRemove(i), "Remove", x0 + cw - 12.0, y + 11.0, false);
            y += 60.0;
        }
        if !links.is_empty() { self.pill(Act::CalRefresh, "Sync now", x0 + cw, y, false); y += 40.0; }
        y += 6.0;
        let help = [
            ("Google Calendar", "Settings \u{2192} your calendar \u{2192} Integrate calendar \u{2192} Secret address in iCal format"),
            ("Outlook", "Settings \u{2192} Calendar \u{2192} Shared calendars \u{2192} Publish \u{2192} ICS link"),
            ("iCloud", "Calendar app \u{2192} share the calendar \u{2192} Public Calendar \u{2192} copy link"),
        ];
        for (who, how) in help {
            self.gfx.text(who, x0, y, 120.0, 18.0, 11.5, 700, grey(), Align::Left);
            self.gfx.text(how, x0 + 120.0, y, cw - 120.0, 18.0, 11.5, 400, grey(), Align::Left);
            y += 20.0;
        }
        self.gfx.text("Keep these links private: anyone with one can read that calendar.", x0, y + 4.0, cw, 18.0, 11.5, 400, grey(), Align::Left);
    }

    fn phone(&mut self, x0: f32, cw: f32) {
        let mut y = self.heading(x0, "Phone", "Your Android phone through the free KDE Connect app, over your own network");
        let on = settings::PHONE_LINK.load(Ordering::Relaxed);
        y = self.toggle_row(x0, cw, y, "Phone link", "Listens on your local network (ports 1714\u{2013}1764). Only paired phones get in", Act::PhoneLink, on, true);
        y = self.toggle_row(x0, cw, y, "Send my copies to the phone", "Whatever you copy on this PC lands on the phone's clipboard", Act::PhoneClip, phone::CLIP_SYNC.load(Ordering::Relaxed), on);
        y = self.toggle_row(x0, cw, y, "Calls and text messages", "Incoming calls in the notch, and your SMS conversations. Needs Phone and SMS access in KDE Connect", Act::PhoneCalls, phone::CALLS_TEXTS.load(Ordering::Relaxed), on);
        let phones = state::with(|st| st.phones.clone());
        let paired: Vec<_> = phones.iter().filter(|p| p.paired).collect();
        self.gfx.text("Paired devices", x0, y + 4.0, 200.0, 20.0, 13.0, 600, grey(), Align::Left);
        y += 32.0;
        if paired.is_empty() {
            self.gfx.text(if on { "None yet. Open KDE Connect on the phone and pair with this PC, or pair from More \u{2192} Phone in the notch" } else { "Turn on the phone link to pair a phone" }, x0, y, cw, 18.0, 12.0, 400, grey(), Align::Left);
        }
        for p in paired.iter().take(3) {
            self.gfx.rrect(x0, y, cw, 54.0, 10.0, card());
            self.gfx.icon(Font::Icons, phone::GLYPH, x0 + 26.0, y + 27.0, 15.0, ink());
            self.gfx.text(&p.name, x0 + 50.0, y + 9.0, cw - 200.0, 18.0, 13.0, 600, ink(), Align::Left);
            let st = if p.connected { match p.battery { Some((b, true)) => format!("Connected \u{00B7} {b}% charging"), Some((b, false)) => format!("Connected \u{00B7} {b}%"), None => "Connected".into() } } else { "Not connected".into() };
            self.gfx.text(&st, x0 + 50.0, y + 28.0, cw - 200.0, 16.0, 11.5, 500, if p.connected { GREEN } else { grey() }, Align::Left);
            self.pill(Act::PhoneUnpair(p.id.clone()), "Unpair", x0 + cw - 12.0, y + 12.0, false);
            y += 62.0;
        }
        if on { self.gfx.text(&format!("This PC appears as \u{201C}{}\u{201D} in KDE Connect", kdc::my_name()), x0, H - 86.0, cw, 18.0, 11.5, 400, grey(), Align::Left); }
    }

    fn claude(&mut self, x0: f32, cw: f32) {
        let mut y = self.heading(x0, "Claude Code", "See your Claude Code sessions in the notch and answer them from there");
        let hooks = agents::hooks_installed();
        y = self.toggle_row(x0, cw, y, "Connect Claude Code", "Adds hooks to ~/.claude/settings.json (backed up first)", Act::ClaudeConnect, hooks, true);
        y = self.toggle_row(x0, cw, y, "Reply from the notch", "A finished session waits up to 2 minutes for your reply", Act::ClaudeReply, settings::CLAUDE_REPLY.load(Ordering::Relaxed), hooks);
        let lines = [
            "Once connected, permission prompts and Claude's questions come to the notch.",
            "Scripts that run claude -p can set WINOTCH_NO_REPLY=1 so a finished run never waits.",
            "Nothing is sent anywhere: Claude Code and Winotch talk through files in ~/.claude/winotch.",
        ];
        for l in lines { self.gfx.text(l, x0, y + 4.0, cw, 18.0, 11.5, 400, grey(), Align::Left); y += 22.0; }
    }

    fn about(&mut self, x0: f32, cw: f32) {
        let mut y = self.heading(x0, "About", "");
        self.gfx.rrect(x0, y - 20.0, cw, 92.0, 12.0, card());
        // the app icon, drawn
        let (ix, iy) = (x0 + 20.0, y - 4.0);
        self.gfx.rrect(ix, iy, 60.0, 60.0, 15.0, C::rgb(110, 120, 255));
        self.gfx.rrect(ix + 14.0, iy, 32.0, 17.0, 6.0, C(0.0, 0.0, 0.0, 1.0));
        self.gfx.circle(ix + 39.0, iy + 8.0, 2.5, GREEN);
        self.gfx.text("Winotch", x0 + 96.0, y - 2.0, 300.0, 26.0, 19.0, 700, ink(), Align::Left);
        self.gfx.text(&format!("Version {}  \u{00B7}  MIT licence", env!("CARGO_PKG_VERSION")), x0 + 96.0, y + 24.0, 300.0, 18.0, 12.0, 500, grey(), Align::Left);
        let msg = match &self.update {
            None => None,
            Some(Ok(Some(v))) if v == "checking" => Some(("Checking\u{2026}".to_string(), grey())),
            Some(Ok(Some(v))) => Some((format!("Version {v} is available"), GREEN)),
            Some(Ok(None)) => Some(("You're up to date".to_string(), grey())),
            Some(Err(e)) => Some((e.clone(), RED)),
        };
        let available = matches!(&self.update, Some(Ok(Some(v))) if v != "checking");
        if available { self.pill(Act::Download, "Download", x0 + cw - 16.0, y + 6.0, true); }
        else { self.pill(Act::Updates, "Check for updates", x0 + cw - 16.0, y + 6.0, false); }
        if let Some((m, c)) = msg { self.gfx.text(&m, x0 + cw - 320.0, y + 40.0, 304.0, 18.0, 11.5, 600, c, Align::Right); }
        y += 92.0;
        let mut x = x0 + cw;
        x -= self.pill(Act::Uninstall, "Uninstall\u{2026}", x, y, false) + 8.0;
        x -= self.pill(Act::DataFolder, "Open data folder", x, y, false) + 8.0;
        self.pill(Act::Repo, "GitHub page", x, y, false);
        y += 52.0;
        let lines = [
            "No telemetry, no accounts. Synced lyrics come from lrclib.net (song title and artist only).",
            "Update checks go to GitHub only when you click the button above.",
            "Calendar links are downloaded straight from your calendar provider.",
        ];
        for l in lines { self.gfx.text(l, x0, y, cw, 18.0, 11.5, 400, grey(), Align::Left); y += 22.0; }
    }
}

fn flip(b: &std::sync::atomic::AtomicBool) {
    b.store(!b.load(Ordering::Relaxed), Ordering::Relaxed);
    settings::save();
}

/// "0.10.0" > "0.9.2"
fn newer(a: &str, b: &str) -> bool {
    let p = |s: &str| s.split('.').map(|x| x.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>();
    p(a) > p(b)
}

fn notes_provider() -> Option<ai::Provider> { ai::CONFIG.lock().unwrap().provider }
