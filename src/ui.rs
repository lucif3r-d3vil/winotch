//! The notch window: animation, layout, drawing and input.

use std::time::{Duration, Instant};

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, ReleaseCapture, SetCapture, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::gfx::{Align, Font, Gfx, C};
use crate::state::{self, AgentState, Banner, DevKind, HudKind};
use crate::{command, kdc, mixer, phone, backdrop, agents, audio, clipboard, downloads, keys, media, mirror, notif, settings, shelf, stats, timer, toggles, tray, util};
use crate::state::Phase;
use crate::theme::{self, accent, fill, grey, grey2, ground, ink};

/// Text and icons that sit on an accent-coloured button stay white in every theme.
const ONACC: C = C(1.0, 1.0, 1.0, 1.0);

pub const WIN_W: f32 = 760.0;
/// Open the Settings window as soon as the notch is up (`winotch.exe settings`).
pub static OPEN_SETTINGS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub const WIN_H: f32 = 320.0;

// Apple-dark palette
const GREEN: C = C::rgb(48, 209, 88);
const ORANGE: C = C::rgb(255, 159, 10);
const RED: C = C::rgb(255, 69, 58);
const BLUE: C = C::rgb(100, 180, 255);
const CLAUDE: C = C::rgb(217, 119, 87);
const PURPLE: C = C::rgb(94, 92, 230);
const TEAL: C = C::rgb(100, 210, 255);

fn phase_color(p: Phase) -> C {
    match p { Phase::Focus => PURPLE, Phase::Break => GREEN, Phase::Timer => ORANGE }
}

// ----------------------------------------------------------------- springs

#[derive(Clone, Copy)]
struct Spring { x: f32, v: f32, t: f32 }
impl Spring {
    fn new(x: f32) -> Self { Spring { x, v: 0.0, t: x } }
    fn step(&mut self, dt: f32, k: f32, c: f32) {
        let n = ((dt / 0.004).ceil() as i32).clamp(1, 20);
        let h = dt / n as f32;
        for _ in 0..n {
            let a = -k * (self.x - self.t) - c * self.v;
            self.v += a * h;
            self.x += self.v * h;
        }
    }
    fn settled(&self) -> bool { (self.x - self.t).abs() < 0.15 && self.v.abs() < 0.5 }
}

// ----------------------------------------------------------------- model

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode { Hidden, Compact, Banner, Hud, Expanded }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tab { Home, Alerts, Shelf, Clipboard, Timer, Stats, Mirror, Agents, Controls, Theme, Phone }

/// Sections that live under the "More" tab.
const MORE: [Tab; 7] = [Tab::Phone, Tab::Controls, Tab::Shelf, Tab::Timer, Tab::Stats, Tab::Mirror, Tab::Theme];
const MORE_LABELS: [&str; 7] = ["Phone", "Controls", "Shelf", "Timer", "Stats", "Mirror", "Theme"];

#[derive(Clone, PartialEq, Debug)]
enum Action {
    Tab(Tab), Toggle, Next, Prev, Shuffle, Repeat, Seek, Volume, CmdRun(usize), MuteRinger, UpdateNow,
    PhoneView(bool), SmsOpen(i64), SmsNew, SmsTo(String),
    Wifi, Bt, Airplane, Mic, Dark, Mute,
    Approve(String, bool), ClearNotifs, Open(String), BannerClick,
    ShelfItem(usize), ShelfRemove(usize), ShelfClear,
    Settings,
    ShelfOpenWith(usize), ShelfReveal(usize), ShelfCopy(Option<usize>), ShelfPhone(Option<usize>), ShelfZip,
    ClipPaste(usize), ClipClear,
    TimerStart(u32), TimerPause, TimerReset, Focus,
    SetTheme(theme::Theme), SetAccent(usize),
    /// click into a text box
    Field(Field), Submit,
    /// pick option i of the current question; QuizDone confirms a multi-select
    Pick(usize), QuizDone, Dismiss(String),
    // phone link
    PhonePair(String), PhoneAccept(String), PhoneReject(String), PhoneUnpair(String),
    PhoneRing, PhoneClip, PhoneClipSync, PhoneMedia(&'static str), PhoneEnable,
    /// open the reply box under a phone notification (key)
    PhoneReply(String), PhoneDismiss(String), ClearPhone,
    /// Controls: show apps (true) or devices in the right column
    ControlsView(bool), AppVol(usize), AppMute(usize), OpenMixer,
    /// meeting notes: start for the current meeting / stop
    NotesStart, NotesStop,
}

/// Text boxes in the notch.
#[derive(Clone, PartialEq, Debug)]
enum Field {
    /// reply to a finished Claude session (ask id)
    Reply(String),
    /// free-text answer to Claude's current question (ask id)
    Other(String),
    /// reply to a phone notification (notification key)
    Phone(String),
    /// the command bar's search box
    Command,
    /// a text message in a conversation (thread id; 0 = new conversation)
    Sms(i64),
    /// who a new text message goes to
    SmsTo,
}

/// Command bar state: results for the text typed, and which one Enter runs.
struct CmdBar { items: Vec<command::Item>, sel: usize, key: (String, u64) }

struct Input { field: Field, text: Vec<char>, caret: usize, all: bool }

/// Progress through a set of Claude questions.
struct Quiz { id: String, idx: usize, answers: Vec<String>, sel: Vec<usize> }

struct Hit { x: f32, y: f32, w: f32, h: f32, a: Action }

struct App {
    hwnd: HWND,
    gfx: Gfx,
    scale: f32,
    win: (i32, i32),
    w: Spring, h: Spring, r: Spring,
    mode: Mode,
    shown: Mode,
    content_a: f32,
    tab: Tab,
    expanded: bool,
    pinned: bool,
    hover_since: Option<Instant>,
    leave_since: Option<Instant>,
    hits: Vec<Hit>,
    mouse: (f32, f32),
    mouse_in: bool,
    pressed: Option<Action>,
    press_at: (f32, f32),
    drag: Option<(Action, f32)>,
    last: Instant,
    t: f32,
    dirty: bool,
    banner_clicked: bool,
    last_vol_send: Instant,
    fullscreen_checked: Instant,
    more: Tab,
    input: Option<Input>,
    /// the notch has keyboard focus (only while a text box is in use)
    focused: bool,
    /// Controls tab shows the app mixer instead of devices
    apps_view: bool,
    prev_fg: HWND,
    high_surrogate: Option<u16>,
    quiz: Option<Quiz>,
    cmd: Option<CmdBar>,
    /// Phone section shows text messages
    messages: bool,
    sms_thread: Option<i64>,
    /// recipient of a new message (number)
    sms_to: Option<String>,
}

static mut APP: Option<Box<App>> = None;
#[allow(static_mut_refs)]
fn app() -> Option<&'static mut App> { unsafe { APP.as_deref_mut() } }

// ----------------------------------------------------------------- window

pub fn run() {
    unsafe {
        let inst = GetModuleHandleW(None).unwrap_or_default();
        let class = w!("WinotchNotch");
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
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            class, w!("Winotch"), WS_POPUP, 0, 0, 10, 10, None, None, inst, None,
        ).expect("window");
        util::UI_HWND.store(hwnd.0 as isize, std::sync::atomic::Ordering::Relaxed);

        let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
        let gfx = Gfx::new(WIN_W as i32, WIN_H as i32, scale).expect("direct2d");
        APP = Some(Box::new(App {
            hwnd, gfx, scale, win: (0, 0),
            w: Spring::new(190.0), h: Spring::new(0.0), r: Spring::new(10.0),
            mode: Mode::Hidden, shown: Mode::Hidden, content_a: 0.0, tab: Tab::Home,
            expanded: false, pinned: false, hover_since: None, leave_since: None,
            hits: Vec::new(), mouse: (-1.0, -1.0), mouse_in: false, pressed: None, press_at: (0.0, 0.0), drag: None,
            last: Instant::now(), t: 0.0, dirty: true, banner_clicked: false,
            last_vol_send: Instant::now(), fullscreen_checked: Instant::now() - Duration::from_secs(5), more: Tab::Controls,
            input: None, focused: false, apps_view: false, prev_fg: HWND::default(), high_surrogate: None, quiz: None, cmd: None, messages: false, sms_thread: None, sms_to: None,
        }));
        place();
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = RegisterHotKey(hwnd, 1, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, 'N' as u32);
        command::register_hotkey(hwnd);
        command::refresh();
        tray::add(hwnd);
        shelf::register(hwnd);
        keys::install();
        clipboard::listen(hwnd);
        let s = OPEN_SETTINGS.load(std::sync::atomic::Ordering::Relaxed);
        if s > 0 { crate::prefs::open_at(s - 1); }

        let mut msg = MSG::default();
        loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT { tray::remove(hwnd); return; }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let Some(a) = app() else { return };
            let (animating, live) = a.tick();
            if animating || live || a.dirty {
                a.render();
                a.dirty = false;
            }
            if animating {
                if DwmFlush().is_err() { std::thread::sleep(Duration::from_millis(7)); }
            } else {
                let wait = if live { 16 } else { 40 };
                MsgWaitForMultipleObjects(None, false, wait, QS_ALLINPUT);
            }
        }
    }
}

fn place() {
    let Some(a) = app() else { return };
    unsafe {
        let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        // a chosen display (Settings > General), if it is still connected
        let pick = settings::MONITOR.load(std::sync::atomic::Ordering::Relaxed) as usize;
        if pick > 0 { if let Some(r) = util::monitors().get(pick - 1) { mi.rcMonitor = r.0; } }
        let scale = GetDpiForWindow(a.hwnd).max(96) as f32 / 96.0;
        if (scale - a.scale).abs() > 0.01 { a.scale = scale; let _ = a.gfx.resize(WIN_W as i32, WIN_H as i32, scale); }
        let r = mi.rcMonitor;
        a.win = (r.left + ((r.right - r.left) - a.gfx.pw) / 2, r.top);
        let _ = SetWindowPos(a.hwnd, HWND_TOPMOST, a.win.0, a.win.1, a.gfx.pw, a.gfx.ph, SWP_NOACTIVATE);
        a.dirty = true;
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let xy = || {
        let s = app().map(|a| a.scale).unwrap_or(1.0);
        ((lp.0 & 0xFFFF) as i16 as f32 / s, ((lp.0 >> 16) & 0xFFFF) as i16 as f32 / s)
    };
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => { if let Some(a) = app() { a.mouse = xy(); a.mouse_in = true; a.on_move(); } }
        WM_LBUTTONDOWN => { if let Some(a) = app() { a.mouse = xy(); a.on_down(); } }
        WM_LBUTTONUP => { if let Some(a) = app() { a.mouse = xy(); a.on_up(); } }
        WM_CHAR => { if let Some(a) = app() { if a.focused { a.on_char(wp.0 as u16); return LRESULT(0); } } }
        WM_KEYDOWN => { if let Some(a) = app() { if a.focused && a.on_key(wp.0 as u32) { return LRESULT(0); } } }
        WM_ACTIVATE => {
            if let Some(a) = app() {
                if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                    a.focused = false;
                    // the command bar closes when you click away
                    if a.cmd.is_some() { a.close_command(false); }
                    // clicked elsewhere: keep a half-typed reply, drop an empty box
                    if a.input.as_ref().map(|i| i.text.is_empty()).unwrap_or(false) { a.input = None; }
                    a.dirty = true;
                }
            }
        }
        WM_MOUSEWHEEL => {
            let d = ((wp.0 >> 16) & 0xFFFF) as i16 as f32 / 120.0;
            audio::send(audio::Cmd::Nudge(d * 0.02));
        }
        WM_HOTKEY => { if let Some(a) = app() {
            if wp.0 == 2 { if a.cmd.is_some() { a.close_command(true); } else { a.open_command(); } }
            else { if a.cmd.is_some() { a.close_command(true); } a.pinned = !a.pinned; a.expanded = a.pinned; a.dirty = true; }
        } }
        util::WM_HOTKEYS => command::register_hotkey(hwnd),
        util::WM_WAKE => { if let Some(a) = app() { a.dirty = true; } }
        WM_CLIPBOARDUPDATE => clipboard::on_update(hwnd),
        tray::WM_TRAY => { tray::on_message(hwnd, lp); }
        WM_COMMAND => {
            match (wp.0 & 0xFFFF) as u32 {
                tray::ID_OPEN => { if let Some(a) = app() { a.pinned = true; a.expanded = true; a.dirty = true; } }
                tray::ID_STARTUP => tray::toggle_startup(),
                tray::ID_HOOKS => tray::connect_claude(hwnd),
                tray::ID_OSD => {
                    let on = !settings::REPLACE_VOLUME_OSD.load(std::sync::atomic::Ordering::Relaxed);
                    settings::REPLACE_VOLUME_OSD.store(on, std::sync::atomic::Ordering::Relaxed);
                    settings::save();
                }
                tray::ID_QUIT => { DestroyWindow(hwnd).ok(); }
                tray::ID_NOTES => { if crate::meeting::recording() { crate::meeting::stop(); } else { let m = state::with(|st| st.meeting.clone()); crate::meeting::start(m); } }
                tray::ID_SETTINGS => crate::prefs::open_at((wp.0 >> 16) & 0xFFFF),
                tray::ID_REPLY => {
                    let on = !settings::CLAUDE_REPLY.load(std::sync::atomic::Ordering::Relaxed);
                    settings::CLAUDE_REPLY.store(on, std::sync::atomic::Ordering::Relaxed);
                    settings::save();
                }
                tray::ID_UNINSTALL => { if tray::uninstall(hwnd) { DestroyWindow(hwnd).ok(); } }
                _ => {}
            }
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE => place(),
        WM_DESTROY => { PostQuitMessage(0); }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

// ----------------------------------------------------------------- behaviour

impl App {
    fn cursor(&self) -> (f32, f32, bool) {
        let mut p = POINT::default();
        unsafe { let _ = GetCursorPos(&mut p); }
        let at_top = p.y <= self.win.1 + 1;
        (((p.x - self.win.0) as f32) / self.scale, ((p.y - self.win.1) as f32) / self.scale, at_top)
    }

    fn target(&self, mode: Mode, st: &state::State) -> (f32, f32, f32) {
        match mode {
            Mode::Hidden => (190.0, 0.0, 10.0),
            Mode::Compact => {
                let busy = st.media.playing || !st.approvals.is_empty() || st.agents.iter().any(|a| a.state != AgentState::Done)
                    || st.timer.is_some() || !st.downloads.is_empty() || !st.transfers.is_empty() || phone_playing(st)
                    || st.meeting.is_some() || st.recording.is_some() || st.notes_status.is_some() || st.call.is_some();
                (if busy { 296.0 } else { 150.0 }, 32.0, 11.0)
            }
            Mode::Banner => (450.0, 80.0, 26.0),
            Mode::Hud => (340.0, 36.0, 14.0),
            Mode::Expanded if self.cmd.is_some() => {
                let rows = self.cmd.as_ref().map(|c| c.items.len()).unwrap_or(0).max(1) as f32;
                (620.0, (64.0 + rows * 40.0 + 10.0).min(WIN_H - 4.0), 26.0)
            }
            Mode::Expanded => {
                let h = match self.tab {
                    Tab::Home => 212.0,
                    Tab::Alerts => 236.0,
                    Tab::Agents => agents_height(st),
                    Tab::Controls => 240.0,
                    Tab::Shelf => if st.shelf.is_empty() { 196.0 } else if st.shelf.len() > 6 { 306.0 } else { 200.0 },
                    Tab::Clipboard => if st.clips.is_empty() { 180.0 } else { (44.0 + ((st.clips.len() + 2) / 3) as f32 * 40.0 + 14.0).max(120.0) },
                    Tab::Timer => 226.0,
                    Tab::Stats => 236.0,
                    Tab::Mirror => 268.0,
                    Tab::Theme => 228.0,
                    Tab::Phone => if self.messages { 300.0 } else { 240.0 },
                };
                (700.0, h, 32.0)
            }
        }
    }

    /// Returns (springs animating, live content needing frames).
    fn tick(&mut self) -> (bool, bool) {
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f32().min(0.05);
        self.last = now;
        self.t += dt;

        if self.fullscreen_checked.elapsed() > Duration::from_secs(1) {
            self.fullscreen_checked = now;
            let fs = unsafe { SHQueryUserNotificationState().map(|s| s == QUNS_BUSY || s == QUNS_RUNNING_D3D_FULL_SCREEN || s == QUNS_PRESENTATION_MODE).unwrap_or(false) };
            state::with(|st| st.fullscreen = fs);
        }

        // ---- hover / open / close
        let (cx, cy, at_top) = self.cursor();
        let mid = WIN_W / 2.0;
        let half = self.w.x / 2.0;
        let fullscreen = state::with(|st| st.fullscreen) && settings::HIDE_FULLSCREEN.load(std::sync::atomic::Ordering::Relaxed);
        let dropping = shelf::DROP_HOVER.load(std::sync::atomic::Ordering::Relaxed);
        let to_phone = self.tab == Tab::Phone && phone::target().is_some();
        shelf::SEND_TO_PHONE.store(to_phone, std::sync::atomic::Ordering::Relaxed);
        if dropping {
            self.expanded = true;
            self.leave_since = None;
            if self.tab != Tab::Shelf && !to_phone { self.tab = Tab::Shelf; self.more = Tab::Shelf; self.dirty = true; }
        }
        if !self.expanded {
            let near_top = at_top && (cx - mid).abs() < half.max(130.0) + 8.0;
            // banners with buttons (a call, a meeting) stay put under the pointer so the buttons can be pressed
            let has_buttons = self.mode == Mode::Banner && state::with(|st| matches!(st.banner, Some((Banner::Meeting(_) | Banner::Call(_) | Banner::Update(_), _))));
            let on_pill = !has_buttons && self.h.x > 10.0 && cy >= 0.0 && cy <= self.h.x && (cx - mid).abs() <= half;
            if (near_top || on_pill) && self.drag.is_none() && (!fullscreen || on_pill) {
                let since = *self.hover_since.get_or_insert(now);
                let delay = if near_top { 60 } else { 220 };
                if since.elapsed() >= Duration::from_millis(delay) {
                    self.expanded = true;
                    self.hover_since = None;
                    self.leave_since = None;
                    self.pick_tab();
                    unsafe { let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE); }
                }
            } else {
                self.hover_since = None;
            }
        } else {
            let inside = cy >= -2.0 && cy <= self.h.x + 26.0 && (cx - mid).abs() <= half + 24.0;
            if inside { self.leave_since = None; if self.pinned { self.pinned = false; } }
            else if self.drag.is_none() && !self.pinned && !self.focused {
                let since = *self.leave_since.get_or_insert(now);
                if since.elapsed() >= Duration::from_millis(320) { self.expanded = false; self.leave_since = None; }
            }
        }

        // ---- mode
        let mut st = state::STATE.lock().unwrap_or_else(|e| e.into_inner());
        let hud = st.hud.map(|(_, t)| t.elapsed() < Duration::from_millis(1700)).unwrap_or(false);
        let life = |b: &Banner| Duration::from_millis(match b { Banner::Meeting(_) => 30_000, Banner::Call(_) => 45_000, Banner::Update(_) => 20_000, _ => 5200 });
        let banner = !self.banner_clicked && st.banner.as_ref().map(|(b, t)| t.elapsed() < life(b)).unwrap_or(false);
        if st.banner.as_ref().map(|(b, t)| t.elapsed() > life(b)).unwrap_or(true) {
            self.banner_clicked = false;
            if !st.queued.is_empty() { st.next_banner(); }
        }
        let compact = st.approvals.iter().any(|a| a.blocking()) || st.media.playing || st.agents.iter().any(|a| a.state != AgentState::Done) || st.privacy.any()
            || st.timer.is_some() || !st.downloads.is_empty() || !st.transfers.is_empty() || phone_playing(&st)
            || st.meeting.is_some() || st.recording.is_some() || st.notes_status.is_some() || st.call.is_some();
        let mode = if self.expanded { Mode::Expanded }
            else if hud { Mode::Hud }
            else if fullscreen { Mode::Hidden }
            else if banner { Mode::Banner }
            else if compact { Mode::Compact }
            else { Mode::Hidden };
        let (tw, th, tr) = self.target(mode, &st);
        let ticking = st.timer.as_ref().map(|t| t.running()).unwrap_or(false);
        let live_content = match mode {
            Mode::Compact => st.media.playing || st.agents.iter().any(|a| a.state == AgentState::Working) || ticking || !st.downloads.is_empty() || !st.transfers.is_empty(),
            Mode::Expanded => st.media.playing || st.agents.iter().any(|a| a.state == AgentState::Working) || self.drag.is_some()
                || ticking || self.tab == Tab::Mirror || self.focused || phone_playing(&st) || !st.transfers.is_empty(),
            Mode::Hud | Mode::Banner => true,
            Mode::Hidden => false,
        };
        drop(st);
        // the camera only runs while the Mirror tab is actually open
        mirror::want(mode == Mode::Expanded && self.tab == Tab::Mirror);

        if mode != self.mode { self.mode = mode; self.dirty = true; }
        self.w.t = tw; self.h.t = th; self.r.t = tr;
        // snappy spring with a little overshoot on open, critically damped on close
        let (k, c) = if th >= self.h.x { (300.0, 23.0) } else { (420.0, 40.0) };
        self.w.step(dt, k, c);
        self.h.step(dt, k, c);
        self.r.step(dt, k, c);
        if self.h.x < 0.0 { self.h.x = 0.0; }

        // ---- content cross-fade
        if self.shown != self.mode {
            self.content_a -= dt * 12.0;
            if self.content_a <= 0.0 { self.content_a = 0.0; self.shown = self.mode; }
        } else if self.content_a < 1.0 {
            let grown = self.h.t <= 0.0 || self.h.x >= self.h.t * 0.72;
            if grown { self.content_a = (self.content_a + dt * 6.5).min(1.0); }
        }

        let springs = !(self.w.settled() && self.h.settled() && self.r.settled());
        let fading = self.content_a > 0.0 && self.content_a < 1.0 || self.shown != self.mode;
        (springs || fading, live_content && self.h.x > 1.0)
    }

    fn pick_tab(&mut self) {
        let (needs, banner) = state::with(|st| (st.approvals.iter().any(|a| a.blocking()), st.banner.clone()));
        if needs { self.tab = Tab::Agents; return; }
        if self.mode == Mode::Banner {
            if let Some((b, _)) = banner {
                self.tab = match b {
                    Banner::Notif(_) | Banner::Phone(_) => Tab::Alerts,
                    Banner::Agent(_) => Tab::Agents,
                    Banner::Info { glyph, .. } if glyph == phone::GLYPH => { self.more = Tab::Phone; Tab::Phone }
                    Banner::Info { open: None, .. } => Tab::Timer,
                    Banner::Info { .. } => self.tab,
                    Banner::Meeting(_) => Tab::Home,
                    Banner::Call(_) => { self.more = Tab::Phone; Tab::Phone }
                    Banner::Update(_) => self.tab,
                };
            }
        } else if self.tab == Tab::Alerts || self.tab == Tab::Agents {
            // keep the user's last choice
        }
    }

    fn hit(&self, x: f32, y: f32) -> Option<&Hit> {
        self.hits.iter().rev().find(|h| x >= h.x && x <= h.x + h.w && y >= h.y && y <= h.y + h.h)
    }

    fn on_move(&mut self) {
        // dragging a shelf item out of the notch
        if let Some(Action::ShelfItem(i)) = self.pressed.clone() {
            let (dx, dy) = (self.mouse.0 - self.press_at.0, self.mouse.1 - self.press_at.1);
            if dx * dx + dy * dy > 36.0 {
                self.pressed = None;
                shelf::drag_out(self.hwnd, i);
                self.mouse_in = false;
                self.dirty = true;
                return;
            }
        }
        if let Some((act, _)) = self.drag.clone() {
            if let Some(h) = self.hits.iter().find(|h| h.a == act) {
                let f = ((self.mouse.0 - h.x) / h.w).clamp(0.0, 1.0);
                self.drag = Some((act.clone(), f));
                if act == Action::Volume && self.last_vol_send.elapsed() > Duration::from_millis(30) {
                    audio::send(audio::Cmd::SetVolume(f));
                    state::with(|st| st.audio.volume = f);
                    self.last_vol_send = Instant::now();
                }
                if let Action::AppVol(i) = act {
                    if self.last_vol_send.elapsed() > Duration::from_millis(30) {
                        if let Some(k) = state::with(|st| st.mixer.get(i).map(|m| m.key.clone())) { mixer::send(mixer::Cmd::Volume(k, f)); }
                        self.last_vol_send = Instant::now();
                    }
                }
            }
        }
        self.dirty = true;
    }

    fn on_down(&mut self) {
        if std::env::var_os("WINOTCH_DEBUG").is_some() { util::log(&format!("down at {:?}: {:?} ({} hits, mode {:?})", self.mouse, self.hit(self.mouse.0, self.mouse.1).map(|h| h.a.clone()), self.hits.len(), self.shown)); }
        let Some(h) = self.hit(self.mouse.0, self.mouse.1) else { return };
        let a = h.a.clone();
        if matches!(a, Action::Seek | Action::Volume | Action::AppVol(_)) {
            let f = ((self.mouse.0 - h.x) / h.w).clamp(0.0, 1.0);
            self.drag = Some((a, f));
            unsafe { SetCapture(self.hwnd); }
        } else {
            self.pressed = Some(a);
            self.press_at = self.mouse;
        }
        self.dirty = true;
    }

    fn on_up(&mut self) {
        if let Some((act, f)) = self.drag.take() {
            unsafe { let _ = ReleaseCapture(); }
            match act {
                Action::Seek => {
                    let dur = state::with(|st| { let d = st.media.dur; st.media.pos = f as f64 * d; st.media.pos_at = Some(Instant::now()); d });
                    media::command(media::Cmd::Seek(f as f64 * dur));
                }
                Action::Volume => audio::send(audio::Cmd::SetVolume(f)),
                Action::AppVol(i) => {
                    if let Some(k) = state::with(|st| { let k = st.mixer.get(i).map(|m| m.key.clone()); if let Some(m) = st.mixer.get_mut(i) { m.volume = f; m.muted = false; } k }) { mixer::send(mixer::Cmd::Volume(k, f)); }
                }
                _ => {}
            }
            return;
        }
        let Some(p) = self.pressed.take() else { return };
        let Some(h) = self.hit(self.mouse.0, self.mouse.1) else { return };
        if std::env::var_os("WINOTCH_DEBUG").is_some() { util::log(&format!("up: pressed {:?}, now over {:?}", p, h.a)); }
        if h.a != p { return; }
        self.dirty = true;
        match p {
            Action::Tab(t) => { self.tab = t; if MORE.contains(&t) { self.more = t; } }
            Action::SetTheme(th) => { theme::set_theme(th); settings::save(); }
            Action::SetAccent(i) => { theme::set_accent(i); settings::save(); }
            Action::Toggle => { media::command(media::Cmd::Toggle); state::with(|st| { st.media.pos = st.media.position_now(); st.media.pos_at = Some(Instant::now()); st.media.playing = !st.media.playing; }); }
            Action::Next => media::command(media::Cmd::Next),
            Action::Prev => media::command(media::Cmd::Prev),
            Action::Shuffle => { let s = state::with(|st| st.media.shuffle.unwrap_or(false)); media::command(media::Cmd::Shuffle(!s)); state::with(|st| st.media.shuffle = Some(!s)); }
            Action::Repeat => { let r = state::with(|st| st.media.repeat.unwrap_or(0)); let n = (r + 1) % 3; media::command(media::Cmd::Repeat(n)); state::with(|st| st.media.repeat = Some(n)); }
            Action::Wifi => toggles::flip(toggles::Toggle::Wifi),
            Action::Bt => toggles::flip(toggles::Toggle::Bluetooth),
            Action::Airplane => toggles::flip(toggles::Toggle::Airplane),
            Action::Dark => toggles::flip(toggles::Toggle::Dark),
            Action::Mic => toggles::flip(toggles::Toggle::Mic),
            Action::Mute => audio::send(audio::Cmd::ToggleMute),
            Action::Approve(id, allow) => agents::answer(&id, allow),
            Action::ClearNotifs => notif::clear_all(),
            Action::Open(u) => util::open(&u),
            Action::BannerClick => {
                // a finished-download banner reveals the file; everything else opens the notch
                let reveal = if self.shown == Mode::Banner {
                    state::with(|st| match &st.banner { Some((Banner::Info { open: Some(p), .. }, _)) => Some(p.clone()), _ => None })
                } else { None };
                self.banner_clicked = true;
                match reveal {
                    Some(p) => downloads::reveal(&p),
                    None => {
                        self.pick_tab();
                        self.expanded = true;
                        let reply = state::with(|st| match &st.banner {
                            Some((Banner::Agent(_), _)) => st.approvals.iter().find(|a| !a.blocking()).map(|a| Field::Reply(a.id.clone())),
                            Some((Banner::Phone(n), _)) if n.reply_id.is_some() => Some(Field::Phone(n.key())),
                            _ => None,
                        });
                        match reply {
                            Some(f @ Field::Reply(_)) => { self.tab = Tab::Agents; self.focus_field(f); }
                            Some(f) => { self.tab = Tab::Alerts; self.focus_field(f); }
                            None => {}
                        }
                    }
                }
            }
            Action::ClipPaste(i) => { self.expanded = false; self.pinned = false; clipboard::paste(self.hwnd, i); }
            Action::ClipClear => clipboard::clear(),
            Action::TimerStart(m) => timer::start(Phase::Timer, m),
            Action::TimerPause => timer::toggle_pause(),
            Action::TimerReset => timer::reset(),
            Action::Focus => timer::toggle_focus(),
            Action::ShelfItem(i) => { if let Some(p) = state::with(|st| st.shelf.get(i).map(|s| s.path.clone())) { util::open(&p); } }
            Action::ShelfRemove(i) => shelf::remove(i),
            Action::ShelfClear => shelf::clear(),
            Action::ShelfOpenWith(i) => { self.expanded = false; self.pinned = false; shelf::open_with(self.hwnd, i); }
            Action::ShelfReveal(i) => { self.expanded = false; self.pinned = false; shelf::reveal(i); }
            Action::ShelfCopy(i) => shelf::copy(i),
            Action::ShelfPhone(i) => shelf::send_to_phone(i),
            Action::ShelfZip => shelf::zip_all(),
            Action::Settings => { self.expanded = false; self.pinned = false; crate::prefs::open(); }
            Action::Seek | Action::Volume | Action::AppVol(_) => {}
            Action::NotesStart => { let m = state::with(|st| st.meeting.clone()); crate::meeting::start(m); }
            Action::NotesStop => crate::meeting::stop(),
            Action::OpenMixer => { self.tab = Tab::Controls; self.more = Tab::Controls; self.apps_view = true; self.expanded = true; mixer::want(); }
            Action::ControlsView(apps) => { self.apps_view = apps; if apps { mixer::want(); } }
            Action::AppMute(i) => { if let Some(k) = state::with(|st| st.mixer.get(i).map(|m| m.key.clone())) { mixer::send(mixer::Cmd::Mute(k)); } }
            Action::Field(f) => self.focus_field(f),
            Action::CmdRun(i) => self.run_command(i),
            Action::MuteRinger => phone::mute_ringer(),
            Action::UpdateNow => { crate::update::install(); state::with(|st| st.banner = None); }
            Action::PhoneView(m) => { self.messages = m; if m { self.sms_thread = state::with(|st| st.sms_threads.first().map(|t| t.id)); if let Some(t) = self.sms_thread { phone::open_thread(t); } } }
            Action::SmsOpen(id) => { self.sms_thread = Some(id); self.sms_to = None; phone::open_thread(id); if matches!(&self.input, Some(Input { field: Field::Sms(_), .. })) { self.input = None; } }
            Action::SmsNew => { self.sms_thread = None; self.sms_to = None; self.focus_field(Field::SmsTo); }
            Action::SmsTo(n) => { self.sms_to = Some(n); self.focus_field(Field::Sms(0)); }
            Action::PhonePair(id) => kdc::request_pair(&id),
            Action::PhoneAccept(id) => kdc::accept_pair(&id),
            Action::PhoneReject(id) => kdc::reject_pair(&id),
            Action::PhoneUnpair(id) => kdc::unpair(&id),
            Action::PhoneRing => phone::ring(),
            Action::PhoneEnable => {
                settings::PHONE_LINK.store(true, std::sync::atomic::Ordering::Relaxed);
                settings::save();
                phone::spawn();
            }
            Action::PhoneClip => phone::send_clipboard(),
            Action::PhoneClipSync => {
                let on = !phone::CLIP_SYNC.load(std::sync::atomic::Ordering::Relaxed);
                phone::CLIP_SYNC.store(on, std::sync::atomic::Ordering::Relaxed);
                settings::save();
            }
            Action::PhoneMedia(a) => phone::media_cmd(a),
            Action::PhoneReply(key) => self.focus_field(Field::Phone(key)),
            Action::PhoneDismiss(key) => phone::dismiss(&key),
            Action::ClearPhone => { phone::dismiss_all(); notif::clear_all(); }
            Action::Submit => self.submit(),
            Action::Pick(i) => self.pick(i),
            Action::QuizDone => {
                let labels = self.current_question().map(|q| q.options.iter().map(|o| o.0.clone()).collect::<Vec<_>>()).unwrap_or_default();
                if let Some(q) = self.quiz.as_ref() {
                    let mut sel = q.sel.clone(); sel.sort();
                    let ans = sel.iter().filter_map(|&i| labels.get(i).cloned()).collect::<Vec<_>>().join(", ");
                    if !ans.is_empty() { self.advance(ans); }
                }
            }
            Action::Dismiss(id) => { agents::answer_raw(&id, "{}"); if matches!(&self.input, Some(Input { field: Field::Reply(x), .. }) if *x == id) { self.input = None; self.release_focus(true); } }
        }
    }

    // ------------------------------------------------------------- typing

    fn focus_field(&mut self, f: Field) {
        if self.input.as_ref().map(|i| i.field != f).unwrap_or(true) {
            self.input = Some(Input { field: f, text: Vec::new(), caret: 0, all: false });
        }
        unsafe {
            let fg = GetForegroundWindow();
            if fg != self.hwnd { self.prev_fg = fg; }
            // a click just went to this window, so Windows lets it take the foreground
            let _ = SetForegroundWindow(self.hwnd);
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(self.hwnd);
        }
        self.focused = true;
        self.dirty = true;
    }

    fn open_command(&mut self) {
        command::refresh();
        self.cmd = Some(CmdBar { items: command::query(""), sel: 0, key: (String::new(), command::VERSION.load(std::sync::atomic::Ordering::SeqCst)) });
        self.input = None;
        self.pinned = true;
        self.expanded = true;
        // Windows lets the app that received the hotkey take the foreground
        self.focus_field(Field::Command);
    }

    fn close_command(&mut self, restore: bool) {
        self.cmd = None;
        if matches!(&self.input, Some(Input { field: Field::Command, .. })) { self.input = None; }
        self.pinned = false;
        self.expanded = false;
        self.release_focus(restore);
    }

    fn run_command(&mut self, i: usize) {
        let Some(item) = self.cmd.as_ref().and_then(|c| c.items.get(i).cloned()) else { return };
        use command::Run;
        // things that open a window of their own take the foreground; the rest hand it back
        let restore = matches!(item.run, Run::Copy(_) | Run::Timer(_) | Run::Focus | Run::Notes | Run::PhoneClipboard | Run::RingPhone | Run::Tab(_));
        self.close_command(restore);
        match &item.run {
            Run::Tab(t) => {
                let tab = match *t { "mirror" => Tab::Mirror, "shelf" => Tab::Shelf, _ => Tab::Clipboard };
                self.tab = tab;
                if MORE.contains(&tab) { self.more = tab; }
                self.pinned = true;
                self.expanded = true;
            }
            Run::Copy(v) if !v.is_empty() => {
                command::run(&item.run);
                state::with(|st| st.show(Banner::Info { glyph: '\u{E8C8}', title: "Copied".into(), body: v.clone(), open: None }));
            }
            r => command::run(r),
        }
        self.dirty = true;
    }

    fn draw_command(&mut self, x0: f32, w: f32, a: f32) {
        let text: String = self.input.as_ref().filter(|i| i.field == Field::Command).map(|i| i.text.iter().collect()).unwrap_or_default();
        let ver = command::VERSION.load(std::sync::atomic::Ordering::SeqCst);
        if let Some(c) = self.cmd.as_mut() {
            if c.key.0 != text || c.key.1 != ver {
                let typed = c.key.0 != text;
                c.items = command::query(&text);
                c.key = (text.clone(), ver);
                if typed { c.sel = 0; }
                c.sel = c.sel.min(c.items.len().saturating_sub(1));
            }
        }
        let (items, sel) = self.cmd.as_ref().map(|c| (c.items.clone(), c.sel)).unwrap_or_default();
        self.text_field(Field::Command, x0 + 16.0, 14.0, w - 32.0, 40.0, "Search apps, files and actions, or type a sum like 15% of 2400", a);
        if command::searching(&text) {
            self.gfx.text("Searching files\u{2026}", x0 + w - 200.0, 14.0, 168.0, 40.0, 11.5, 500, grey().a(a), Align::Right);
        }
        let mut y = 62.0;
        if items.is_empty() {
            self.gfx.text("Type to search. \u{2191}\u{2193} to choose, Enter to open, Esc to close", x0, y, w, 40.0, 12.0, 500, grey().a(a), Align::Center);
            return;
        }
        for (i, it) in items.iter().enumerate().take(6) {
            let (rx, rw, rh) = (x0 + 12.0, w - 24.0, 37.0);
            let k = self.button(Action::CmdRun(i), rx, y, rw, rh);
            if i == sel { self.gfx.rrect(rx, y, rw, rh, 11.0, accent().a(a * 0.22)); }
            else if k > 0.9 { self.gfx.rrect(rx, y, rw, rh, 11.0, ink().a(a * 0.07)); }
            if let Some(img) = &it.icon {
                self.gfx.image(img, rx + 12.0, y + 6.5, 24.0, 24.0, 5.0, a);
            } else {
                self.gfx.rrect(rx + 12.0, y + 6.5, 24.0, 24.0, 7.0, ink().a(a * 0.08));
                self.gfx.icon(Font::Icons, it.glyph, rx + 24.0, y + 18.5, 12.0, ink().a(a * 0.85));
            }
            let tw = rw - 48.0 - 90.0;
            self.gfx.text(&it.title, rx + 46.0, y + 2.0, tw, 19.0, 13.0, 600, ink().a(a), Align::Left);
            self.gfx.text(&it.sub, rx + 46.0, y + 19.0, tw, 15.0, 10.5, 500, grey().a(a), Align::Left);
            if i == sel {
                let hint = match it.run { command::Run::Copy(_) => "Copy \u{21B5}", command::Run::App(_) | command::Run::File(_) | command::Run::Url(_) => "Open \u{21B5}", _ => "Run \u{21B5}" };
                self.gfx.text(hint, rx + rw - 100.0, y, 88.0, rh, 11.5, 600, grey().a(a), Align::Right);
            }
            y += 40.0;
        }
    }

    fn release_focus(&mut self, restore: bool) {
        self.focused = false;
        if restore && !self.prev_fg.is_invalid() && unsafe { IsWindow(self.prev_fg).as_bool() } {
            unsafe { let _ = SetForegroundWindow(self.prev_fg); }
        }
        self.dirty = true;
    }

    fn on_char(&mut self, c: u16) {
        let Some(inp) = self.input.as_mut() else { return };
        self.dirty = true;
        // Ctrl+A selects everything; the next edit replaces it
        if c == 0x01 { inp.all = !inp.text.is_empty(); return; }
        if inp.all {
            inp.all = false;
            if c == 0x08 || c == 0x7F || c == 0x16 || c >= 0x20 { inp.text.clear(); inp.caret = 0; if c == 0x08 || c == 0x7F { return; } }
        }
        match c {
            0x08 => { if inp.caret > 0 { inp.caret -= 1; inp.text.remove(inp.caret); } }
            0x7F => { // Ctrl+Backspace: delete the previous word
                while inp.caret > 0 && inp.text[inp.caret - 1] == ' ' { inp.caret -= 1; inp.text.remove(inp.caret); }
                while inp.caret > 0 && inp.text[inp.caret - 1] != ' ' { inp.caret -= 1; inp.text.remove(inp.caret); }
            }
            0x0D => self.submit(),
            0x1B => { if self.cmd.is_some() { self.close_command(true); } else { self.input = None; self.release_focus(true); } }
            0x16 => { // Ctrl+V
                if let Some(s) = clipboard::text() {
                    for ch in s.chars().map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c }) { inp.text.insert(inp.caret, ch); inp.caret += 1; }
                }
            }
            0xD800..=0xDBFF => self.high_surrogate = Some(c),
            0xDC00..=0xDFFF => {
                if let Some(h) = self.high_surrogate.take() {
                    if let Some(ch) = char::decode_utf16([h, c]).next().and_then(|r| r.ok()) { inp.text.insert(inp.caret, ch); inp.caret += 1; }
                }
            }
            c if c >= 0x20 => { if let Some(ch) = char::from_u32(c as u32) { inp.text.insert(inp.caret, ch); inp.caret += 1; } }
            _ => {}
        }
    }

    /// Navigation keys (characters arrive through WM_CHAR).
    fn on_key(&mut self, vk: u32) -> bool {
        // up/down (and Tab) move through the command bar's results
        if let Some(c) = self.cmd.as_mut() {
            let n = c.items.len().max(1);
            match vk {
                0x26 => { c.sel = (c.sel + n - 1) % n; self.dirty = true; return true; }
                0x28 | 0x09 => { c.sel = (c.sel + 1) % n; self.dirty = true; return true; }
                _ => {}
            }
        }
        let Some(inp) = self.input.as_mut() else { return false };
        if matches!(vk, 0x25 | 0x27 | 0x24 | 0x23) { inp.all = false; }
        if vk == 0x2E && inp.all { inp.all = false; inp.text.clear(); inp.caret = 0; self.dirty = true; return true; }
        match vk {
            0x25 => inp.caret = inp.caret.saturating_sub(1),
            0x27 => inp.caret = (inp.caret + 1).min(inp.text.len()),
            0x24 => inp.caret = 0,
            0x23 => inp.caret = inp.text.len(),
            0x2E => { if inp.caret < inp.text.len() { inp.text.remove(inp.caret); } }
            _ => return false,
        }
        self.dirty = true;
        true
    }

    fn submit(&mut self) {
        if self.cmd.is_some() { let i = self.cmd.as_ref().map(|c| c.sel).unwrap_or(0); self.run_command(i); return; }
        let Some(inp) = self.input.take() else { return };
        let text: String = inp.text.iter().collect::<String>().trim().to_string();
        if text.is_empty() { self.input = Some(inp); return; }
        match inp.field {
            Field::Reply(id) => agents::answer_raw(&id, &serde_json::json!({ "text": text }).to_string()),
            Field::Other(_) => self.advance(text),
            Field::Phone(key) => { phone::reply(&key, &text); }
            Field::Command => {}
            Field::Sms(t) => {
                let to = if t == 0 { self.sms_to.clone().map(|n| vec![n]) } else { state::with(|st| st.sms_threads.iter().find(|x| x.id == t).map(|x| x.addresses.clone())) };
                match to {
                    Some(to) if !to.is_empty() => { phone::send_sms(&to, &text); }
                    _ => { self.input = Some(inp); return; }
                }
            }
            Field::SmsTo => {
                // a number, or the best matching contact
                let num = if text.chars().filter(|c| c.is_ascii_digit()).count() >= 5 { Some(text.clone()) } else { phone::find_contacts(&text, 1).first().map(|c| c.1.clone()) };
                if let Some(n) = num { self.sms_to = Some(n); self.focus_field(Field::Sms(0)); } else { self.input = Some(inp); }
                return;
            }
        }
        self.release_focus(true);
    }

    fn current_question(&self) -> Option<state::Question> {
        let q = self.quiz.as_ref()?;
        state::with(|st| st.approvals.iter().find(|a| a.id == q.id).and_then(|a| match &a.kind {
            state::AskKind::Question(qs) => qs.get(q.idx).cloned(),
            _ => None,
        }))
    }

    fn pick(&mut self, i: usize) {
        let Some(q) = self.current_question() else { return };
        if q.multi {
            if let Some(z) = self.quiz.as_mut() { if let Some(p) = z.sel.iter().position(|&s| s == i) { z.sel.remove(p); } else { z.sel.push(i); } }
        } else if let Some(o) = q.options.get(i) {
            self.advance(o.0.clone());
        }
    }

    /// Record an answer to the current question; after the last one, send them all to Claude.
    fn advance(&mut self, answer: String) {
        let Some(z) = self.quiz.as_mut() else { return };
        z.answers.push(answer);
        z.idx += 1;
        z.sel.clear();
        let id = z.id.clone();
        let qs = state::with(|st| st.approvals.iter().find(|a| a.id == id).and_then(|a| match &a.kind { state::AskKind::Question(qs) => Some(qs.clone()), _ => None }));
        let Some(qs) = qs else { self.quiz = None; return };
        if z.idx >= qs.len() {
            let mut m = serde_json::Map::new();
            for (q, a) in qs.iter().zip(&z.answers) { m.insert(q.text.clone(), serde_json::Value::String(a.clone())); }
            agents::answer_raw(&id, &serde_json::Value::Object(m).to_string());
            self.quiz = None;
        }
        if matches!(&self.input, Some(Input { field: Field::Other(_), .. })) { self.input = None; }
        self.dirty = true;
    }

    // ------------------------------------------------------------- drawing

    fn render(&mut self) {
        let st = {
            let g = state::STATE.lock().unwrap_or_else(|e| e.into_inner());
            Snap::from(&g)
        };
        self.hits.clear();
        self.gfx.begin();
        let mid = WIN_W / 2.0;
        let (w, h, r) = (self.w.x.max(0.0), self.h.x, self.r.x);
        // Glass / Frost: blurred copy of what is behind the notch, refreshed a few times a second
        let blur_on = theme::needs_blur() && h > 0.4;
        backdrop::want(blur_on, self.hwnd, self.win.0, self.win.1, self.gfx.pw, self.gfx.ph);
        let blur_img = if blur_on { backdrop::frame() } else { None };
        if h > 0.4 {
            self.gfx.notch(mid, w, h, r, (h / 3.0).min(11.0), theme::notch_fill(), theme::notch_border(), blur_img.as_ref());
            let a = self.content_a;
            if a > 0.01 && h > 8.0 {
                let (tw, th, _) = { let g = state::STATE.lock().unwrap_or_else(|e| e.into_inner()); self.target(self.shown, &g) };
                let x0 = mid - tw / 2.0;
                self.gfx.push_clip(mid - w / 2.0, 0.0, w, h);
                match self.shown {
                    Mode::Compact => self.draw_compact(&st, x0, tw, th, a),
                    Mode::Banner => self.draw_banner(&st, x0, tw, a),
                    Mode::Hud => self.draw_hud(&st, x0, tw, th, a),
                    Mode::Expanded => self.draw_expanded(&st, x0, tw, a),
                    Mode::Hidden => {}
                }
                self.gfx.pop_clip();
            }
        }
        self.gfx.end(self.hwnd, self.win.0, self.win.1);
    }

    fn hot(&self, x: f32, y: f32, w: f32, h: f32) -> bool {
        self.mouse_in && self.mouse.0 >= x && self.mouse.0 <= x + w && self.mouse.1 >= y && self.mouse.1 <= y + h && {
            let (cx, cy, _) = self.cursor(); (cx - self.mouse.0).abs() < 2.0 && (cy - self.mouse.1).abs() < 2.0
        }
    }

    fn button(&mut self, a: Action, x: f32, y: f32, w: f32, h: f32) -> f32 {
        let hot = self.hot(x, y, w, h);
        let pressed = hot && self.pressed.as_ref() == Some(&a);
        self.hits.push(Hit { x, y, w, h, a });
        if pressed { 0.55 } else if hot { 1.0 } else { 0.82 }
    }

    fn spectrum(&mut self, st: &Snap, x: f32, cy: f32, bars: usize, bw: f32, gap: f32, maxh: f32, a: f32) {
        let tint = C(st.media.tint[0], st.media.tint[1], st.media.tint[2], 1.0);
        let per = state::BANDS / bars;
        for i in 0..bars {
            let mut v = 0f32;
            for k in 0..per { v = v.max(st.bands[(i * per + k).min(state::BANDS - 1)]); }
            if !st.media.playing { v = 0.0; }
            let hh = (3.0 + v * (maxh - 3.0)).min(maxh);
            self.gfx.rrect(x + i as f32 * (bw + gap), cy - hh / 2.0, bw, hh, bw / 2.0, tint.a(a));
        }
    }

    fn privacy_dots(&mut self, st: &Snap, right: f32, cy: f32, a: f32) -> f32 {
        let mut x = right;
        if !st.privacy.cam.is_empty() { self.gfx.circle(x - 3.5, cy, 3.5, GREEN.a(a)); x -= 12.0; }
        if !st.privacy.mic.is_empty() { self.gfx.circle(x - 3.5, cy, 3.5, ORANGE.a(a)); x -= 12.0; }
        x
    }

    fn draw_compact(&mut self, st: &Snap, x0: f32, w: f32, h: f32, a: f32) {
        let cy = h / 2.0;
        let right = self.privacy_dots(st, x0 + w - 14.0, cy, a);
        let needs = st.approvals.iter().any(|a| a.blocking()) || st.agents.iter().any(|g| g.state == AgentState::Needs);
        let working = st.agents.iter().any(|g| g.state == AgentState::Working);
        if let Some(c) = st.call.clone() {
            self.gfx.icon(Font::Icons, '\u{E717}', x0 + 21.0, cy, 12.0, GREEN.a(a));
            self.gfx.text(&c.name, x0 + 36.0, 0.0, 150.0, h, 12.0, 600, ink().a(a), Align::Left);
            let right_text = if c.talking { util::mmss(c.since.elapsed().as_secs_f64()) } else { "Ringing".to_string() };
            let pulse = if c.talking { 1.0 } else { 0.6 + 0.4 * (self.t * 4.0).sin().abs() };
            self.gfx.text(&right_text, x0 + 40.0, 0.0, right - x0 - 46.0, h, 12.5, 600, GREEN.a(a * pulse), Align::Right);
        } else if needs {
            self.gfx.icon(Font::Symbol, '\u{2733}', x0 + 22.0, cy, 13.0, CLAUDE.a(a));
            let pulse = 0.65 + 0.35 * (self.t * 4.0).sin();
            self.gfx.text("Needs you", x0 + 40.0, 0.0, right - x0 - 46.0, h, 12.0, 600, ORANGE.a(a * pulse), Align::Right);
        } else if let Some(r) = st.recording.clone() {
            let pulse = 0.55 + 0.45 * (self.t * 2.5).sin().abs();
            self.gfx.circle(x0 + 21.0, cy, 5.0, RED.a(a * pulse));
            self.gfx.text("Taking notes", x0 + 34.0, 0.0, 120.0, h, 12.0, 600, RED.a(a), Align::Left);
            self.gfx.text(&util::mmss(r.since.elapsed().as_secs_f64()), x0 + 40.0, 0.0, right - x0 - 46.0, h, 13.0, 600, ink().a(a), Align::Right);
        } else if let Some((s, _)) = st.notes_status.clone() {
            let spin = (self.t * 0.9).fract();
            self.gfx.circle(x0 + 21.0, cy, 9.0, accent().a(a * 0.25));
            self.gfx.arc_from(x0 + 21.0, cy, 9.0, spin, 0.3, accent().a(a), 2.2);
            self.gfx.text(&s, x0 + 38.0, 0.0, right - x0 - 44.0, h, 11.5, 600, ink().a(a * 0.9), Align::Right);
        } else if let Some(m) = st.meeting.clone() {
            let now = util::unix_now() as i64;
            self.gfx.icon(Font::Icons, '\u{E8AA}', x0 + 21.0, cy, 12.0, accent().a(a));
            let (label, col) = if m.start > now {
                let mins = ((m.start - now) + 59) / 60;
                (if mins <= 1 { "now".to_string() } else { format!("in {mins} min") }, accent())
            } else { (util::mmss((now - m.start) as f64), ink()) };
            let lw = self.gfx.text_width(&label, 12.5, 600);
            self.gfx.text(&m.title, x0 + 36.0, 0.0, right - x0 - 50.0 - lw, h, 12.0, 600, ink().a(a * 0.9), Align::Left);
            self.gfx.text(&label, x0 + 40.0, 0.0, right - x0 - 46.0, h, 12.5, 600, col.a(a), Align::Right);
        } else if let Some(t) = st.timer.clone() {
            let col = phase_color(t.phase);
            let frac = (t.left() / t.total.max(1.0)) as f32;
            self.gfx.ring(x0 + 21.0, cy, 8.5, col.a(a * 0.25), 2.6);
            self.gfx.arc(x0 + 21.0, cy, 8.5, frac, col.a(a), 2.6);
            let label = match t.phase { Phase::Focus => "Focus", Phase::Break => "Break", Phase::Timer => "" };
            self.gfx.text(label, x0 + 38.0, 0.0, 80.0, h, 12.0, 600, col.a(a), Align::Left);
            let alpha = if t.running() { 1.0 } else { 0.5 + 0.5 * (self.t * 3.0).sin().abs() };
            self.gfx.text(&util::mmss(t.left().ceil()), x0 + 40.0, 0.0, right - x0 - 46.0, h, 13.0, 600, col.a(a * alpha), Align::Right);
        } else if let Some(d) = st.downloads.first().cloned() {
            self.gfx.circle(x0 + 21.0, cy, 10.0, accent().a(a * 0.25));
            let spin = (self.t * 0.9).fract();
            self.gfx.arc_from(x0 + 21.0, cy, 10.0, spin, 0.3, accent().a(a), 2.2);
            self.gfx.icon(Font::Icons, '\u{E896}', x0 + 21.0, cy, 9.0, ink().a(a));
            let txt = format!("{} \u{00B7} {}", stats::size(d.size), stats::rate(d.speed));
            self.gfx.text(&txt, x0 + 40.0, 0.0, right - x0 - 46.0, h, 12.0, 600, accent().a(a), Align::Right);
        } else if let Some((name, done, total, incoming)) = st.transfers.first().cloned() {
            let frac = if total > 0 { done as f32 / total as f32 } else { 0.0 };
            self.gfx.ring(x0 + 21.0, cy, 9.0, accent().a(a * 0.25), 2.4);
            self.gfx.arc(x0 + 21.0, cy, 9.0, frac, accent().a(a), 2.4);
            self.gfx.icon(Font::Icons, if incoming { '\u{E896}' } else { '\u{E898}' }, x0 + 21.0, cy, 8.0, ink().a(a));
            let _ = name;
            self.gfx.text(&format!("{}%", (frac * 100.0).round() as i32), x0 + 40.0, 0.0, right - x0 - 46.0, h, 12.0, 600, accent().a(a), Align::Right);
        } else if st.media.playing {
            match &st.media.art {
                Some(img) => self.gfx.image(img, x0 + 10.0, cy - 10.5, 21.0, 21.0, 5.5, a),
                None => { self.gfx.rrect(x0 + 10.0, cy - 10.5, 21.0, 21.0, 5.5, fill().a(a * 2.0)); self.gfx.icon(Font::Icons, '\u{E8D6}', x0 + 20.5, cy, 10.0, grey().a(a)); }
            }
            let bars = 5;
            let sw = bars as f32 * 3.0 + (bars - 1) as f32 * 2.5;
            self.spectrum(st, right - sw - 2.0, cy, bars, 3.0, 2.5, 17.0, a);
        } else if let Some(pm) = st.phone_media.clone().filter(|m| m.playing && !st.media.active) {
            match &pm.art {
                Some(img) => self.gfx.image(img, x0 + 10.0, cy - 10.5, 21.0, 21.0, 5.5, a),
                None => { self.gfx.rrect(x0 + 10.0, cy - 10.5, 21.0, 21.0, 5.5, fill().a(a * 2.0)); self.gfx.icon(Font::Icons, '\u{E8D6}', x0 + 20.5, cy, 10.0, grey().a(a)); }
            }
            self.gfx.icon(Font::Icons, phone::GLYPH, right - 10.0, cy, 11.0, grey().a(a));
        } else if working {
            let pulse = 0.55 + 0.45 * (self.t * 3.0).sin();
            self.gfx.icon(Font::Symbol, '\u{2733}', x0 + 22.0, cy, 13.0, CLAUDE.a(a * pulse));
            for i in 0..3 {
                let p = ((self.t * 2.2 - i as f32 * 0.25).sin() * 0.5 + 0.5).powf(2.0);
                self.gfx.circle(right - 22.0 + i as f32 * 8.0, cy, 2.4, ink().a(a * (0.3 + 0.7 * p)));
            }
        } else if st.privacy.any() {
            let g = if !st.privacy.cam.is_empty() { '\u{E714}' } else { '\u{E720}' };
            self.gfx.icon(Font::Icons, g, x0 + 22.0, cy, 11.0, ink().a(a * 0.8));
        }
        self.hits.push(Hit { x: x0, y: 0.0, w, h, a: Action::BannerClick });
    }

    fn draw_hud(&mut self, st: &Snap, x0: f32, w: f32, h: f32, a: f32) {
        let cy = h / 2.0;
        let v = st.volume;
        let g = if st.muted || v < 0.005 { '\u{E74F}' } else if v < 0.34 { '\u{E993}' } else if v < 0.67 { '\u{E994}' } else { '\u{E995}' };
        self.gfx.icon(Font::Icons, g, x0 + 24.0, cy, 13.0, ink().a(a));
        let (bx, bw) = (x0 + 46.0, w - 46.0 - 58.0);
        self.gfx.rrect(bx, cy - 3.0, bw, 6.0, 3.0, ink().a(a * 0.18));
        let fill = if st.muted { 0.0 } else { v };
        self.gfx.rrect(bx, cy - 3.0, (bw * fill).max(6.0), 6.0, 3.0, ink().a(a * if st.muted { 0.0 } else { 1.0 }));
        let pct = if st.muted { "Muted".to_string() } else { format!("{}", (v * 100.0).round() as i32) };
        self.gfx.text(&pct, x0 + w - 52.0, 0.0, 36.0, h, 12.0, 600, grey().a(a), Align::Right);
        // click the pop-up for the per-app mixer
        self.hits.push(Hit { x: x0, y: 0.0, w, h, a: Action::OpenMixer });
    }

    fn draw_banner(&mut self, st: &Snap, x0: f32, w: f32, a: f32) {
        let Some(b) = st.banner.clone() else { return };
        let (tx, tw) = (x0 + 74.0, w - 74.0 - 22.0);
        match b {
            Banner::Notif(n) => {
                match &n.icon {
                    Some(img) => self.gfx.image(img, x0 + 20.0, 20.0, 40.0, 40.0, 9.0, a),
                    None => { self.gfx.rrect(x0 + 20.0, 20.0, 40.0, 40.0, 10.0, fill().a(a * 2.0)); self.gfx.icon(Font::Icons, '\u{EA8F}', x0 + 40.0, 40.0, 16.0, ink().a(a)); }
                }
                self.gfx.text(&n.app, tx, 13.0, tw - 40.0, 16.0, 11.5, 500, grey().a(a), Align::Left);
                self.gfx.text("now", tx, 13.0, tw, 16.0, 11.0, 500, grey2().a(a), Align::Right);
                self.gfx.text(&n.title, tx, 30.0, tw, 19.0, 13.5, 600, ink().a(a), Align::Left);
                self.gfx.text(&n.body, tx, 49.0, tw, 18.0, 12.5, 400, grey().a(a), Align::Left);
            }
            Banner::Phone(n) => {
                match &n.icon {
                    Some(img) => self.gfx.image(img, x0 + 20.0, 20.0, 40.0, 40.0, 9.0, a),
                    None => { self.gfx.rrect(x0 + 20.0, 20.0, 40.0, 40.0, 10.0, fill().a(a * 2.0)); self.gfx.icon(Font::Icons, phone::GLYPH, x0 + 40.0, 40.0, 16.0, ink().a(a)); }
                }
                self.gfx.circle(x0 + 56.0, 56.0, 8.0, ground().a(a));
                self.gfx.icon(Font::Icons, phone::GLYPH, x0 + 56.0, 56.0, 9.0, ink().a(a));
                self.gfx.text(&n.app, tx, 13.0, tw - 90.0, 16.0, 11.5, 500, grey().a(a), Align::Left);
                self.gfx.text(if n.reply_id.is_some() { "click to reply" } else { "now" }, tx, 13.0, tw, 16.0, 11.0, 500, grey2().a(a), Align::Right);
                self.gfx.text(&n.title, tx, 30.0, tw, 19.0, 13.5, 600, ink().a(a), Align::Left);
                self.gfx.text(&n.text.replace(['\n', '\r'], " "), tx, 49.0, tw, 18.0, 12.5, 400, grey().a(a), Align::Left);
            }
            Banner::Agent(g) => {
                self.gfx.circle(x0 + 40.0, 40.0, 20.0, CLAUDE.a(a * 0.18));
                self.gfx.icon(Font::Symbol, '\u{2733}', x0 + 40.0, 40.0, 17.0, CLAUDE.a(a));
                self.gfx.text(&format!("Claude Code \u{00B7} {}", g.project), tx, 13.0, tw, 16.0, 11.5, 500, grey().a(a), Align::Left);
                let title = match g.state { AgentState::Needs => "Needs your attention", _ => "Finished" };
                self.gfx.text(title, tx, 30.0, tw, 19.0, 13.5, 600, ink().a(a), Align::Left);
                self.gfx.text(&util::truncate(&g.msg, 90), tx, 49.0, tw, 18.0, 12.5, 400, grey().a(a), Align::Left);
            }
            Banner::Call(c) => {
                let ring = 0.6 + 0.4 * (self.t * 5.0).sin().abs();
                self.gfx.circle(x0 + 40.0, 40.0, 20.0, GREEN.a(a * 0.22 * ring));
                self.gfx.icon(Font::Icons, '\u{E717}', x0 + 40.0, 40.0, 16.0, GREEN.a(a));
                self.gfx.text("Incoming call", tx, 12.0, tw, 16.0, 11.5, 500, grey().a(a), Align::Left);
                self.gfx.text(&c.name, tx, 28.0, tw - 120.0, 19.0, 14.0, 600, ink().a(a), Align::Left);
                if c.name != c.number && !c.number.is_empty() { self.gfx.text(&c.number, tx, 49.0, tw - 120.0, 18.0, 11.5, 500, grey().a(a), Align::Left); }
                let (bw, bx) = (110.0, x0 + w - 24.0 - 110.0);
                if c.muted {
                    self.gfx.text("Ringer muted", bx, 28.0, bw, 24.0, 12.0, 600, grey().a(a), Align::Center);
                } else {
                    let k = self.button(Action::MuteRinger, bx, 28.0, bw, 26.0);
                    self.gfx.rrect(bx, 28.0, bw, 26.0, 13.0, ink().a(a * (0.12 + 0.08 * (k - 0.82).max(0.0) / 0.18)));
                    self.gfx.text("Mute ringer", bx, 28.0, bw, 26.0, 12.0, 600, ink().a(a), Align::Center);
                }
                return;
            }
            Banner::Update(v) => {
                self.gfx.circle(x0 + 40.0, 40.0, 20.0, accent().a(a * 0.2));
                self.gfx.icon(Font::Icons, '\u{E896}', x0 + 40.0, 40.0, 16.0, accent().a(a));
                self.gfx.text("Winotch", tx, 12.0, tw, 16.0, 11.5, 500, grey().a(a), Align::Left);
                self.gfx.text(&format!("Version {v} is available"), tx, 28.0, tw - 110.0, 19.0, 14.0, 600, ink().a(a), Align::Left);
                self.gfx.text("Installs in a few seconds", tx, 49.0, tw - 110.0, 18.0, 11.5, 500, grey().a(a), Align::Left);
                let (bw, bx) = (96.0, x0 + w - 24.0 - 96.0);
                let k = self.button(Action::UpdateNow, bx, 28.0, bw, 26.0);
                self.gfx.rrect(bx, 28.0, bw, 26.0, 13.0, accent().a(a * (0.85 + 0.15 * (k - 0.82).max(0.0) / 0.18)));
                self.gfx.text(if crate::update::installed() { "Update" } else { "Download" }, bx, 28.0, bw, 26.0, 12.0, 600, C(1.0, 1.0, 1.0, a), Align::Center);
                return;
            }
            Banner::Meeting(m) => {
                self.gfx.circle(x0 + 40.0, 40.0, 20.0, accent().a(a * 0.2));
                self.gfx.icon(Font::Icons, '\u{E8AA}', x0 + 40.0, 40.0, 16.0, accent().a(a));
                let now = util::unix_now() as i64;
                let when = if m.start > now + 30 { format!("Starts in {} min", (m.start - now + 59) / 60) } else { "Starting now".to_string() };
                self.gfx.text(&when, tx, 12.0, tw, 16.0, 11.5, 500, grey().a(a), Align::Left);
                self.gfx.text(&m.title, tx, 28.0, tw, 19.0, 13.5, 600, ink().a(a), Align::Left);
                self.hits.push(Hit { x: x0, y: 0.0, w, h: 80.0, a: Action::BannerClick });
                // buttons along the bottom
                let mut bx = tx;
                let rec = st.recording.is_some();
                let buttons: Vec<(Action, String, bool)> = [
                    m.link.clone().map(|l| (Action::Open(l), "Join".to_string(), true)),
                    Some((Action::Mic, if st.mic_muted { "Unmute mic".to_string() } else { "Mute mic".to_string() }, false)),
                    Some(if rec { (Action::NotesStop, "Stop notes".to_string(), false) } else { (Action::NotesStart, "Take notes".to_string(), false) }),
                ].into_iter().flatten().collect();
                for (act, label, primary) in buttons {
                    let bw = self.gfx.text_width(&label, 11.5, 600) + 22.0;
                    let k = self.button(act, bx, 50.0, bw, 22.0);
                    self.gfx.rrect(bx, 50.0, bw, 22.0, 11.0, if primary { accent().a(a * (0.8 + 0.2 * k)) } else { ink().a(a * (0.1 + 0.06 * (k - 0.82).max(0.0) / 0.18)) });
                    self.gfx.text(&label, bx, 50.0, bw, 22.0, 11.5, 600, (if primary { ONACC } else { ink() }).a(a), Align::Center);
                    bx += bw + 6.0;
                }
                return;
            }
            Banner::Info { glyph, title, body, open } => {
                let col = if open.is_some() { accent() } else { ORANGE };
                self.gfx.circle(x0 + 40.0, 40.0, 20.0, col.a(a * 0.2));
                self.gfx.icon(Font::Icons, glyph, x0 + 40.0, 40.0, 16.0, col.a(a));
                self.gfx.text(&title, tx, 19.0, tw, 20.0, 14.0, 600, ink().a(a), Align::Left);
                self.gfx.text(&body, tx, 41.0, tw, 18.0, 12.5, 400, grey().a(a), Align::Left);
            }
        }
        self.hits.push(Hit { x: x0, y: 0.0, w, h: 80.0, a: Action::BannerClick });
    }

    fn draw_expanded(&mut self, st: &Snap, x0: f32, w: f32, a: f32) {
        if self.cmd.is_some() { self.draw_command(x0, w, a); return; }
        // tab bar
        // five main tabs; "More" holds everything else behind a small switcher
        let in_more = MORE.contains(&self.tab);
        let more_target = if in_more { self.tab } else { self.more };
        let tabs = [(Tab::Home, '\u{E80F}'), (Tab::Alerts, '\u{EA8F}'), (Tab::Clipboard, '\u{E77F}'), (Tab::Agents, '\u{2733}'), (more_target, '\u{E80A}')];
        for (i, (t, g)) in tabs.iter().enumerate() {
            let is_more = i == 4;
            let x = x0 + 22.0 + i as f32 * 38.0;
            let k = self.button(Action::Tab(*t), x, 8.0, 32.0, 26.0);
            let active = if is_more { in_more } else { self.tab == *t };
            if active { self.gfx.rrect(x, 8.0, 32.0, 26.0, 9.0, ink().a(a * 0.13)); }
            let col = if active { ink() } else { grey().a(k) };
            let font = if *t == Tab::Agents && !is_more { Font::Symbol } else { Font::Icons };
            self.gfx.icon(font, *g, x + 16.0, 21.0, if *t == Tab::Agents && !is_more { 13.0 } else { 12.5 }, col.a(a));
            let (badge, bc) = if is_more {
                (st.timer.is_some() || st.focus, st.timer.as_ref().map(|t| phase_color(t.phase)).unwrap_or(PURPLE))
            } else {
                match t {
                    Tab::Alerts => (!st.notifs.is_empty() || !st.phone_notifs.is_empty(), RED),
                    Tab::Agents => (st.approvals.iter().any(|a| a.blocking()) || st.agents.iter().any(|g| g.state == AgentState::Needs), ORANGE),
                    _ => (false, ORANGE),
                }
            };
            if badge { self.gfx.circle(x + 26.0, 12.0, 3.2, bc.a(a)); }
        }
        if in_more {
            // segmented switcher for the More sections
            let mut x = x0 + 22.0 + 5.0 * 38.0 + 14.0;
            self.gfx.line(x - 8.0, 13.0, x - 8.0, 29.0, ink().a(a * 0.12), 1.0);
            for (t, label) in MORE.iter().zip(MORE_LABELS) {
                let tw = self.gfx.text_width(label, 11.5, 600) + 18.0;
                let k = self.button(Action::Tab(*t), x, 9.0, tw, 24.0);
                let active = self.tab == *t;
                if active { self.gfx.rrect(x, 9.0, tw, 24.0, 12.0, ink().a(a * 0.13)); }
                self.gfx.text(label, x, 9.0, tw, 24.0, 11.5, 600, (if active { ink() } else { grey().a(k) }).a(a), Align::Center);
                x += tw + 2.0;
            }
        }
        let now = util::local_now();
        // settings gear at the far right of the header
        let gx = x0 + w - 24.0 - 26.0;
        let k = self.button(Action::Settings, gx, 8.0, 26.0, 26.0);
        if k > 0.9 { self.gfx.rrect(gx, 8.0, 26.0, 26.0, 9.0, ink().a(a * 0.1)); }
        self.gfx.icon(Font::Icons, '\u{E713}', gx + 13.0, 21.0, 12.0, grey().a(a * (0.7 + 0.3 * k)));
        let right = self.privacy_dots(st, gx - 6.0, 21.0, a);
        // the More switcher needs the room
        if !in_more {
        let stamp = format!("{} {}", &util::WEEKDAYS[now.wDayOfWeek as usize][..3], util::clock12(now.wHour, now.wMinute));
        self.gfx.text(&stamp, x0 + w - 220.0, 8.0, right - (x0 + w - 220.0) - 4.0, 26.0, 12.5, 500, grey().a(a), Align::Right);
        }

        match self.tab {
            Tab::Home => self.tab_home(st, x0, w, a),
            Tab::Alerts => self.tab_alerts(st, x0, w, a),
            Tab::Shelf => self.tab_shelf(st, x0, w, a),
            Tab::Clipboard => self.tab_clipboard(st, x0, w, a),
            Tab::Timer => self.tab_timer(st, x0, w, a),
            Tab::Stats => self.tab_stats(st, x0, w, a),
            Tab::Mirror => self.tab_mirror(st, x0, w, a),
            Tab::Agents => self.tab_agents(st, x0, w, a),
            Tab::Controls => self.tab_controls(st, x0, w, a),
            Tab::Theme => self.tab_theme(x0, w, a),
            Tab::Phone => self.tab_phone(st, x0, w, a),
        }
    }

    fn tab_phone(&mut self, st: &Snap, x0: f32, w: f32, a: f32) {
        let (lx, lw) = (x0 + 24.0, 300.0);
        let pill = |s: &mut Self, act: Action, x: f32, y: f32, bw: f32, label: &str, primary: bool| {
            let k = s.button(act, x, y, bw, 28.0);
            if primary { s.gfx.rrect(x, y, bw, 28.0, 14.0, accent().a(a * (0.75 + 0.25 * k))); }
            else { s.gfx.rrect(x, y, bw, 28.0, 14.0, ink().a(a * (0.08 + 0.06 * (k - 0.82).max(0.0) / 0.18))); }
            s.gfx.text(label, x, y, bw, 28.0, 12.0, 600, (if primary { ONACC } else { ink() }).a(a), Align::Center);
        };
        if !settings::PHONE_LINK.load(std::sync::atomic::Ordering::Relaxed) {
            // off until asked for: it opens network ports
            self.gfx.icon(Font::Icons, phone::GLYPH, lx + 26.0, 84.0, 30.0, ink().a(a));
            self.gfx.text("Link your Android phone", lx + 64.0, 58.0, 500.0, 22.0, 16.0, 600, ink().a(a), Align::Left);
            self.gfx.text("Notifications with replies, files, links, clipboard and music, both ways", lx + 64.0, 82.0, 560.0, 18.0, 12.0, 500, grey().a(a), Align::Left);
            let lines = [
                "Works with the free KDE Connect app, over your own Wi-Fi (or Tailscale). Nothing goes through the internet.",
                "Turning it on lets Winotch listen on your local network (ports 1714\u{2013}1764). Windows may ask you to allow",
                "it on private networks. Only a phone you pair can send or read anything.",
            ];
            for (i, s) in lines.iter().enumerate() { self.gfx.text(s, lx + 8.0, 118.0 + i as f32 * 20.0, w - 64.0, 18.0, 11.5, 500, grey().a(a), Align::Left); }
            pill(self, Action::PhoneEnable, lx + 8.0, 190.0, 170.0, "Turn on phone link", true);
            return;
        }
        if let Some(err) = &st.phone_error {
            self.gfx.icon(Font::Icons, '\u{E7BA}', x0 + w / 2.0, 100.0, 22.0, ORANGE.a(a));
            self.gfx.text("Phone link unavailable", x0, 124.0, w, 22.0, 15.0, 600, ink().a(a), Align::Center);
            self.gfx.text(err, x0, 148.0, w, 18.0, 12.0, 400, grey().a(a), Align::Center);
            return;
        }
        // a phone asking to pair comes first
        if let Some(ph) = st.phones.iter().find(|p| matches!(p.pairing, state::Pairing::Incoming(_))).cloned() {
            let state::Pairing::Incoming(code) = &ph.pairing else { return };
            self.gfx.rrect(x0 + 18.0, 44.0, w - 36.0, 170.0, 18.0, fill().a(a));
            self.gfx.icon(Font::Icons, phone::GLYPH, x0 + 60.0, 92.0, 30.0, ink().a(a));
            self.gfx.text(&format!("{} wants to pair", ph.name), x0 + 100.0, 62.0, w - 140.0, 24.0, 16.0, 600, ink().a(a), Align::Left);
            self.gfx.text("Check that your phone shows the same code, then accept", x0 + 100.0, 88.0, w - 140.0, 18.0, 12.0, 400, grey().a(a), Align::Left);
            let spaced: String = code.chars().map(|c| c.to_string()).collect::<Vec<_>>().join(" ");
            self.gfx.text(&spaced, x0 + 100.0, 112.0, 300.0, 40.0, 26.0, 700, accent().a(a), Align::Left);
            pill(self, Action::PhoneReject(ph.id.clone()), x0 + w - 36.0 - 220.0, 170.0, 100.0, "Reject", false);
            pill(self, Action::PhoneAccept(ph.id.clone()), x0 + w - 36.0 - 110.0, 170.0, 110.0, "Accept", true);
            return;
        }
        let paired: Vec<state::Phone> = st.phones.iter().filter(|p| p.paired).cloned().collect();
        let others: Vec<state::Phone> = st.phones.iter().filter(|p| !p.paired).cloned().collect();
        if let Some(ph) = paired.iter().find(|p| p.connected).or(paired.first()).cloned() {
            if self.messages { self.draw_messages(st, &ph, x0, w, a); return; }
            // the phone card
            self.gfx.rrect(lx - 6.0, 44.0, lw + 12.0, 178.0, 18.0, fill().a(a));
            self.gfx.circle(lx + 30.0, 82.0, 24.0, (if ph.connected { accent() } else { ink() }).a(a * if ph.connected { 0.2 } else { 0.1 }));
            self.gfx.icon(Font::Icons, if ph.tablet { '\u{E70A}' } else { phone::GLYPH }, lx + 30.0, 82.0, 20.0, ink().a(a));
            self.gfx.text(&ph.name, lx + 66.0, 62.0, lw - 70.0, 20.0, 15.0, 600, ink().a(a), Align::Left);
            let status = match (ph.connected, ph.battery) {
                (true, Some((b, ch))) => format!("Connected \u{00B7} {b}%{}", if ch { " charging" } else { "" }),
                (true, None) => "Connected".to_string(),
                (false, _) => "Not connected \u{2014} open KDE Connect on the phone".to_string(),
            };
            self.gfx.text(&status, lx + 66.0, 84.0, lw - 70.0, 18.0, 12.0, 500, (if ph.connected { GREEN } else { grey() }).a(a), Align::Left);
            if ph.connected {
                pill(self, Action::PhoneClip, lx + 6.0, 120.0, 140.0, "Send clipboard", true);
                pill(self, Action::PhoneRing, lx + 152.0, 120.0, 140.0, "Ring phone", false);
                // auto clipboard switch
                let on = phone::CLIP_SYNC.load(std::sync::atomic::Ordering::Relaxed);
                let k = self.button(Action::PhoneClipSync, lx + 6.0, 158.0, lw - 12.0, 26.0);
                self.gfx.text("Send my copies to the phone automatically", lx + 8.0, 158.0, lw - 60.0, 26.0, 12.0, 500, ink().a(a * (0.7 + 0.3 * k)), Align::Left);
                let (sx, sy) = (lx + lw - 44.0, 163.0);
                self.gfx.rrect(sx, sy, 34.0, 18.0, 9.0, (if on { GREEN } else { ink().a(0.2) }).a(a));
                self.gfx.circle(if on { sx + 25.0 } else { sx + 9.0 }, sy + 9.0, 7.0, C(1.0, 1.0, 1.0, a));
            }
            let k = self.button(Action::PhoneUnpair(ph.id.clone()), lx + 6.0, 192.0, 70.0, 22.0);
            self.gfx.text("Unpair", lx + 8.0, 192.0, 70.0, 22.0, 11.5, 500, grey().a(a * k), Align::Left);
            if phone::CALLS_TEXTS.load(std::sync::atomic::Ordering::Relaxed) {
                let unread = st.sms_threads.iter().filter(|t| !t.last.read && !t.last.outgoing).count();
                let label = if unread > 0 { format!("Messages ({unread}) \u{203A}") } else { "Messages \u{203A}".to_string() };
                let k = self.button(Action::PhoneView(true), lx + lw - 150.0, 190.0, 146.0, 26.0);
                self.gfx.text(&label, lx + lw - 150.0, 190.0, 140.0, 26.0, 12.0, 600, accent().a(a * (0.8 + 0.2 * k)), Align::Right);
            }
            // send zone + transfers
            let (zx, zw) = (lx + lw + 24.0, x0 + w - 24.0 - (lx + lw + 24.0));
            let dropping = shelf::DROP_HOVER.load(std::sync::atomic::Ordering::Relaxed) && ph.connected;
            self.gfx.rrect(zx, 44.0, zw, 178.0, 18.0, (if dropping { accent() } else { ink() }).a(a * if dropping { 0.14 } else { 0.04 }));
            self.gfx.rrect_stroke(zx + 0.5, 44.5, zw - 1.0, 177.0, 18.0, (if dropping { accent() } else { ink() }).a(a * if dropping { 0.9 } else { 0.16 }), 1.5);
            if st.transfers.is_empty() {
                self.gfx.icon(Font::Icons, '\u{E898}', zx + zw / 2.0, 104.0, 22.0, (if dropping { accent() } else { grey() }).a(a));
                let title = if !ph.connected { "Connect the phone to send files".to_string() } else if dropping { format!("Drop to send to {}", ph.name) } else { "Drop files here to send them".to_string() };
                self.gfx.text(&title, zx, 128.0, zw, 20.0, 13.5, 600, ink().a(a), Align::Center);
                self.gfx.text("Files from the phone land in Downloads", zx, 150.0, zw, 18.0, 11.5, 400, grey().a(a), Align::Center);
            } else {
                let mut y = 60.0;
                for (name, done, total, incoming) in st.transfers.iter().take(4) {
                    let frac = if *total > 0 { *done as f32 / *total as f32 } else { 0.0 };
                    self.gfx.icon(Font::Icons, if *incoming { '\u{E896}' } else { '\u{E898}' }, zx + 22.0, y + 12.0, 11.0, ink().a(a));
                    self.gfx.text(name, zx + 40.0, y, zw - 100.0, 20.0, 12.5, 500, ink().a(a), Align::Left);
                    self.gfx.text(&format!("{}%", (frac * 100.0).round() as i32), zx + zw - 60.0, y, 44.0, 20.0, 11.5, 600, grey().a(a), Align::Right);
                    self.gfx.rrect(zx + 40.0, y + 24.0, zw - 56.0, 4.0, 2.0, ink().a(a * 0.15));
                    self.gfx.rrect(zx + 40.0, y + 24.0, ((zw - 56.0) * frac).max(4.0), 4.0, 2.0, accent().a(a));
                    y += 40.0;
                }
            }
            let _ = others;
            return;
        }
        // nothing paired yet: devices on the network, or how to start
        if !others.is_empty() {
            self.gfx.text("Phones on your network", lx, 44.0, w - 48.0, 20.0, 14.0, 600, ink().a(a), Align::Left);
            let mut y = 72.0;
            for ph in others.iter().take(3) {
                self.gfx.rrect(lx - 6.0, y, w - 36.0, 44.0, 14.0, fill().a(a));
                self.gfx.icon(Font::Icons, if ph.tablet { '\u{E70A}' } else { phone::GLYPH }, lx + 16.0, y + 22.0, 15.0, ink().a(a));
                self.gfx.text(&ph.name, lx + 40.0, y, 300.0, 44.0, 13.5, 600, ink().a(a), Align::Left);
                if ph.pairing == state::Pairing::Requested {
                    self.gfx.text("Accept on the phone\u{2026}", x0 + w - 260.0, y, 220.0, 44.0, 12.0, 500, grey().a(a), Align::Right);
                } else {
                    pill(self, Action::PhonePair(ph.id.clone()), x0 + w - 36.0 - 90.0, y + 8.0, 84.0, "Pair", true);
                }
                y += 50.0;
            }
            return;
        }
        self.gfx.icon(Font::Icons, phone::GLYPH, lx + 26.0, 84.0, 30.0, ink().a(a));
        self.gfx.text("Link your Android phone", lx + 64.0, 58.0, 500.0, 22.0, 16.0, 600, ink().a(a), Align::Left);
        self.gfx.text(&format!("This PC shows up as \u{201C}{}\u{201D}", kdc::my_name()), lx + 64.0, 82.0, 500.0, 18.0, 12.0, 500, grey().a(a), Align::Left);
        let steps = [
            "1   Install the free \u{201C}KDE Connect\u{201D} app from the Play Store",
            "2   Be on the same Wi-Fi as this PC (or Tailscale: in the app, add this PC by IP)",
            "3   Open the app, tap this PC and choose Request pairing, then accept here",
        ];
        for (i, s) in steps.iter().enumerate() {
            self.gfx.text(s, lx + 8.0, 122.0 + i as f32 * 26.0, w - 64.0, 20.0, 12.5, 500, ink().a(a * 0.85), Align::Left);
        }
        let ips = kdc::local_ips();
        if !ips.is_empty() { self.gfx.text(&format!("This PC's address: {}", ips.join("  \u{00B7}  ")), lx + 8.0, 204.0, w - 64.0, 18.0, 11.5, 500, grey2().a(a), Align::Left); }
    }

    /// Greedy word wrap into at most `max` lines (the last one trimmed with an ellipsis by the renderer).
    fn wrap(&mut self, s: &str, size: f32, weight: u32, width: f32, max: usize) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        let mut cur = String::new();
        for word in s.split_whitespace() {
            let next = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
            if self.gfx.text_width(&next, size, weight) <= width || cur.is_empty() { cur = next; }
            else {
                lines.push(std::mem::take(&mut cur));
                if lines.len() == max { break; }
                cur = word.to_string();
            }
        }
        if lines.len() < max && !cur.is_empty() { lines.push(cur); }
        else if lines.len() == max && !cur.is_empty() { if let Some(l) = lines.last_mut() { l.push_str(" \u{2026}"); } }
        lines
    }

    fn draw_messages(&mut self, st: &Snap, ph: &state::Phone, x0: f32, w: f32, a: f32) {
        let (lx, lw) = (x0 + 20.0, 236.0);
        // header
        let k = self.button(Action::PhoneView(false), lx, 40.0, 90.0, 26.0);
        self.gfx.text("\u{2039} Phone", lx + 2.0, 40.0, 90.0, 26.0, 12.5, 600, accent().a(a * (0.8 + 0.2 * k)), Align::Left);
        let k = self.button(Action::SmsNew, lx + lw - 70.0, 40.0, 70.0, 26.0);
        self.gfx.rrect(lx + lw - 70.0, 41.0, 70.0, 24.0, 12.0, ink().a(a * (0.08 + 0.06 * (k - 0.82).max(0.0) / 0.18)));
        self.gfx.text("New", lx + lw - 70.0, 41.0, 70.0, 24.0, 12.0, 600, ink().a(a), Align::Center);
        if !ph.connected {
            self.gfx.text("Connect the phone to see your messages", x0, 140.0, w, 20.0, 13.0, 500, grey().a(a), Align::Center);
            return;
        }
        // conversation list
        let mut y = 72.0;
        if st.sms_threads.is_empty() {
            self.gfx.text("No conversations yet", lx, y + 10.0, lw, 18.0, 12.5, 600, ink().a(a * 0.8), Align::Left);
            self.gfx.text("Allow SMS access in KDE Connect", lx, y + 30.0, lw, 16.0, 11.0, 500, grey().a(a), Align::Left);
            self.gfx.text("on the phone (Messages plugin)", lx, y + 46.0, lw, 16.0, 11.0, 500, grey().a(a), Align::Left);
        }
        for t in st.sms_threads.iter().take(6) {
            let sel = self.sms_thread == Some(t.id);
            let k = self.button(Action::SmsOpen(t.id), lx - 6.0, y, lw + 6.0, 34.0);
            if sel { self.gfx.rrect(lx - 6.0, y, lw + 6.0, 34.0, 10.0, accent().a(a * 0.2)); }
            else if k > 0.9 { self.gfx.rrect(lx - 6.0, y, lw + 6.0, 34.0, 10.0, ink().a(a * 0.06)); }
            let unread = !t.last.read && !t.last.outgoing;
            if unread { self.gfx.circle(lx + 1.0, y + 11.0, 3.0, accent().a(a)); }
            self.gfx.text(&t.name, lx + 8.0, y + 1.0, lw - 70.0, 17.0, 12.5, if unread { 700 } else { 600 }, ink().a(a), Align::Left);
            self.gfx.text(&util::ago(t.last.date.max(0) as u64 / 1000), lx + lw - 66.0, y + 1.0, 60.0, 17.0, 10.5, 500, grey().a(a), Align::Right);
            let prefix = if t.last.outgoing { "You: " } else { "" };
            self.gfx.text(&format!("{prefix}{}", t.last.body.replace('\n', " ")), lx + 8.0, y + 17.0, lw - 14.0, 15.0, 11.0, 500, grey().a(a), Align::Left);
            y += 37.0;
        }
        // conversation
        let (cx, cw) = (lx + lw + 18.0, x0 + w - 20.0 - (lx + lw + 18.0));
        self.gfx.line(cx - 9.0, 44.0, cx - 9.0, 286.0, ink().a(a * 0.1), 1.0);
        let field_y = 256.0;
        match self.sms_thread {
            None => {
                // new message
                self.gfx.text("New message", cx, 40.0, cw, 26.0, 13.5, 600, ink().a(a), Align::Left);
                match self.sms_to.clone() {
                    None => {
                        self.text_field(Field::SmsTo, cx, 72.0, cw, 32.0, "To: a name or a number, then Enter", a);
                        let q: String = self.input.as_ref().filter(|i| i.field == Field::SmsTo).map(|i| i.text.iter().collect()).unwrap_or_default();
                        let mut yy = 112.0;
                        for (name, num) in phone::find_contacts(&q, 4) {
                            let k = self.button(Action::SmsTo(num.clone()), cx, yy, cw, 30.0);
                            if k > 0.9 { self.gfx.rrect(cx, yy, cw, 30.0, 10.0, ink().a(a * 0.07)); }
                            self.gfx.text(&name, cx + 12.0, yy, cw - 140.0, 30.0, 12.5, 600, ink().a(a), Align::Left);
                            self.gfx.text(&num, cx + cw - 130.0, yy, 118.0, 30.0, 11.5, 500, grey().a(a), Align::Right);
                            yy += 32.0;
                        }
                    }
                    Some(num) => {
                        self.gfx.text(&format!("To {} ({num})", phone::contact_name(&num)), cx, 72.0, cw, 20.0, 12.5, 500, grey().a(a), Align::Left);
                        self.text_field(Field::Sms(0), cx, field_y, cw, 32.0, "Text message, then Enter to send", a);
                    }
                }
            }
            Some(id) => {
                let name = st.sms_threads.iter().find(|t| t.id == id).map(|t| t.name.clone()).unwrap_or_default();
                self.gfx.text(&name, cx, 40.0, cw, 26.0, 13.5, 600, ink().a(a), Align::Left);
                // newest at the bottom, filling upwards
                let msgs = st.sms.get(&id).cloned().unwrap_or_default();
                let mut bottom = field_y - 8.0;
                let maxw = cw * 0.72;
                for m in msgs.iter().rev() {
                    let lines = self.wrap(&m.body, 12.0, 500, maxw - 20.0, 3);
                    if lines.is_empty() { continue; }
                    let bh = 10.0 + lines.len() as f32 * 16.0;
                    if bottom - bh < 70.0 { break; }
                    let tw = lines.iter().map(|l| self.gfx.text_width(l, 12.0, 500)).fold(0.0, f32::max) + 20.0;
                    let bx = if m.outgoing { cx + cw - tw } else { cx };
                    let top = bottom - bh;
                    self.gfx.rrect(bx, top, tw, bh, 12.0, if m.outgoing { accent().a(a * 0.85) } else { ink().a(a * 0.1) });
                    for (i, l) in lines.iter().enumerate() {
                        self.gfx.text(l, bx + 10.0, top + 5.0 + i as f32 * 16.0, tw - 16.0, 16.0, 12.0, 500, (if m.outgoing { ONACC } else { ink() }).a(a), Align::Left);
                    }
                    bottom = top - 6.0;
                }
                if msgs.is_empty() { self.gfx.text("Loading\u{2026}", cx, 140.0, cw, 20.0, 12.0, 500, grey().a(a), Align::Center); }
                self.text_field(Field::Sms(id), cx, field_y, cw, 32.0, &format!("Message {name}"), a);
            }
        }
    }

    fn tab_theme(&mut self, x0: f32, w: f32, a: f32) {
        let chosen = theme::chosen();
        self.gfx.text("Appearance", x0 + 24.0, 42.0, 300.0, 20.0, 14.0, 600, ink().a(a), Align::Left);
        let (cw, ch, gap) = (100.0, 78.0, 8.0);
        let left = x0 + (w - (6.0 * cw + 5.0 * gap)) / 2.0;
        let scenery = C::rgb(38, 120, 116);
        for (i, (t, name)) in theme::THEMES.iter().enumerate() {
            let x = left + i as f32 * (cw + gap);
            let y = 68.0;
            let k = self.button(Action::SetTheme(*t), x, y, cw, ch + 22.0);
            // preview: a bit of "wallpaper" with a mini notch in that theme
            self.gfx.rrect(x, y, cw, ch, 14.0, scenery.a(a));
            self.gfx.circle(x + cw * 0.72, y + ch * 0.62, 16.0, C::rgb(240, 200, 140).a(a * 0.8));
            self.gfx.rrect(x + 10.0, y + ch * 0.55, cw * 0.4, 10.0, 5.0, C::rgb(20, 70, 70).a(a));
            let (nw, nh) = (cw * 0.62, 24.0);
            let nx = x + (cw - nw) / 2.0;
            let (fillc, border, light) = match t {
                theme::Theme::Dark => (C(0.0, 0.0, 0.0, 1.0), None, false),
                theme::Theme::Light => (C::rgb(246, 246, 248), Some(C(0.0, 0.0, 0.0, 0.1)), true),
                theme::Theme::Translucent => (C(0.0, 0.0, 0.0, 0.62), Some(C(1.0, 1.0, 1.0, 0.12)), false),
                theme::Theme::Glass => (C(0.25, 0.32, 0.34, 0.82), Some(C(1.0, 1.0, 1.0, 0.3)), false),
                theme::Theme::Frost => (C(0.9, 0.94, 0.95, 0.85), Some(C(1.0, 1.0, 1.0, 0.8)), true),
                theme::Theme::Auto => (C(0.0, 0.0, 0.0, 1.0), None, false),
            };
            self.gfx.rrect(nx, y, nw, nh, 9.0, fillc.a(a));
            if *t == theme::Theme::Auto {
                self.gfx.push_clip(nx + nw / 2.0, y, nw / 2.0, nh);
                self.gfx.rrect(nx, y, nw, nh, 9.0, C::rgb(246, 246, 248).a(a));
                self.gfx.pop_clip();
            }
            if let Some(b) = border { self.gfx.rrect_stroke(nx, y, nw, nh, 9.0, b.a(a), 1.0); }
            let dot = if light { C::rgb(29, 29, 31) } else { C(1.0, 1.0, 1.0, 1.0) };
            for j in 0..3 { self.gfx.rrect(nx + 12.0 + j as f32 * 6.0, y + 8.0 + (j % 2) as f32 * 2.0, 3.0, 8.0 - (j % 2) as f32 * 4.0, 1.5, dot.a(a * 0.9)); }
            if chosen == *t { self.gfx.rrect_stroke(x - 3.0, y - 3.0, cw + 6.0, ch + 6.0, 16.0, accent().a(a), 2.0); }
            else if k >= 1.0 { self.gfx.rrect_stroke(x - 3.0, y - 3.0, cw + 6.0, ch + 6.0, 16.0, ink().a(a * 0.2), 1.5); }
            self.gfx.text(name, x, y + ch + 4.0, cw, 18.0, 12.0, if chosen == *t { 600 } else { 500 }, (if chosen == *t { ink() } else { grey() }).a(a), Align::Center);
        }
        // accent colours
        let ay = 186.0;
        self.gfx.text("Accent", x0 + 24.0, ay, 100.0, 24.0, 12.5, 600, grey().a(a), Align::Left);
        for (i, (name, c)) in theme::ACCENTS.iter().enumerate() {
            let cx = x0 + 110.0 + i as f32 * 34.0;
            let k = self.button(Action::SetAccent(i), cx - 14.0, ay - 2.0, 28.0, 28.0);
            self.gfx.circle(cx, ay + 12.0, 10.0, c.a(a));
            if theme::accent_index() == i { self.gfx.ring(cx, ay + 12.0, 13.5, ink().a(a * 0.9), 2.0); }
            else if k >= 1.0 { self.gfx.ring(cx, ay + 12.0, 13.5, ink().a(a * 0.25), 1.5); }
            let _ = name;
        }
        let note = match theme::current() {
            theme::Theme::Glass | theme::Theme::Frost => "Blurs whatever is behind the notch",
            theme::Theme::Translucent => "See-through, no blur",
            _ if chosen == theme::Theme::Auto => "Follows Windows light / dark mode",
            _ => "",
        };
        self.gfx.text(note, x0 + 340.0, ay, w - 364.0, 24.0, 12.0, 500, grey2().a(a), Align::Right);
    }

    fn tab_home(&mut self, st: &Snap, x0: f32, _w: f32, a: f32) {
        let m = &st.media;
        let (ax, ay, asz) = (x0 + 24.0, 48.0, 96.0);
        let tx = ax + asz + 16.0;
        let tw = x0 + 432.0 - tx;
        if m.active {
            match &m.art {
                Some(img) => self.gfx.image(img, ax, ay, asz, asz, 16.0, a),
                None => { self.gfx.rrect(ax, ay, asz, asz, 16.0, fill().a(a * 1.6)); self.gfx.icon(Font::Icons, '\u{E8D6}', ax + asz / 2.0, ay + asz / 2.0, 28.0, grey2().a(a)); }
            }
            self.gfx.text(&m.title, tx, 50.0, tw - 38.0, 20.0, 15.5, 600, ink().a(a), Align::Left);
            self.gfx.text(&m.artist, tx, 71.0, tw - 38.0, 18.0, 13.0, 400, grey().a(a), Align::Left);
            self.spectrum(st, tx + tw - 30.0, 60.0, 5, 3.0, 2.5, 18.0, a);
            match m.lyric_line() {
                Some(l) => self.gfx.text(&l, tx, 92.0, tw, 18.0, 12.5, 500, ink().a(a * 0.8), Align::Left),
                None => self.gfx.text(&m.app, tx, 92.0, tw, 18.0, 11.5, 500, grey2().a(a), Align::Left),
            }
            // scrubber
            let (sy, sw) = (122.0, tw);
            let frac = match self.drag { Some((Action::Seek, f)) => f as f64, _ => if m.dur > 0.0 { m.position_now() / m.dur } else { 0.0 } };
            let hot = m.can_seek && m.dur > 0.0 && self.hot(tx - 4.0, sy - 8.0, sw + 8.0, 20.0);
            let th = if hot || matches!(self.drag, Some((Action::Seek, _))) { 6.0 } else { 4.0 };
            self.gfx.rrect(tx, sy - th / 2.0, sw, th, th / 2.0, ink().a(a * 0.2));
            self.gfx.rrect(tx, sy - th / 2.0, (sw * frac as f32).max(th), th, th / 2.0, ink().a(a * if m.dur > 0.0 { 0.9 } else { 0.0 }));
            if m.can_seek && m.dur > 0.0 { self.hits.push(Hit { x: tx, y: sy - 9.0, w: sw, h: 18.0, a: Action::Seek }); }
            let shown_pos = if let Some((Action::Seek, f)) = self.drag { f as f64 * m.dur } else { m.position_now() };
            if m.dur > 0.0 {
                self.gfx.text(&util::mmss(shown_pos), tx, 129.0, 60.0, 14.0, 10.5, 500, grey().a(a), Align::Left);
                self.gfx.text(&format!("-{}", util::mmss(m.dur - shown_pos)), tx + sw - 60.0, 129.0, 60.0, 14.0, 10.5, 500, grey().a(a), Align::Right);
            }
            // controls
            let cy = 168.0;
            let ccx = tx + sw / 2.0;
            let shuffle_on = m.shuffle.unwrap_or(false);
            let rep = m.repeat.unwrap_or(0);
            let items: [(Action, char, f32, f32, C); 5] = [
                (Action::Shuffle, '\u{E8B1}', -100.0, 13.0, if shuffle_on { ink() } else { grey2() }),
                (Action::Prev, '\u{E892}', -50.0, 17.0, ink()),
                (Action::Toggle, if m.playing { '\u{E769}' } else { '\u{E768}' }, 0.0, 24.0, ink()),
                (Action::Next, '\u{E893}', 50.0, 17.0, ink()),
                (Action::Repeat, if rep == 1 { '\u{E8ED}' } else { '\u{E8EE}' }, 100.0, 13.0, if rep > 0 { ink() } else { grey2() }),
            ];
            for (act, g, dx, size, col) in items {
                let enabled = match act { Action::Shuffle => m.shuffle.is_some(), Action::Repeat => m.repeat.is_some(), _ => true };
                let k = self.button(act, ccx + dx - 20.0, cy - 18.0, 40.0, 36.0);
                self.gfx.icon(Font::Icons, g, ccx + dx, cy, size, col.a(a * k * if enabled { 1.0 } else { 0.35 }));
            }
        } else if let Some(pm) = st.phone_media.clone() {
            // nothing on the PC: show (and control) what the phone is playing
            match &pm.art {
                Some(img) => self.gfx.image(img, ax, ay, asz, asz, 16.0, a),
                None => { self.gfx.rrect(ax, ay, asz, asz, 16.0, fill().a(a * 1.6)); self.gfx.icon(Font::Icons, '\u{E8D6}', ax + asz / 2.0, ay + asz / 2.0, 28.0, grey2().a(a)); }
            }
            self.gfx.circle(ax + asz - 6.0, ay + asz - 6.0, 13.0, ground().a(a));
            self.gfx.icon(Font::Icons, phone::GLYPH, ax + asz - 6.0, ay + asz - 6.0, 12.0, ink().a(a));
            self.gfx.text(&pm.title, tx, 50.0, tw, 20.0, 15.5, 600, ink().a(a), Align::Left);
            self.gfx.text(&pm.artist, tx, 71.0, tw, 18.0, 13.0, 400, grey().a(a), Align::Left);
            let src = st.phones.iter().find(|p| p.id == pm.device).map(|p| p.name.clone()).unwrap_or_default();
            self.gfx.text(&format!("Playing on {src}"), tx, 92.0, tw, 18.0, 11.5, 500, grey2().a(a), Align::Left);
            let (sy, sw) = (122.0, tw);
            let frac = if pm.len > 0.0 { (pm.position_now() / pm.len) as f32 } else { 0.0 };
            self.gfx.rrect(tx, sy - 2.0, sw, 4.0, 2.0, ink().a(a * 0.2));
            if pm.len > 0.0 {
                self.gfx.rrect(tx, sy - 2.0, (sw * frac).max(4.0), 4.0, 2.0, ink().a(a * 0.9));
                self.gfx.text(&util::mmss(pm.position_now()), tx, 129.0, 60.0, 14.0, 10.5, 500, grey().a(a), Align::Left);
                self.gfx.text(&format!("-{}", util::mmss(pm.len - pm.position_now())), tx + sw - 60.0, 129.0, 60.0, 14.0, 10.5, 500, grey().a(a), Align::Right);
            }
            let (cy, ccx) = (168.0, tx + sw / 2.0);
            let items: [(&'static str, char, f32, f32); 3] = [("Previous", '\u{E892}', -50.0, 17.0), ("PlayPause", if pm.playing { '\u{E769}' } else { '\u{E768}' }, 0.0, 24.0), ("Next", '\u{E893}', 50.0, 17.0)];
            for (act, g, dx, size) in items {
                let k = self.button(Action::PhoneMedia(act), ccx + dx - 20.0, cy - 18.0, 40.0, 36.0);
                self.gfx.icon(Font::Icons, g, ccx + dx, cy, size, ink().a(a * k));
            }
        } else {
            self.gfx.rrect(ax, ay, asz, asz, 16.0, fill().a(a * 1.6));
            self.gfx.icon(Font::Icons, '\u{E8D6}', ax + asz / 2.0, ay + asz / 2.0, 28.0, grey2().a(a));
            self.gfx.text("Nothing playing", tx, 70.0, tw, 22.0, 15.5, 600, ink().a(a * 0.9), Align::Left);
            self.gfx.text("Play something in Spotify, a browser or any media app", tx, 93.0, tw, 18.0, 12.0, 400, grey().a(a), Align::Left);
        }

        // calendar
        let (cx0, cw) = (x0 + 460.0, 216.0);
        self.gfx.line(cx0 - 14.0, 52.0, cx0 - 14.0, 184.0, ink().a(a * 0.08), 1.0);
        let now = util::local_now();
        self.gfx.text(util::MONTHS[now.wMonth as usize - 1], cx0, 44.0, cw, 20.0, 15.0, 600, ink().a(a), Align::Left);
        let today_ft = util::now_filetime();
        let wd = now.wDayOfWeek as i64;
        let cell = cw / 7.0;
        for i in 0..7i64 {
            let d = util::local_from_filetime(today_ft + (i - wd) * 864_000_000_000);
            let x = cx0 + i as f32 * cell;
            let is_today = i == wd;
            self.gfx.text(&["S", "M", "T", "W", "T", "F", "S"][i as usize], x, 68.0, cell, 14.0, 10.5, 600, grey2().a(a), Align::Center);
            if is_today { self.gfx.circle(x + cell / 2.0, 93.0, 12.0, RED.a(a)); }
            self.gfx.text(&d.wDay.to_string(), x, 84.0, cell, 18.0, 13.0, if is_today { 700 } else { 500 }, (if is_today { ONACC } else { ink().a(0.85) }).a(a), Align::Center);
        }
        // weather, top right of the calendar; hover for the next hours
        if let Some(wx) = &st.weather {
            let t = format!("{}\u{00B0}", wx.temp.round() as i64);
            let tw_ = self.gfx.text_width(&t, 14.0, 600);
            let gx = cx0 + cw - tw_ - 20.0;
            self.gfx.icon(Font::Symbol, crate::weather::glyph(wx.code, wx.day), gx, 54.0, 13.0, ink().a(a * 0.9));
            self.gfx.text(&t, cx0 + cw - tw_ - 4.0, 44.0, tw_ + 4.0, 20.0, 14.0, 600, ink().a(a), Align::Right);
            if self.hot(gx - 14.0, 42.0, cx0 + cw - gx + 14.0, 24.0) {
                // forecast card over the calendar
                self.gfx.rrect(cx0 - 6.0, 66.0, cw + 12.0, 118.0, 12.0, ground().a(a));
                self.gfx.rrect(cx0 - 6.0, 66.0, cw + 12.0, 118.0, 12.0, fill().a(a * 1.4));
                let desc = crate::weather::describe(wx.code);
                self.gfx.text(&format!("{} \u{00B7} {desc}", wx.place), cx0 + 4.0, 72.0, cw - 8.0, 18.0, 12.0, 600, ink().a(a), Align::Left);
                let rain = match wx.rain_in { Some(m) => format!("Rain in about {m} min"), None => format!("Feels like {}\u{00B0}", wx.feels.round() as i64) };
                self.gfx.text(&rain, cx0 + 4.0, 90.0, cw - 8.0, 16.0, 11.0, 500, grey().a(a), Align::Left);
                let n = wx.hours.len().min(6).max(1);
                let colw = cw / n as f32;
                for (i, (label, temp, code, pop, day)) in wx.hours.iter().take(6).enumerate() {
                    let x = cx0 + i as f32 * colw;
                    self.gfx.text(label, x, 112.0, colw, 14.0, 10.0, 600, grey().a(a), Align::Center);
                    self.gfx.icon(Font::Symbol, crate::weather::glyph(*code, *day), x + colw / 2.0, 138.0, 12.0, ink().a(a * 0.9));
                    self.gfx.text(&format!("{}\u{00B0}", temp.round() as i64), x, 150.0, colw, 16.0, 12.0, 600, ink().a(a), Align::Center);
                    if *pop >= 20 { self.gfx.text(&format!("{pop}%"), x, 165.0, colw, 14.0, 10.0, 600, BLUE.a(a), Align::Center); }
                }
                return;
            }
        }
        let mut y = 116.0;
        if st.events.is_empty() {
            self.gfx.text("No events this week", cx0, y + 4.0, cw, 18.0, 12.5, 500, grey().a(a), Align::Left);
            self.gfx.text("Enjoy the quiet", cx0, y + 22.0, cw, 16.0, 11.5, 400, grey2().a(a), Align::Left);
        }
        for e in st.events.iter().take(2) {
            self.gfx.rrect(cx0, y + 3.0, 3.0, 32.0, 1.5, accent().a(a));
            let join = e.link.clone().filter(|_| e.ongoing || e.starts_in <= 10);
            let is_meeting = st.meeting.as_ref().map(|m| m.start == e.start && m.title == e.title).unwrap_or(false);
            let notes_w = if is_meeting { 30.0 } else { 0.0 };
            let tw2 = if join.is_some() { cw - 60.0 - notes_w } else { cw - 10.0 - notes_w };
            if is_meeting {
                let rec = st.recording.is_some();
                let nx = cx0 + cw - if join.is_some() { 82.0 } else { 28.0 };
                let act = if rec { Action::NotesStop } else { Action::NotesStart };
                let k = self.button(act, nx, y + 7.0, 26.0, 24.0);
                self.gfx.rrect(nx, y + 7.0, 26.0, 24.0, 12.0, (if rec { RED } else { ink() }).a(a * if rec { 0.85 } else { 0.1 + 0.08 * (k - 0.82).max(0.0) / 0.18 }));
                if rec { self.gfx.rrect(nx + 9.0, y + 15.0, 8.0, 8.0, 2.0, ONACC.a(a)); } else { self.gfx.icon(Font::Icons, '\u{E70B}', nx + 13.0, y + 19.0, 11.0, ink().a(a)); }
            }
            self.gfx.text(&e.title, cx0 + 10.0, y + 1.0, tw2, 18.0, 12.5, 600, ink().a(a), Align::Left);
            self.gfx.text(&e.when, cx0 + 10.0, y + 19.0, tw2, 16.0, 11.0, 500, grey().a(a), Align::Left);
            if let Some(link) = join {
                let k = self.button(Action::Open(link), cx0 + cw - 48.0, y + 7.0, 48.0, 24.0);
                self.gfx.rrect(cx0 + cw - 48.0, y + 7.0, 48.0, 24.0, 12.0, accent().a(a * k));
                self.gfx.text("Join", cx0 + cw - 48.0, y + 7.0, 48.0, 24.0, 12.0, 600, ONACC.a(a), Align::Center);
            }
            y += 42.0;
        }
    }

    fn tab_alerts(&mut self, st: &Snap, x0: f32, w: f32, a: f32) {
        // PC and phone notifications, newest first
        enum Row { Pc(state::Notif), Phone(state::PhoneNotif) }
        let mut rows: Vec<(u64, Row)> = st.notifs.iter().map(|n| ((n.time.max(0) as u64 / 10_000).saturating_sub(11_644_473_600_000), Row::Pc(n.clone())))
            .chain(st.phone_notifs.iter().map(|n| (n.time, Row::Phone(n.clone())))).collect();
        rows.sort_by(|a, b| b.0.cmp(&a.0));
        if rows.is_empty() {
            let mid = x0 + w / 2.0;
            self.gfx.icon(Font::Icons, '\u{EA8F}', mid, 96.0, 24.0, grey2().a(a));
            self.gfx.text("No Notifications", x0, 122.0, w, 22.0, 15.0, 600, ink().a(a * 0.9), Align::Center);
            if st.toasts_off {
                self.gfx.text("Windows notifications are turned off", x0, 146.0, w, 18.0, 12.0, 400, grey().a(a), Align::Center);
                let bw = 190.0;
                let k = self.button(Action::Open("ms-settings:notifications".into()), mid - bw / 2.0, 172.0, bw, 28.0);
                self.gfx.rrect(mid - bw / 2.0, 172.0, bw, 28.0, 14.0, ink().a(a * 0.12 * k));
                self.gfx.text("Open notification settings", mid - bw / 2.0, 172.0, bw, 28.0, 12.0, 600, ink().a(a), Align::Center);
            } else {
                self.gfx.text("You're all caught up", x0, 146.0, w, 18.0, 12.0, 400, grey().a(a), Align::Center);
            }
            return;
        }
        self.clear_button(Action::ClearPhone, x0, w, a);
        let mut y = 44.0;
        for (time, row) in rows.into_iter().take(3) {
            let (rx, rw) = (x0 + 18.0, w - 36.0);
            let hot = self.hot(rx, y, rw, 56.0);
            self.gfx.rrect(rx, y, rw, 56.0, 15.0, fill().a(a));
            let (icon, app, title, body, phone_key, reply) = match &row {
                Row::Pc(n) => (n.icon.clone(), n.app.clone(), n.title.clone(), n.body.clone(), None, false),
                Row::Phone(n) => (n.icon.clone(), n.app.clone(), n.title.clone(), n.text.replace(['\n', '\r'], " "), Some(n.key()), n.reply_id.is_some()),
            };
            match &icon {
                Some(img) => self.gfx.image(img, x0 + 30.0, y + 12.0, 32.0, 32.0, 8.0, a),
                None => self.gfx.icon(Font::Icons, if phone_key.is_some() { phone::GLYPH } else { '\u{EA8F}' }, x0 + 46.0, y + 28.0, 14.0, grey().a(a)),
            }
            if phone_key.is_some() {
                self.gfx.circle(x0 + 60.0, y + 42.0, 7.0, ground().a(a));
                self.gfx.icon(Font::Icons, phone::GLYPH, x0 + 60.0, y + 42.0, 8.0, ink().a(a * 0.9));
            }
            let tx = x0 + 74.0;
            let tw = w - 74.0 - 36.0;
            let typing = phone_key.as_ref().map(|k| self.input.as_ref().map(|i| i.field == Field::Phone(k.clone())).unwrap_or(false)).unwrap_or(false);
            let actions_w = if phone_key.is_some() && (hot || typing) { if reply { 104.0 } else { 34.0 } } else { 0.0 };
            self.gfx.text(&title, tx, y + 8.0, tw - 170.0, 18.0, 13.0, 600, ink().a(a), Align::Left);
            let ago = util::ago(time / 1000);
            if actions_w == 0.0 { self.gfx.text(&format!("{app} \u{00B7} {ago}"), tx + tw - 170.0, y + 8.0, 170.0, 18.0, 11.0, 500, grey2().a(a), Align::Right); }
            if typing {
                let key = phone_key.clone().unwrap_or_default();
                self.text_field(Field::Phone(key), tx, y + 26.0, tw - 46.0, 26.0, &format!("Reply to {title}\u{2026}"), a);
                let k = self.button(Action::Submit, tx + tw - 38.0, y + 26.0, 26.0, 26.0);
                self.gfx.circle(tx + tw - 25.0, y + 39.0, 13.0, accent().a(a * (0.8 + 0.2 * k)));
                self.gfx.icon(Font::Icons, '\u{E74A}', tx + tw - 25.0, y + 39.0, 10.0, ONACC.a(a));
            } else {
                self.gfx.text(&body, tx, y + 28.0, tw - actions_w, 18.0, 12.0, 400, grey().a(a), Align::Left);
            }
            if let (Some(key), true, false) = (phone_key.clone(), hot, typing) {
                let mut bx = x0 + w - 36.0 - 30.0;
                let k = self.button(Action::PhoneDismiss(key.clone()), bx, y + 15.0, 26.0, 26.0);
                self.gfx.circle(bx + 13.0, y + 28.0, 12.0, ink().a(a * 0.1 * k));
                self.gfx.icon(Font::Icons, '\u{E711}', bx + 13.0, y + 28.0, 9.0, ink().a(a * 0.8));
                if reply {
                    bx -= 70.0;
                    let k = self.button(Action::PhoneReply(key), bx, y + 15.0, 64.0, 26.0);
                    self.gfx.rrect(bx, y + 15.0, 64.0, 26.0, 13.0, accent().a(a * (0.75 + 0.25 * k)));
                    self.gfx.text("Reply", bx, y + 15.0, 64.0, 26.0, 12.0, 600, ONACC.a(a), Align::Center);
                }
            }
            y += 62.0;
        }
    }

    /// Small "Clear" pill in the header, left of the clock.
    fn clear_button(&mut self, act: Action, x0: f32, w: f32, a: f32) {
        let (bx, bw) = (x0 + w - 200.0, 54.0);
        let k = self.button(act, bx, 10.0, bw, 22.0);
        self.gfx.rrect(bx, 10.0, bw, 22.0, 11.0, ink().a(a * 0.12 * k));
        self.gfx.text("Clear", bx, 10.0, bw, 22.0, 11.5, 600, ink().a(a * (0.6 + 0.4 * k)), Align::Center);
    }

    fn tab_shelf(&mut self, st: &Snap, x0: f32, w: f32, a: f32) {
        let dropping = shelf::DROP_HOVER.load(std::sync::atomic::Ordering::Relaxed);
        let (zx, zy, zw) = (x0 + 18.0, 44.0, w - 36.0);
        if st.shelf.is_empty() || dropping {
            let zh = if st.shelf.len() > 6 { 210.0 } else { 136.0 };
            let col = if dropping { accent() } else { ink() };
            self.gfx.rrect(zx, zy, zw, zh, 18.0, col.a(a * if dropping { 0.14 } else { 0.04 }));
            self.gfx.rrect_stroke(zx + 0.5, zy + 0.5, zw - 1.0, zh - 1.0, 18.0, col.a(a * if dropping { 0.9 } else { 0.18 }), 1.5);
            let mid = x0 + w / 2.0;
            let cy = zy + zh / 2.0;
            self.gfx.icon(Font::Icons, '\u{E896}', mid, cy - 22.0, 22.0, (if dropping { accent() } else { grey() }).a(a));
            let title = if dropping { "Drop to keep it here" } else { "Drop files here" };
            self.gfx.text(title, x0, cy + 2.0, w, 20.0, 14.5, 600, ink().a(a), Align::Center);
            if !dropping {
                self.gfx.text("Drag files to the top of the screen to park them, then drag them out anywhere", x0, cy + 22.0, w, 18.0, 12.0, 400, grey().a(a), Align::Center);
            }
            return;
        }
        {
            // Clear sits under the grid (the header holds the More switcher)
            let rows = ((st.shelf.len() + 5) / 6) as f32;
            let by = 44.0 + rows * 110.0 + 2.0;
            let mut bx = x0 + w - 24.0;
            let phone_on = phone::target().is_some();
            let n = st.shelf.len();
            let buttons: Vec<(Action, String)> = [
                Some((Action::ShelfClear, "Clear".to_string())),
                Some((Action::ShelfZip, "Zip all".to_string())),
                Some((Action::ShelfCopy(None), if n == 1 { "Copy file".into() } else { format!("Copy {n} files") })),
                phone_on.then(|| (Action::ShelfPhone(None), "Send all to phone".to_string())),
            ].into_iter().flatten().collect();
            for (act, label) in buttons {
                let bw = self.gfx.text_width(&label, 11.5, 600) + 24.0;
                bx -= bw;
                let k = self.button(act, bx, by, bw, 24.0);
                self.gfx.rrect(bx, by, bw, 24.0, 12.0, ink().a(a * 0.1 * (0.7 + 0.5 * k)));
                self.gfx.text(&label, bx, by, bw, 24.0, 11.5, 600, ink().a(a * 0.8), Align::Center);
                bx -= 8.0;
            }
        }
        let (tw, th, gap) = (100.0, 104.0, 8.0);
        let cols = 6;
        let left = x0 + (w - (cols as f32 * tw + (cols - 1) as f32 * gap)) / 2.0;
        for (i, it) in st.shelf.iter().enumerate().take(shelf::MAX) {
            let (c, r) = (i % cols, i / cols);
            let (x, y) = (left + c as f32 * (tw + gap), zy + r as f32 * (th + 6.0));
            let hot = self.hot(x, y, tw, th);
            let pressed = hot && self.pressed == Some(Action::ShelfItem(i));
            self.hits.push(Hit { x, y, w: tw, h: th, a: Action::ShelfItem(i) });
            if hot { self.gfx.rrect(x, y, tw, th, 14.0, ink().a(a * if pressed { 0.14 } else { 0.08 })); }
            let isz = 56.0;
            let (ix, iy) = (x + (tw - isz) / 2.0, y + 12.0);
            match &it.icon {
                Some(img) => {
                    let (iw, ih) = (img.w as f32, img.h as f32);
                    let s = isz / iw.max(ih);
                    let (dw, dh) = (iw * s, ih * s);
                    self.gfx.image(img, ix + (isz - dw) / 2.0, iy + (isz - dh) / 2.0, dw, dh, 6.0, a);
                }
                None => self.gfx.icon(Font::Icons, '\u{E8A5}', x + tw / 2.0, iy + isz / 2.0, 26.0, grey().a(a)),
            }
            if !hot {
                self.gfx.text(&it.name, x + 6.0, y + 74.0, tw - 12.0, 18.0, 11.5, 500, ink().a(a * 0.92), Align::Center);
            }
            if hot {
                // quick actions replace the name while hovered
                let mut acts: Vec<(Action, char)> = vec![(Action::ShelfOpenWith(i), '\u{E7AC}'), (Action::ShelfReveal(i), '\u{E838}'), (Action::ShelfCopy(Some(i)), '\u{E8C8}')];
                if phone::target().is_some() { acts.push((Action::ShelfPhone(Some(i)), phone::GLYPH)); }
                let (bs, gap2) = (21.0, 3.0);
                let mut ax = x + (tw - (acts.len() as f32 * bs + (acts.len() - 1) as f32 * gap2)) / 2.0;
                for (act, g) in acts {
                    let k = self.button(act, ax, y + 73.0, bs, bs);
                    self.gfx.rrect(ax, y + 73.0, bs, bs, 7.0, ink().a(a * 0.12 * (0.6 + 0.6 * k)));
                    self.gfx.icon(Font::Icons, g, ax + bs / 2.0, y + 73.0 + bs / 2.0, 10.5, ink().a(a * (0.6 + 0.4 * k)));
                    ax += bs + gap2;
                }
                let (bx, by) = (x + tw - 20.0, y + 4.0);
                self.hits.push(Hit { x: bx - 2.0, y: by - 2.0, w: 20.0, h: 20.0, a: Action::ShelfRemove(i) });
                self.gfx.circle(bx + 8.0, by + 8.0, 8.5, C::rgb(58, 58, 60).a(a));
                self.gfx.icon(Font::Icons, '\u{E711}', bx + 8.0, by + 8.0, 7.5, ink().a(a));
            }
        }
    }

    fn empty_state(&mut self, x0: f32, w: f32, glyph: char, title: &str, sub: &str, a: f32) {
        let mid = x0 + w / 2.0;
        self.gfx.icon(Font::Icons, glyph, mid, 88.0, 22.0, grey2().a(a));
        self.gfx.text(title, x0, 112.0, w, 22.0, 15.0, 600, ink().a(a * 0.9), Align::Center);
        self.gfx.text(sub, x0, 136.0, w, 18.0, 12.0, 400, grey().a(a), Align::Center);
    }

    fn tab_clipboard(&mut self, st: &Snap, x0: f32, w: f32, a: f32) {
        if st.clips.is_empty() {
            self.empty_state(x0, w, '\u{E77F}', "Nothing copied yet", "Copy text anywhere \u{2014} your last 15 copies show up here. Click one to paste it.", a);
            return;
        }
        self.clear_button(Action::ClipClear, x0, w, a);
        let (cols, gap) = (3usize, 8.0);
        let cw = (w - 36.0 - gap * (cols as f32 - 1.0)) / cols as f32;
        for (i, c) in st.clips.iter().enumerate().take(clipboard::MAX) {
            let (col, row) = (i % cols, i / cols);
            let (x, y) = (x0 + 18.0 + col as f32 * (cw + gap), 44.0 + row as f32 * 40.0);
            let k = self.button(Action::ClipPaste(i), x, y, cw, 34.0);
            let hot = k >= 1.0 || k < 0.6;
            self.gfx.rrect(x, y, cw, 34.0, 10.0, ink().a(a * if hot { 0.13 } else { 0.06 }));
            let one_line = c.text.split_whitespace().collect::<Vec<_>>().join(" ");
            self.gfx.text(&one_line, x + 12.0, y, cw - 52.0, 34.0, 12.0, 500, ink().a(a * 0.9), Align::Left);
            let right = if hot { "Paste".to_string() } else { util::ago(c.time) };
            self.gfx.text(&right, x + cw - 50.0, y, 40.0, 34.0, 11.0, 600, (if hot { accent() } else { grey2() }).a(a), Align::Right);
        }
    }

    fn tab_timer(&mut self, st: &Snap, x0: f32, w: f32, a: f32) {
        let (cx, cy, r) = (x0 + 112.0, 128.0, 62.0);
        let t = st.timer.clone();
        let col = t.as_ref().map(|t| phase_color(t.phase)).unwrap_or(grey2());
        self.gfx.ring(cx, cy, r, ink().a(a * 0.1), 7.0);
        if let Some(t) = &t { self.gfx.arc(cx, cy, r, (t.left() / t.total.max(1.0)) as f32, col.a(a), 7.0); }
        let time = t.as_ref().map(|t| util::mmss(t.left().ceil())).unwrap_or_else(|| "0:00".into());
        self.gfx.text(&time, cx - 60.0, cy - 22.0, 120.0, 36.0, 30.0, 600, ink().a(a * if t.is_some() { 1.0 } else { 0.4 }), Align::Center);
        let label = match t.as_ref().map(|t| (t.phase, t.running())) {
            Some((_, false)) => "Paused", Some((Phase::Focus, _)) => "Focus", Some((Phase::Break, _)) => "Break", Some((Phase::Timer, _)) => "Timer", None => "Pick a time",
        };
        self.gfx.text(label, cx - 60.0, cy + 14.0, 120.0, 18.0, 12.0, 600, col.a(a), Align::Center);

        let rx = x0 + 214.0;
        self.gfx.text("Timer", rx, 42.0, 200.0, 20.0, 14.0, 600, ink().a(a), Align::Left);
        for (i, m) in [1u32, 5, 10, 15, 25, 45].iter().enumerate() {
            let x = rx + i as f32 * 74.0;
            let k = self.button(Action::TimerStart(*m), x, 68.0, 66.0, 30.0);
            self.gfx.rrect(x, 68.0, 66.0, 30.0, 15.0, ink().a(a * 0.1 * (0.7 + 0.5 * k)));
            self.gfx.text(&format!("{m} min"), x, 68.0, 66.0, 30.0, 12.0, 600, ink().a(a * 0.9), Align::Center);
        }
        if t.is_some() {
            let running = t.as_ref().map(|t| t.running()).unwrap_or(false);
            let k = self.button(Action::TimerPause, rx, 110.0, 110.0, 32.0);
            self.gfx.rrect(rx, 110.0, 110.0, 32.0, 16.0, col.a(a * (0.75 + 0.25 * k)));
            self.gfx.text(if running { "Pause" } else { "Resume" }, rx, 110.0, 110.0, 32.0, 13.0, 600, ONACC.a(a), Align::Center);
            let k = self.button(Action::TimerReset, rx + 120.0, 110.0, 110.0, 32.0);
            self.gfx.rrect(rx + 120.0, 110.0, 110.0, 32.0, 16.0, ink().a(a * 0.12 * (0.7 + 0.5 * k)));
            self.gfx.text("Cancel", rx + 120.0, 110.0, 110.0, 32.0, 13.0, 600, ink().a(a), Align::Center);
        } else {
            self.gfx.text("Counts down in the notch while you work", rx, 112.0, 400.0, 28.0, 12.0, 400, grey().a(a), Align::Left);
        }
        // focus mode card
        let (fy, fw) = (156.0, w - 214.0 - 24.0);
        self.gfx.rrect(rx, fy, fw, 54.0, 16.0, PURPLE.a(a * if st.focus { 0.28 } else { 0.14 }));
        self.gfx.icon(Font::Icons, '\u{E708}', rx + 26.0, fy + 27.0, 15.0, C::rgb(170, 168, 255).a(a));
        self.gfx.text("Focus mode", rx + 48.0, fy + 8.0, 260.0, 20.0, 13.5, 600, ink().a(a), Align::Left);
        self.gfx.text(&format!("{} min focus \u{00B7} {} min break \u{00B7} notch banners paused", timer::FOCUS_MIN, timer::BREAK_MIN), rx + 48.0, fy + 27.0, fw - 150.0, 18.0, 11.5, 400, grey().a(a), Align::Left);
        let k = self.button(Action::Focus, rx + fw - 92.0, fy + 11.0, 80.0, 32.0);
        self.gfx.rrect(rx + fw - 92.0, fy + 11.0, 80.0, 32.0, 16.0, (if st.focus { ink().a(0.14) } else { PURPLE }).a(a * (0.75 + 0.25 * k)));
        self.gfx.text(if st.focus { "End" } else { "Start" }, rx + fw - 92.0, fy + 11.0, 80.0, 32.0, 13.0, 600, (if st.focus { ink() } else { ONACC }).a(a), Align::Center);
    }

    fn stat_card(&mut self, x: f32, y: f32, w: f32, h: f32, title: &str, value: &str, sub: &str, hist: &[&[f32]], cols: &[C], max: f32, a: f32) {
        self.gfx.rrect(x, y, w, h, 16.0, fill().a(a));
        self.gfx.text(title, x + 14.0, y + 10.0, w - 28.0, 16.0, 11.5, 600, grey().a(a), Align::Left);
        self.gfx.text(value, x + 14.0, y + 28.0, w - 28.0, 28.0, 22.0, 600, ink().a(a), Align::Left);
        self.gfx.text(sub, x + 14.0, y + 56.0, w - 28.0, 16.0, 11.0, 500, grey2().a(a), Align::Left);
        let (gx, gy, gw, gh) = (x + 10.0, y + h - 46.0, w - 20.0, 38.0);
        for (series, c) in hist.iter().zip(cols) {
            if series.len() < 2 { continue; }
            let m = if max > 0.0 { max } else { series.iter().cloned().fold(1.0, f32::max) };
            let n = stats::HIST as f32 - 1.0;
            let off = stats::HIST - series.len();
            let pts: Vec<(f32, f32)> = series.iter().enumerate()
                .map(|(i, v)| (gx + (i + off) as f32 / n * gw, gy + gh - (v / m).clamp(0.0, 1.0) * gh)).collect();
            self.gfx.sparkline(&pts, gy + gh, c.a(a), 1.6);
        }
    }

    fn tab_stats(&mut self, st: &Snap, x0: f32, w: f32, a: f32) {
        let s = &st.stats;
        let (gap, y, h) = (8.0, 44.0, 138.0);
        let cw = (w - 36.0 - 3.0 * gap) / 4.0;
        let x = |i: usize| x0 + 18.0 + i as f32 * (cw + gap);
        self.stat_card(x(0), y, cw, h, "CPU", &format!("{:.0}%", s.cpu), "Processor", &[&s.hist_cpu], &[accent()], 100.0, a);
        self.stat_card(x(1), y, cw, h, "GPU", &format!("{:.0}%", s.gpu), "3D engine", &[&s.hist_gpu], &[GREEN], 100.0, a);
        self.stat_card(x(2), y, cw, h, "MEMORY", &format!("{:.0}%", s.ram), &format!("{:.1} of {:.0} GB", s.ram_used, s.ram_total), &[&s.hist_ram], &[ORANGE], 100.0, a);
        let net_max = s.hist_down.iter().chain(s.hist_up.iter()).cloned().fold(64.0 * 1024.0, f32::max);
        self.stat_card(x(3), y, cw, h, "NETWORK", &stats::rate(s.down), &format!("\u{2191} {}", stats::rate(s.up)), &[&s.hist_down, &s.hist_up], &[TEAL, CLAUDE], net_max, a);
        let info = format!("Disk C:  {:.0} GB free of {:.0} GB   \u{00B7}   Up {}", s.disk_free, s.disk_total, stats::uptime(s.uptime));
        self.gfx.text(&info, x0 + 18.0, 192.0, w - 36.0, 20.0, 12.0, 500, grey().a(a), Align::Center);
    }

    fn tab_mirror(&mut self, st: &Snap, x0: f32, w: f32, a: f32) {
        let (vw, vh) = (352.0, 198.0);
        let (vx, vy) = (x0 + (w - vw) / 2.0, 44.0);
        match &st.mirror {
            Some(img) => self.gfx.image_cover(img, vx, vy, vw, vh, 18.0, true, true, a),
            None => {
                self.gfx.rrect(vx, vy, vw, vh, 18.0, fill().a(a));
                self.gfx.icon(Font::Icons, '\u{E714}', vx + vw / 2.0, vy + vh / 2.0 - 12.0, 22.0, grey2().a(a));
                let msg = if st.mirror_status.is_empty() { "Starting camera\u{2026}" } else { st.mirror_status.as_str() };
                self.gfx.text(msg, vx, vy + vh / 2.0 + 10.0, vw, 18.0, 12.5, 500, grey().a(a), Align::Center);
            }
        }
        self.gfx.text("Only you can see this \u{00B7} the camera turns off when you leave this tab", x0, vy + vh + 4.0, w, 18.0, 11.0, 500, grey2().a(a), Align::Center);
    }

    /// A single-line text box. Click to type; Enter sends, Esc cancels.
    fn text_field(&mut self, field: Field, x: f32, y: f32, w: f32, h: f32, placeholder: &str, a: f32) {
        let mine = self.input.as_ref().filter(|i| i.field == field);
        let focused = self.focused && mine.is_some();
        let (text, caret): (String, usize) = mine.map(|i| (i.text.iter().collect(), i.caret)).unwrap_or_default();
        let all = mine.map(|i| i.all).unwrap_or(false);
        let hot = self.hot(x, y, w, h);
        self.hits.push(Hit { x, y, w, h, a: Action::Field(field) });
        self.gfx.rrect(x, y, w, h, h / 2.0, ink().a(a * if focused { 0.10 } else if hot { 0.09 } else { 0.07 }));
        if focused { self.gfx.rrect_stroke(x + 0.5, y + 0.5, w - 1.0, h - 1.0, h / 2.0, accent().a(a * 0.9), 1.5); }
        let (tx, tw) = (x + 14.0, w - 28.0);
        let mut off = 0.0;
        let mut cx = 0.0;
        if focused || !text.is_empty() {
            let prefix: String = text.chars().take(caret).collect();
            cx = self.gfx.text_width(&prefix, 13.0, 500);
            off = (cx - tw + 6.0).max(0.0);
        }
        if text.is_empty() {
            self.gfx.text(placeholder, tx, y, tw, h, 13.0, 500, grey2().a(a), Align::Left);
        } else {
            self.gfx.push_clip(tx - 2.0, y, tw + 4.0, h);
            if all && focused {
                let sw = self.gfx.text_width(&text, 13.0, 500);
                self.gfx.rrect(tx - off - 2.0, y + 7.0, sw + 4.0, h - 14.0, 4.0, accent().a(a * 0.35));
            }
            self.gfx.text(&text, tx - off, y, 4000.0, h, 13.0, 500, ink().a(a), Align::Left);
            self.gfx.pop_clip();
        }
        if focused && (self.t * 1.9).fract() < 0.6 {
            let px = tx + cx - off;
            self.gfx.line(px, y + 8.0, px, y + h - 8.0, accent().a(a), 1.6);
        }
    }

    fn tab_agents(&mut self, st: &Snap, x0: f32, w: f32, a: f32) {
        let mut y = 44.0;
        let mut rows = 3;
        if let Some(ap) = st.approvals.iter().find(|x| x.blocking()).cloned() {
            match &ap.kind {
                state::AskKind::Question(qs) => { self.question_card(&ap, qs, x0, w, y, a); return; }
                _ => {
                    self.permission_card(&ap, x0, w, y, a);
                    y += 88.0;
                    rows = 2;
                }
            }
        } else if let Some(ap) = st.approvals.iter().find(|x| !x.blocking()).cloned() {
            self.reply_card(&ap, x0, w, y, a);
            y += 112.0;
            rows = 2;
        }
        if st.agents.is_empty() {
            if st.approvals.is_empty() {
                let mid = x0 + w / 2.0;
                self.gfx.icon(Font::Symbol, '\u{2733}', mid, 96.0, 22.0, CLAUDE.a(a));
                self.gfx.text("No Claude Code sessions", x0, 122.0, w, 22.0, 15.0, 600, ink().a(a * 0.9), Align::Center);
                let hint = if st.hooks_installed { "Start Claude Code in a terminal and it will show up here" } else { "Connect Claude Code from the Winotch tray menu" };
                self.gfx.text(hint, x0, 146.0, w, 18.0, 12.0, 400, grey().a(a), Align::Center);
            }
            return;
        }
        for g in st.agents.iter().take(rows) {
            self.gfx.rrect(x0 + 18.0, y, w - 36.0, 54.0, 15.0, fill().a(a));
            let (col, label) = match g.state { AgentState::Working => (CLAUDE, "Working"), AgentState::Needs => (ORANGE, "Needs you"), AgentState::Done => (GREEN, "Done") };
            let pulse = if g.state == AgentState::Working { 0.5 + 0.5 * (self.t * 3.5).sin() } else { 1.0 };
            self.gfx.circle(x0 + 40.0, y + 27.0, 9.0, col.a(a * 0.18 * pulse));
            self.gfx.circle(x0 + 40.0, y + 27.0, 4.5, col.a(a));
            let tx = x0 + 60.0;
            let tw = w - 60.0 - 36.0;
            self.gfx.text(&g.project, tx, y + 8.0, tw - 140.0, 18.0, 13.0, 600, ink().a(a), Align::Left);
            self.gfx.text(&format!("{label} \u{00B7} {}", util::ago(g.updated)), tx + tw - 160.0, y + 8.0, 152.0, 18.0, 11.0, 600, col.a(a), Align::Right);
            self.gfx.text(&g.msg, tx, y + 28.0, tw - 8.0, 18.0, 12.0, 400, grey().a(a), Align::Left);
            y += 60.0;
        }
    }

    fn permission_card(&mut self, ap: &state::Approval, x0: f32, w: f32, y: f32, a: f32) {
        self.gfx.rrect(x0 + 18.0, y, w - 36.0, 78.0, 16.0, CLAUDE.a(a * 0.16));
        self.gfx.icon(Font::Symbol, '\u{2733}', x0 + 44.0, y + 26.0, 15.0, CLAUDE.a(a));
        let tx = x0 + 66.0;
        let tw = w - 66.0 - 200.0;
        self.gfx.text(&format!("Claude wants to use {}", ap.tool), tx, y + 10.0, tw, 20.0, 14.0, 600, ink().a(a), Align::Left);
        self.gfx.text(&ap.detail, tx, y + 31.0, tw, 18.0, 12.0, 500, ink().a(a * 0.75), Align::Left);
        self.gfx.text(&ap.project, tx, y + 51.0, tw, 16.0, 11.0, 500, grey().a(a), Align::Left);
        let bx = x0 + w - 36.0 - 170.0;
        let k1 = self.button(Action::Approve(ap.id.clone(), false), bx, y + 23.0, 76.0, 32.0);
        self.gfx.rrect(bx, y + 23.0, 76.0, 32.0, 16.0, ink().a(a * 0.14 * (0.6 + 0.4 * k1)));
        self.gfx.text("Deny", bx, y + 23.0, 76.0, 32.0, 13.0, 600, ink().a(a), Align::Center);
        let k2 = self.button(Action::Approve(ap.id.clone(), true), bx + 86.0, y + 23.0, 84.0, 32.0);
        self.gfx.rrect(bx + 86.0, y + 23.0, 84.0, 32.0, 16.0, ink().a(a * (0.8 + 0.2 * k2)));
        self.gfx.text("Allow", bx + 86.0, y + 23.0, 84.0, 32.0, 13.0, 700, ground().a(a), Align::Center);
    }

    fn question_card(&mut self, ap: &state::Approval, qs: &[state::Question], x0: f32, w: f32, y: f32, a: f32) {
        if self.quiz.as_ref().map(|q| q.id != ap.id).unwrap_or(true) {
            self.quiz = Some(Quiz { id: ap.id.clone(), idx: 0, answers: Vec::new(), sel: Vec::new() });
        }
        let (idx, sel) = self.quiz.as_ref().map(|q| (q.idx, q.sel.clone())).unwrap_or_default();
        let Some(q) = qs.get(idx).cloned() else { return };
        let ch = question_height(&q);
        self.gfx.rrect(x0 + 18.0, y, w - 36.0, ch, 16.0, CLAUDE.a(a * 0.12));
        self.gfx.icon(Font::Symbol, '\u{2733}', x0 + 42.0, y + 24.0, 15.0, CLAUDE.a(a));
        let (tx, tw) = (x0 + 64.0, w - 64.0 - 36.0);
        let head = if q.header.is_empty() { format!("Claude asks \u{00B7} {}", ap.project) } else { format!("{} \u{00B7} {}", q.header, ap.project) };
        self.gfx.text(&head, tx, y + 8.0, tw - 70.0, 16.0, 11.0, 600, CLAUDE.a(a), Align::Left);
        if qs.len() > 1 { self.gfx.text(&format!("{} of {}", idx + 1, qs.len()), tx, y + 8.0, tw - 4.0, 16.0, 11.0, 600, grey().a(a), Align::Right); }
        self.gfx.text(&q.text, tx, y + 25.0, tw, 20.0, 14.0, 600, ink().a(a), Align::Left);
        let (ox, ow) = (x0 + 30.0, w - 60.0);
        let mut oy = y + 54.0;
        for (i, (label, desc)) in q.options.iter().enumerate() {
            let k = self.button(Action::Pick(i), ox, oy, ow, 32.0);
            let on = sel.contains(&i);
            self.gfx.rrect(ox, oy, ow, 32.0, 12.0, (if on { accent() } else { ink() }).a(a * if on { 0.22 } else { 0.06 + 0.05 * (k - 0.82).max(0.0) / 0.18 }));
            let mut lx = ox + 14.0;
            if q.multi {
                self.gfx.ring(ox + 20.0, oy + 16.0, 6.5, (if on { accent() } else { grey() }).a(a), 1.5);
                if on { self.gfx.circle(ox + 20.0, oy + 16.0, 3.8, accent().a(a)); }
                lx += 18.0;
            }
            let lw = self.gfx.text_width(label, 12.5, 600).min(ow * 0.45);
            self.gfx.text(label, lx, oy, lw + 2.0, 32.0, 12.5, 600, ink().a(a), Align::Left);
            self.gfx.text(desc, lx + lw + 12.0, oy, ox + ow - (lx + lw + 12.0) - 12.0, 32.0, 11.5, 400, grey().a(a), Align::Left);
            oy += 36.0;
        }
        let fy = oy + 4.0;
        let done_w = if q.multi { 76.0 } else { 0.0 };
        self.text_field(Field::Other(ap.id.clone()), ox, fy, ow - done_w - if q.multi { 8.0 } else { 0.0 }, 32.0, "Something else\u{2026} type and press Enter", a);
        if q.multi {
            let bx = ox + ow - done_w;
            let k = self.button(Action::QuizDone, bx, fy, done_w, 32.0);
            let ready = !sel.is_empty();
            self.gfx.rrect(bx, fy, done_w, 32.0, 16.0, (if ready { accent() } else { ink() }).a(a * if ready { 0.75 + 0.25 * k } else { 0.1 }));
            self.gfx.text("Done", bx, fy, done_w, 32.0, 12.5, 700, (if ready { ONACC } else { grey() }).a(a), Align::Center);
        }
    }

    fn reply_card(&mut self, ap: &state::Approval, x0: f32, w: f32, y: f32, a: f32) {
        self.gfx.rrect(x0 + 18.0, y, w - 36.0, 104.0, 16.0, fill().a(a));
        self.gfx.circle(x0 + 42.0, y + 26.0, 13.0, GREEN.a(a * 0.16));
        self.gfx.icon(Font::Symbol, '\u{2733}', x0 + 42.0, y + 26.0, 13.0, CLAUDE.a(a));
        let (tx, tw) = (x0 + 64.0, w - 64.0 - 36.0);
        self.gfx.text(&format!("Claude finished \u{00B7} {}", ap.project), tx, y + 9.0, tw - 150.0, 18.0, 13.5, 600, ink().a(a), Align::Left);
        let left = ap.expires.saturating_sub(util::unix_now());
        self.gfx.text(&format!("reply within {}", util::mmss(left as f64)), tx + tw - 168.0, y + 9.0, 140.0, 18.0, 11.0, 500, grey2().a(a), Align::Right);
        // dismiss: Claude stops waiting
        let k = self.button(Action::Dismiss(ap.id.clone()), tx + tw - 20.0, y + 8.0, 20.0, 20.0);
        self.gfx.icon(Font::Icons, '\u{E711}', tx + tw - 10.0, y + 18.0, 9.0, grey().a(a * k));
        let msg = if ap.detail.is_empty() { "Your turn".to_string() } else { ap.detail.replace(['\n', '\r'], " ") };
        self.gfx.text(&msg, tx, y + 30.0, tw, 18.0, 12.0, 400, grey().a(a), Align::Left);
        let (fx, fw) = (x0 + 30.0, w - 60.0 - 44.0);
        self.text_field(Field::Reply(ap.id.clone()), fx, y + 60.0, fw, 32.0, "Reply to Claude\u{2026}", a);
        let has = self.input.as_ref().map(|i| i.field == Field::Reply(ap.id.clone()) && !i.text.is_empty()).unwrap_or(false);
        let k = self.button(Action::Submit, fx + fw + 10.0, y + 60.0, 32.0, 32.0);
        self.gfx.circle(fx + fw + 26.0, y + 76.0, 16.0, (if has { accent() } else { ink() }).a(a * if has { 0.8 + 0.2 * k } else { 0.1 }));
        self.gfx.icon(Font::Icons, '\u{E74A}', fx + fw + 26.0, y + 76.0, 12.0, (if has { ONACC } else { grey() }).a(a));
    }

    fn tab_controls(&mut self, st: &Snap, x0: f32, w: f32, a: f32) {
        let airplane = st.toggles.wifi == Some(false) && st.toggles.bt != Some(true);
        let tiles: [(Action, char, &str, Option<bool>); 7] = [
            (Action::Wifi, '\u{E701}', "Wi-Fi", st.toggles.wifi),
            (Action::Bt, '\u{E702}', "Bluetooth", st.toggles.bt),
            (Action::Airplane, '\u{E709}', "Airplane", Some(airplane)),
            (Action::Focus, '\u{E708}', "Focus", Some(st.focus)),
            (Action::Mic, if st.mic_muted { '\u{EC54}' } else { '\u{E720}' }, if st.mic_muted { "Mic off" } else { "Mic on" }, Some(!st.mic_muted)),
            (Action::Dark, '\u{E771}', "Dark Mode", Some(st.toggles.dark)),
            (Action::Mute, if st.muted { '\u{E74F}' } else { '\u{E767}' }, if st.muted { "Muted" } else { "Sound" }, Some(!st.muted)),
        ];
        for (i, (act, g, label, on)) in tiles.into_iter().enumerate() {
            let (col, row) = (i % 4, i / 4);
            let cx = x0 + 52.0 + col as f32 * 68.0;
            let cy = 72.0 + row as f32 * 74.0;
            let available = on.is_some();
            let on = on.unwrap_or(false);
            let focus = act == Action::Focus;
            let k = self.button(act, cx - 30.0, cy - 24.0, 60.0, 66.0);
            let bg = if on { if focus { PURPLE } else { accent() } } else { ink().a(0.14) };
            self.gfx.circle(cx, cy, 22.0, bg.a(a * if available { 0.75 + 0.25 * k } else { 0.4 }));
            self.gfx.icon(Font::Icons, g, cx, cy, 15.0, (if on { ONACC } else { ink() }).a(a * if available { 1.0 } else { 0.4 }));
            self.gfx.text(label, cx - 34.0, cy + 26.0, 68.0, 14.0, 11.0, 500, grey().a(a), Align::Center);
        }
        // volume slider (Control Center style)
        let (sx, sy, sw, sh) = (x0 + 26.0, 196.0, 236.0, 26.0);
        let vol = match self.drag { Some((Action::Volume, f)) => f, _ => if st.muted { 0.0 } else { st.volume } };
        self.gfx.rrect(sx, sy, sw, sh, sh / 2.0, ink().a(a * 0.14));
        self.gfx.rrect(sx, sy, (sw * vol).max(sh), sh, sh / 2.0, ink().a(a * 0.92));
        self.gfx.icon(Font::Icons, '\u{E767}', sx + 15.0, sy + sh / 2.0, 11.0, ground().a(a * 0.7));
        self.hits.push(Hit { x: sx, y: sy, w: sw, h: sh, a: Action::Volume });

        // devices / per-app volume
        let (dx, dw) = (x0 + 306.0, w - 306.0 - 26.0);
        self.gfx.line(dx - 16.0, 50.0, dx - 16.0, 220.0, ink().a(a * 0.08), 1.0);
        let mut sx = dx - 4.0;
        for (label, apps) in [("Devices", false), ("Apps", true)] {
            let tw = self.gfx.text_width(label, 13.0, 600) + 18.0;
            let k = self.button(Action::ControlsView(apps), sx, 42.0, tw, 24.0);
            let on = self.apps_view == apps;
            if on { self.gfx.rrect(sx, 42.0, tw, 24.0, 12.0, ink().a(a * 0.12)); }
            self.gfx.text(label, sx, 42.0, tw, 24.0, 13.0, 600, (if on { ink() } else { grey().a(k) }).a(a), Align::Center);
            sx += tw + 4.0;
        }
        if self.apps_view {
            mixer::want();
            if st.mixer.is_empty() {
                self.gfx.text("No apps are playing sound", dx, 74.0, dw, 18.0, 12.0, 400, grey().a(a), Align::Left);
                self.gfx.text("Spotify, browsers, Discord and games show up here", dx, 92.0, dw, 18.0, 11.5, 400, grey2().a(a), Align::Left);
            }
            let mut y = 72.0;
            for (i, m) in st.mixer.iter().take(4).enumerate() {
                self.gfx.rrect(dx, y, dw, 30.0, 10.0, fill().a(a));
                match &m.icon {
                    Some(img) => self.gfx.image(img, dx + 8.0, y + 6.0, 18.0, 18.0, 4.0, a),
                    None => self.gfx.icon(Font::Icons, '\u{E767}', dx + 17.0, y + 15.0, 11.0, ink().a(a * 0.8)),
                }
                let name_w = 112.0;
                self.gfx.text(&m.name, dx + 32.0, y, name_w, 30.0, 12.0, 500, (if m.active { ink() } else { grey() }).a(a), Align::Left);
                let (bx, bw) = (dx + 32.0 + name_w + 8.0, dw - (32.0 + name_w + 8.0) - 36.0);
                let v = match self.drag { Some((Action::AppVol(j), f)) if j == i => f, _ => if m.muted { 0.0 } else { m.volume } };
                self.gfx.rrect(bx, y + 12.0, bw, 6.0, 3.0, ink().a(a * 0.16));
                self.gfx.rrect(bx, y + 12.0, (bw * v).max(6.0), 6.0, 3.0, ink().a(a * if m.muted { 0.0 } else { 0.9 }));
                self.gfx.circle(bx + bw * v, y + 15.0, 5.5, ink().a(a));
                self.hits.push(Hit { x: bx - 4.0, y: y + 4.0, w: bw + 8.0, h: 22.0, a: Action::AppVol(i) });
                let mx = dx + dw - 26.0;
                let k = self.button(Action::AppMute(i), mx, y + 3.0, 24.0, 24.0);
                let g = if m.muted { '\u{E74F}' } else { '\u{E767}' };
                self.gfx.icon(Font::Icons, g, mx + 12.0, y + 15.0, 11.0, (if m.muted { RED } else { grey() }).a(a * (0.7 + 0.3 * k)));
                y += 34.0;
            }
            if st.mixer.len() > 4 { self.gfx.text(&format!("+{} more in Windows' volume mixer", st.mixer.len() - 4), dx, y, dw, 16.0, 11.0, 500, grey2().a(a), Align::Right); }
            return;
        }
        if st.devices.is_empty() {
            self.gfx.text("No battery-powered devices connected", dx, 70.0, dw, 18.0, 12.0, 400, grey().a(a), Align::Left);
            self.gfx.text("Bluetooth headphones and controllers show up here", dx, 88.0, dw, 18.0, 11.5, 400, grey2().a(a), Align::Left);
        }
        let mut y = 72.0;
        for d in st.devices.iter().take(5) {
            let g = match d.kind { DevKind::Computer => '\u{E7F8}', DevKind::Headphones => '\u{E7F6}', DevKind::Controller => '\u{E7FC}', DevKind::Mouse => '\u{E962}', DevKind::Keyboard => '\u{E765}', DevKind::Phone => '\u{E8EA}', DevKind::Other => '\u{E772}' };
            self.gfx.rrect(dx, y, dw, 30.0, 10.0, fill().a(a));
            self.gfx.icon(Font::Icons, g, dx + 18.0, y + 15.0, 12.0, ink().a(a * 0.9));
            self.gfx.text(&d.name, dx + 36.0, y, dw - 120.0, 30.0, 12.5, 500, ink().a(a), Align::Left);
            let col = if d.battery <= 20 { RED } else if d.charging { GREEN } else { ink() };
            self.gfx.text(&format!("{}%", d.battery), dx + dw - 80.0, y, 44.0, 30.0, 12.0, 600, grey().a(a), Align::Right);
            self.gfx.ring(dx + dw - 20.0, y + 15.0, 8.0, ink().a(a * 0.15), 3.0);
            self.gfx.arc(dx + dw - 20.0, y + 15.0, 8.0, d.battery as f32 / 100.0, col.a(a), 3.0);
            if d.charging { self.gfx.icon(Font::Icons, '\u{E945}', dx + dw - 20.0, y + 15.0, 7.0, GREEN.a(a)); }
            y += 34.0;
        }
    }
}

// ----------------------------------------------------------------- snapshot

struct Snap {
    media: state::Media,
    bands: [f32; state::BANDS],
    volume: f32,
    muted: bool,
    mic_muted: bool,
    notifs: Vec<state::Notif>,
    toasts_off: bool,
    events: Vec<state::Event>,
    agents: Vec<state::Agent>,
    approvals: Vec<state::Approval>,
    hooks_installed: bool,
    privacy: state::Privacy,
    devices: Vec<state::Device>,
    toggles: state::Toggles,
    banner: Option<Banner>,
    shelf: Vec<state::ShelfItem>,
    clips: Vec<state::Clip>,
    timer: Option<state::Timer>,
    focus: bool,
    stats: state::Stats,
    downloads: Vec<state::Download>,
    mirror: Option<state::Image>,
    mirror_status: String,
    phones: Vec<state::Phone>,
    phone_notifs: Vec<state::PhoneNotif>,
    phone_media: Option<state::PhoneMedia>,
    transfers: Vec<(String, u64, u64, bool)>,
    phone_error: Option<String>,
    mixer: Vec<state::MixApp>,
    weather: Option<state::Weather>,
    meeting: Option<state::Meeting>,
    recording: Option<state::Recording>,
    notes_status: Option<(String, bool)>,
    call: Option<state::Call>,
    sms_threads: Vec<state::SmsThread>,
    sms: std::collections::HashMap<i64, Vec<state::Sms>>,
}

impl Snap {
    fn from(s: &state::State) -> Snap {
        Snap {
            media: s.media.clone(), bands: s.audio.bands, volume: s.audio.volume, muted: s.audio.muted, mic_muted: s.audio.mic_muted,
            notifs: s.notifs.clone(), toasts_off: s.toasts_off, events: s.events.clone(), agents: s.agents.clone(),
            approvals: s.approvals.clone(), hooks_installed: s.hooks_installed, privacy: s.privacy.clone(), devices: s.devices.clone(),
            toggles: s.toggles.clone(), banner: s.banner.as_ref().map(|(b, _)| b.clone()), shelf: s.shelf.clone(),
            clips: s.clips.clone(), timer: s.timer.clone(), focus: s.focus, stats: s.stats.clone(), downloads: s.downloads.clone(),
            mirror: s.mirror.clone(), mirror_status: s.mirror_status.clone(),
            phones: s.phones.clone(), phone_notifs: s.phone_notifs.clone(), phone_media: s.phone_media.clone(),
            transfers: s.transfers.clone(), phone_error: s.phone_error.clone(),
            mixer: s.mixer.clone(), weather: s.weather.clone(),
            meeting: s.meeting.clone(), recording: s.recording.clone(), notes_status: s.notes_status.clone(),
            call: s.call.clone(), sms_threads: s.sms_threads.clone(), sms: s.sms.clone(),
        }
    }
}

fn phone_playing(st: &state::State) -> bool { !st.media.active && st.phone_media.as_ref().map(|m| m.playing).unwrap_or(false) }

fn question_height(q: &state::Question) -> f32 { 54.0 + q.options.len() as f32 * 36.0 + 4.0 + 32.0 + 14.0 }

fn agents_height(st: &state::State) -> f32 {
    let sessions = st.agents.len().min(3) as f32;
    if let Some(ap) = st.approvals.iter().find(|a| a.blocking()) {
        if let state::AskKind::Question(qs) = &ap.kind {
            let tallest = qs.iter().map(question_height).fold(0.0, f32::max);
            return (44.0 + tallest + 12.0).min(WIN_H - 8.0);
        }
        return 44.0 + 88.0 + sessions.min(2.0) * 60.0 + 6.0;
    }
    if st.approvals.iter().any(|a| !a.blocking()) { return 44.0 + 112.0 + sessions.min(2.0) * 60.0 + 6.0; }
    if st.agents.is_empty() { 236.0 } else { (44.0 + sessions * 60.0 + 10.0).max(180.0) }
}

#[allow(dead_code)]
fn _keep(_: HudKind, _: HSTRING, _: PCWSTR) {}
