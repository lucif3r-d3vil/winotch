//! Shared state written by the background services and read by the UI thread.

use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

/// Premultiplied BGRA pixels, ready to become a Direct2D bitmap.
#[derive(Clone)]
pub struct Image {
    pub id: u64,
    pub w: u32,
    pub h: u32,
    pub px: Arc<Vec<u8>>,
}

#[derive(Clone, Default)]
pub struct Media {
    pub active: bool,
    pub playing: bool,
    pub title: String,
    pub artist: String,
    pub app: String,
    pub art: Option<Image>,
    /// accent colour sampled from the album art (0..1 rgb)
    pub tint: [f32; 3],
    pub pos: f64,
    pub dur: f64,
    pub pos_at: Option<Instant>,
    pub can_seek: bool,
    pub shuffle: Option<bool>,
    /// 0 none, 1 track, 2 list
    pub repeat: Option<i32>,
    pub lyrics: Option<Arc<Vec<(f64, String)>>>,
    pub key: String,
}

impl Media {
    pub fn position_now(&self) -> f64 {
        let mut p = self.pos;
        if self.playing {
            if let Some(t) = self.pos_at {
                p += t.elapsed().as_secs_f64();
            }
        }
        if self.dur > 0.0 { p.clamp(0.0, self.dur) } else { p.max(0.0) }
    }

    pub fn lyric_line(&self) -> Option<String> {
        let lines = self.lyrics.as_ref()?;
        let t = self.position_now() + 0.25;
        let mut cur: Option<&String> = None;
        for (ts, line) in lines.iter() {
            if *ts <= t { cur = Some(line); } else { break; }
        }
        cur.filter(|l| !l.trim().is_empty()).cloned()
    }
}

#[derive(Clone)]
pub struct Notif {
    pub id: i64,
    pub app: String,
    pub title: String,
    pub body: String,
    pub icon: Option<Image>,
    /// FILETIME of arrival
    pub time: i64,
}

#[derive(Clone)]
pub struct Event {
    pub title: String,
    pub when: String,
    pub link: Option<String>,
    /// minutes until start (negative = already started)
    pub starts_in: i64,
    pub ongoing: bool,
    /// unix seconds
    pub start: i64,
    pub end: i64,
}

/// The meeting (with a join link) that is about to start or running now.
#[derive(Clone)]
pub struct Meeting { pub title: String, pub link: Option<String>, pub start: i64, pub end: i64 }

/// Meeting notes being recorded.
#[derive(Clone)]
pub struct Recording { pub title: String, pub since: Instant, pub end: i64 }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AgentState { Working, Needs, Done }

#[derive(Clone)]
pub struct Agent {
    pub session: String,
    pub project: String,
    pub state: AgentState,
    pub msg: String,
    /// unix seconds of last update
    pub updated: u64,
}

/// Something a Claude Code session is waiting on, answered from the notch.
#[derive(Clone)]
pub struct Approval {
    pub id: String,
    pub project: String,
    pub tool: String,
    pub detail: String,
    pub kind: AskKind,
    /// unix seconds after which the hook stops waiting
    pub expires: u64,
}

#[derive(Clone)]
pub enum AskKind {
    /// Allow / Deny a tool
    Permission,
    /// Claude's multiple-choice questions (AskUserQuestion)
    Question(Vec<Question>),
    /// Claude finished: type a follow-up and it carries on
    Reply,
}

#[derive(Clone)]
pub struct Question {
    pub text: String,
    pub header: String,
    pub options: Vec<(String, String)>,
    pub multi: bool,
}

impl Approval {
    /// Permission prompts and questions block Claude; a reply offer does not.
    pub fn blocking(&self) -> bool { !matches!(self.kind, AskKind::Reply) }
}

/// A phone or tablet seen through the phone link (KDE Connect protocol).
#[derive(Clone, Default)]
pub struct Phone {
    pub id: String,
    pub name: String,
    pub tablet: bool,
    pub paired: bool,
    pub connected: bool,
    /// (percent, charging)
    pub battery: Option<(i32, bool)>,
    pub pairing: Pairing,
}

#[derive(Clone, Default, PartialEq)]
pub enum Pairing {
    #[default]
    None,
    /// we asked; waiting for the phone
    Requested,
    /// the phone asked; shows this verification code
    Incoming(String),
}

#[derive(Clone)]
pub struct PhoneNotif {
    pub device: String,
    pub id: String,
    pub app: String,
    pub title: String,
    pub text: String,
    pub reply_id: Option<String>,
    pub clearable: bool,
    /// unix ms
    pub time: u64,
    pub icon: Option<Image>,
}

impl PhoneNotif {
    pub fn key(&self) -> String { format!("{}/{}", self.device, self.id) }
}

#[derive(Clone, Default)]
pub struct PhoneMedia {
    pub device: String,
    pub player: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    /// seconds
    pub pos: f64,
    pub len: f64,
    pub pos_at: Option<Instant>,
    pub art_url: String,
    pub art: Option<Image>,
}

impl PhoneMedia {
    pub fn position_now(&self) -> f64 {
        let mut p = self.pos;
        if self.playing { if let Some(t) = self.pos_at { p += t.elapsed().as_secs_f64(); } }
        if self.len > 0.0 { p.min(self.len) } else { p }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DevKind { Computer, Headphones, Controller, Mouse, Keyboard, Phone, Other }

#[derive(Clone)]
pub struct Device {
    pub name: String,
    pub kind: DevKind,
    pub battery: u8,
    pub charging: bool,
}

#[derive(Clone, Default)]
pub struct Privacy {
    pub mic: Vec<String>,
    pub cam: Vec<String>,
    pub loc: Vec<String>,
}

impl Privacy {
    pub fn any(&self) -> bool { !self.mic.is_empty() || !self.cam.is_empty() }
}

#[derive(Clone, Default)]
pub struct Toggles {
    pub wifi: Option<bool>,
    pub bt: Option<bool>,
    pub dark: bool,
}

pub const BANDS: usize = 28;

#[derive(Clone)]
pub struct Audio {
    pub volume: f32,
    pub muted: bool,
    pub mic_muted: bool,
    pub bands: [f32; BANDS],
}

impl Default for Audio {
    fn default() -> Self { Self { volume: 0.5, muted: false, mic_muted: false, bands: [0.0; BANDS] } }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HudKind { Volume }

/// Current weather for the chosen place.
#[derive(Clone)]
pub struct Weather {
    pub place: String, pub temp: f64, pub feels: f64, pub code: u32, pub day: bool,
    /// next hours: (label, temperature, code, rain chance %, daytime)
    pub hours: Vec<(String, f64, u32, u32, bool)>,
    /// minutes until rain starts, if soon
    pub rain_in: Option<i64>,
    pub unit: char,
}

/// One program in the per-app volume mixer.
#[derive(Clone)]
pub struct MixApp { pub key: String, pub name: String, pub icon: Option<Image>, pub volume: f32, pub muted: bool, pub active: bool }

#[derive(Clone)]
pub struct ShelfItem {
    pub path: String,
    pub name: String,
    pub icon: Option<Image>,
}

#[derive(Clone)]
pub struct Clip {
    pub text: String,
    pub time: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase { Timer, Focus, Break }

#[derive(Clone)]
pub struct Timer {
    pub phase: Phase,
    pub total: f64,
    pub end: Option<Instant>,
    pub paused_left: Option<f64>,
}

impl Timer {
    pub fn left(&self) -> f64 {
        match self.end {
            Some(e) => e.saturating_duration_since(Instant::now()).as_secs_f64(),
            None => self.paused_left.unwrap_or(self.total),
        }
    }
    pub fn running(&self) -> bool { self.end.is_some() }
}

#[derive(Clone, Default)]
pub struct Stats {
    pub cpu: f32,
    pub gpu: f32,
    pub ram: f32,
    pub ram_used: f64,
    pub ram_total: f64,
    pub disk_free: f64,
    pub disk_total: f64,
    pub down: f64,
    pub up: f64,
    pub uptime: u64,
    pub hist_cpu: Vec<f32>,
    pub hist_gpu: Vec<f32>,
    pub hist_ram: Vec<f32>,
    pub hist_down: Vec<f32>,
    pub hist_up: Vec<f32>,
}

#[derive(Clone)]
pub struct Download {
    pub name: String,
    pub size: u64,
    pub speed: f64,
}

#[derive(Default)]
pub struct State {
    pub shelf: Vec<ShelfItem>,
    pub clips: Vec<Clip>,
    pub timer: Option<Timer>,
    pub focus: bool,
    pub stats: Stats,
    pub downloads: Vec<Download>,
    pub mirror: Option<Image>,
    pub mirror_status: String,
    pub media: Media,
    pub notifs: Vec<Notif>,
    pub toasts_off: bool,
    pub events: Vec<Event>,
    pub agents: Vec<Agent>,
    pub approvals: Vec<Approval>,
    pub hooks_installed: bool,
    pub privacy: Privacy,
    pub devices: Vec<Device>,
    pub toggles: Toggles,
    pub audio: Audio,
    pub fullscreen: bool,
    pub phones: Vec<Phone>,
    pub phone_notifs: Vec<PhoneNotif>,
    pub phone_media: Option<PhoneMedia>,
    /// file transfers in progress: (name, done bytes, total bytes, incoming)
    pub transfers: Vec<(String, u64, u64, bool)>,
    /// the phone link could not open its network port (another KDE Connect running?)
    pub phone_error: Option<String>,
    /// per-app volume (filled only while the mixer is on screen)
    pub mixer: Vec<MixApp>,
    pub weather: Option<Weather>,
    pub meeting: Option<Meeting>,
    pub recording: Option<Recording>,
    /// meeting notes being written: (progress text, is error)
    pub notes_status: Option<(String, bool)>,
    pub call: Option<Call>,
    pub sms_threads: Vec<SmsThread>,
    /// messages of conversations that were opened (thread id -> oldest first)
    pub sms: std::collections::HashMap<i64, Vec<Sms>>,

    // transient UI triggers
    pub hud: Option<(HudKind, Instant)>,
    pub banner: Option<(Banner, Instant)>,
    /// banners waiting for a meeting reminder to finish
    pub queued: Vec<Banner>,
}

impl State {
    /// Show a banner. A meeting reminder on screen isn't covered up: the new banner waits its turn.
    pub fn show(&mut self, b: Banner) {
        let meeting_up = matches!(&self.banner, Some((Banner::Meeting(_), t)) if t.elapsed() < std::time::Duration::from_secs(30));
        if meeting_up && !matches!(b, Banner::Meeting(_) | Banner::Call(_)) {
            if self.queued.len() < 4 { self.queued.push(b); }
        } else {
            self.banner = Some((b, Instant::now()));
        }
    }

    /// Called by the UI when the current banner has run its time.
    pub fn next_banner(&mut self) {
        if !self.queued.is_empty() { let b = self.queued.remove(0); self.banner = Some((b, Instant::now())); }
    }
}

#[derive(Clone)]
pub enum Banner {
    Notif(Notif),
    Agent(Agent),
    Phone(PhoneNotif),
    /// Winotch's own messages (timer, focus, downloads). `open` is a file to reveal on click.
    Info { glyph: char, title: String, body: String, open: Option<String> },
    /// a meeting is about to start
    Meeting(Meeting),
    /// the phone is ringing
    Call(Call),
    /// a newer Winotch is out (version)
    Update(String),
}

/// A call on the paired phone.
#[derive(Clone)]
pub struct Call { pub device: String, pub name: String, pub number: String, pub talking: bool, pub since: Instant, pub muted: bool }

/// One text message (SMS/MMS) on the phone.
#[derive(Clone, Default, PartialEq)]
pub struct Sms { pub thread: i64, pub body: String, pub date: i64, pub outgoing: bool, pub addresses: Vec<String>, pub read: bool }

/// A conversation: its newest message and who it's with.
#[derive(Clone, Default)]
pub struct SmsThread { pub id: i64, pub name: String, pub addresses: Vec<String>, pub last: Sms }

pub static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::default()));

pub fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut g)
}
