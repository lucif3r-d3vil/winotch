//! Now playing: Windows media sessions (Spotify, browsers, any SMTC app) + synced lyrics.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use windows::core::HSTRING;
use windows::Foundation::{TimeSpan, Uri};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session, GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Media::MediaPlaybackAutoRepeatMode;
use windows::Storage::Streams::DataReader;
use windows::Web::Http::HttpClient;

use crate::{imaging, state, util};

pub enum Cmd { Toggle, Next, Prev, Seek(f64), Shuffle(bool), Repeat(i32) }

fn session() -> Option<Session> {
    let mgr = Manager::RequestAsync().ok()?.get().ok()?;
    mgr.GetCurrentSession().ok()
}

pub fn command(cmd: Cmd) {
    std::thread::spawn(move || {
        util::init_mta();
        let Some(s) = session() else { return };
        let r = match cmd {
            Cmd::Toggle => s.TryTogglePlayPauseAsync().and_then(|a| a.get()),
            Cmd::Next => s.TrySkipNextAsync().and_then(|a| a.get()),
            Cmd::Prev => s.TrySkipPreviousAsync().and_then(|a| a.get()),
            Cmd::Seek(secs) => {
                let start = s.GetTimelineProperties().and_then(|t| t.StartTime()).map(|t| t.Duration).unwrap_or(0);
                s.TryChangePlaybackPositionAsync(start + (secs * 1e7) as i64).and_then(|a| a.get())
            }
            Cmd::Shuffle(on) => s.TryChangeShuffleActiveAsync(on).and_then(|a| a.get()),
            Cmd::Repeat(m) => s.TryChangeAutoRepeatModeAsync(MediaPlaybackAutoRepeatMode(m)).and_then(|a| a.get()),
        };
        if let Err(e) = r { util::log(&format!("media cmd: {e}")); }
    });
}

fn app_label(aumid: &str) -> String {
    let a = aumid.to_string();
    if a.starts_with("308046B0AF4A39CB") { return "Firefox".into(); }
    for (needle, name) in [("Spotify", "Spotify"), ("Chrome", "Chrome"), ("MSEdge", "Edge"), ("Brave", "Brave"), ("Opera", "Opera"), ("Music", "Media Player")] {
        if a.to_lowercase().contains(&needle.to_lowercase()) { return name.into(); }
    }
    if let Some(n) = imaging::app_name(&a) { return n; }
    let mut s = a.rsplit(['!', '\\', '/']).next().unwrap_or(&a).to_string();
    if s.to_lowercase().ends_with(".exe") { s.truncate(s.len() - 4); }
    let mut c = s.chars();
    match c.next() { Some(f) => f.to_uppercase().collect::<String>() + c.as_str(), None => "Media".into() }
}

fn read_thumbnail(props: &windows::Media::Control::GlobalSystemMediaTransportControlsSessionMediaProperties) -> Option<Vec<u8>> {
    let r = props.Thumbnail().ok()?;
    let stream = r.OpenReadAsync().ok()?.get().ok()?;
    let size = stream.Size().ok()? as u32;
    if size == 0 { return None; }
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0).ok()?).ok()?;
    let n = reader.LoadAsync(size).ok()?.get().ok()?;
    let mut buf = vec![0u8; n as usize];
    reader.ReadBytes(&mut buf).ok()?;
    Some(buf)
}

pub fn spawn() {
    std::thread::spawn(|| {
        util::init_mta();
        let mut mgr: Option<Manager> = None;
        let mut last_key = String::new();
        let mut art_tries = 0;
        loop {
            if mgr.is_none() { mgr = Manager::RequestAsync().ok().and_then(|a| a.get().ok()); }
            let s = mgr.as_ref().and_then(|m| m.GetCurrentSession().ok());
            match s {
                None => {
                    let changed = state::with(|st| { let was = st.media.active; st.media.active = false; st.media.playing = false; was });
                    if changed { util::wake(); }
                }
                Some(s) => poll(&s, &mut last_key, &mut art_tries),
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    });
}

fn poll(s: &Session, last_key: &mut String, art_tries: &mut i32) {
    let Ok(info) = s.GetPlaybackInfo() else { return };
    let playing = info.PlaybackStatus().map(|p| p == Status::Playing).unwrap_or(false);
    let can_seek = info.Controls().and_then(|c| c.IsPlaybackPositionEnabled()).unwrap_or(false);
    let shuffle = info.IsShuffleActive().ok().and_then(|r| r.Value().ok());
    let repeat = info.AutoRepeatMode().ok().and_then(|r| r.Value().ok()).map(|m| m.0);
    let props = s.TryGetMediaPropertiesAsync().ok().and_then(|a| a.get().ok());
    let title = props.as_ref().and_then(|p| p.Title().ok()).map(|h| h.to_string()).unwrap_or_default();
    let artist = props.as_ref().and_then(|p| p.Artist().ok()).map(|h| h.to_string()).unwrap_or_default();
    let aumid = s.SourceAppUserModelId().map(|h| h.to_string()).unwrap_or_default();
    let key = format!("{aumid}|{title}|{artist}");

    let (mut pos, mut dur) = (0.0, 0.0);
    if let Ok(tl) = s.GetTimelineProperties() {
        let start = tl.StartTime().map(|t| t.Duration).unwrap_or(0) as f64 / 1e7;
        dur = tl.EndTime().map(|t| t.Duration).unwrap_or(0) as f64 / 1e7 - start;
        pos = tl.Position().map(|t| t.Duration).unwrap_or(0) as f64 / 1e7 - start;
        if playing {
            if let Ok(upd) = tl.LastUpdatedTime() {
                let age = (util::now_filetime() - upd.UniversalTime) as f64 / 1e7;
                if upd.UniversalTime > 0 && (0.0..86400.0).contains(&age) { pos += age; }
            }
        }
        if dur < 1.0 { dur = 0.0; }
    }

    let new_track = key != *last_key;
    if new_track { *last_key = key.clone(); *art_tries = 4; }
    let mut art = None;
    if *art_tries > 0 {
        *art_tries -= 1;
        if let Some(bytes) = props.as_ref().and_then(read_thumbnail) {
            art = imaging::decode_square(&bytes, 200);
            if art.is_some() { *art_tries = 0; }
        }
    }

    let app = if new_track { app_label(&aumid) } else { String::new() };
    state::with(|st| {
        let m = &mut st.media;
        if new_track {
            m.art = None; m.tint = [1.0, 1.0, 1.0]; m.lyrics = None; m.app = app;
        }
        if let Some(a) = art { m.tint = imaging::accent(&a); m.art = Some(a); }
        m.active = true;
        m.playing = playing;
        m.title = if title.is_empty() { "Unknown title".into() } else { title.clone() };
        m.artist = artist.clone();
        m.can_seek = can_seek;
        m.shuffle = shuffle;
        m.repeat = repeat;
        m.dur = dur;
        // only resync the clock when the reported position drifts, to keep the scrubber smooth
        let predicted = m.position_now();
        if new_track || (pos - predicted).abs() > 1.2 || !playing { m.pos = pos; m.pos_at = Some(Instant::now()); }
        m.key = key.clone();
    });
    if new_track {
        util::wake();
        if !title.is_empty() { lyrics(key, title, artist, dur); }
    }
}

// ------------------------------------------------------------------ lyrics (lrclib.net)

static LYRICS_CACHE: LazyLock<Mutex<HashMap<String, Option<Arc<Vec<(f64, String)>>>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn lyrics(key: String, title: String, artist: String, dur: f64) {
    if let Some(hit) = LYRICS_CACHE.lock().unwrap().get(&key).cloned() {
        state::with(|st| if st.media.key == key { st.media.lyrics = hit });
        return;
    }
    std::thread::spawn(move || {
        util::init_mta();
        let mut url = format!("https://lrclib.net/api/get?track_name={}&artist_name={}", util::url_encode(&title), util::url_encode(&artist));
        if dur > 0.0 { url.push_str(&format!("&duration={}", dur.round() as i64)); }
        let parsed = fetch(&url).and_then(|body| {
            let v: serde_json::Value = serde_json::from_str(&body).ok()?;
            let lrc = v.get("syncedLyrics")?.as_str()?;
            let lines = parse_lrc(lrc);
            if lines.is_empty() { None } else { Some(Arc::new(lines)) }
        });
        LYRICS_CACHE.lock().unwrap().insert(key.clone(), parsed.clone());
        state::with(|st| if st.media.key == key { st.media.lyrics = parsed });
        util::wake();
    });
}

fn fetch(url: &str) -> Option<String> {
    let client = HttpClient::new().ok()?;
    let _ = client.DefaultRequestHeaders().ok()?.UserAgent().ok()?.TryParseAdd(&HSTRING::from("Winotch/0.1 (desktop notch app)"));
    let uri = Uri::CreateUri(&HSTRING::from(url)).ok()?;
    let op = client.GetStringAsync(&uri).ok()?;
    op.get().ok().map(|h| h.to_string())
}

fn parse_lrc(lrc: &str) -> Vec<(f64, String)> {
    let mut out = Vec::new();
    for line in lrc.lines() {
        let mut rest = line;
        let mut stamps = Vec::new();
        while let Some(stripped) = rest.strip_prefix('[') {
            let Some(end) = stripped.find(']') else { break };
            let tag = &stripped[..end];
            if let Some((m, s)) = tag.split_once(':') {
                if let (Ok(m), Ok(s)) = (m.parse::<f64>(), s.parse::<f64>()) { stamps.push(m * 60.0 + s); }
            }
            rest = &stripped[end + 1..];
        }
        for t in stamps { out.push((t, rest.trim().to_string())); }
    }
    out.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    out
}

#[allow(dead_code)]
fn _ts(t: TimeSpan) -> f64 { t.Duration as f64 / 1e7 }
