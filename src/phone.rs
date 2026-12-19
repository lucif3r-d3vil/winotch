//! Phone link features on top of `kdc`: notifications (with replies), media, battery, clipboard,
//! files, links and "find my phone".

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::kdc::{self, packet};
use crate::state::{self, Banner, Call, PhoneMedia, PhoneNotif, Sms, SmsThread};
use crate::{clipboard, downloads, imaging, media, util};

/// Glyph used for phone banners (the UI opens the Phone section for these).
pub const GLYPH: char = '\u{E8EA}';
/// Our media player name as the phone sees it.
const PC_PLAYER: &str = "This PC";

/// Send PC copies to the phone automatically.
pub static CLIP_SYNC: AtomicBool = AtomicBool::new(false);
/// Calls and text messages from the phone.
pub static CALLS_TEXTS: AtomicBool = AtomicBool::new(true);
/// last 10 digits of a number -> contact name
static CONTACTS: LazyLock<Mutex<HashMap<String, (String, String)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

static LAST_FROM_PHONE: Mutex<Option<String>> = Mutex::new(None);
/// players on each phone: (device, player) -> status
static PLAYERS: LazyLock<Mutex<HashMap<(String, String), (PhoneMedia, Instant)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
/// phones that asked to follow the PC's media
static FOLLOWERS: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

fn name_of(dev: &str) -> String {
    state::with(|st| st.phones.iter().find(|p| p.id == dev).map(|p| p.name.clone())).unwrap_or_else(|| "your phone".into())
}

fn info(glyph: char, title: String, body: String, open: Option<String>) {
    state::with(|st| if !st.focus { st.show(Banner::Info { glyph, title, body, open }); });
    util::wake();
}

/// The first paired phone that is connected right now.
pub fn target() -> Option<String> {
    state::with(|st| st.phones.iter().find(|p| p.paired && p.connected).map(|p| p.id.clone()))
}

pub fn on_connect(dev: &str) {
    kdc::send(dev, packet("kdeconnect.notification.request", json!({ "request": true })));
    kdc::send(dev, packet("kdeconnect.mpris.request", json!({ "requestPlayerList": true })));
    kdc::send(dev, packet("kdeconnect.battery.request", json!({ "request": true })));
    if CALLS_TEXTS.load(Ordering::Relaxed) {
        kdc::send(dev, packet("kdeconnect.contacts.request_all_uids_timestamps", json!({})));
        kdc::send(dev, packet("kdeconnect.sms.request_conversations", json!({})));
    }
}

pub fn on_disconnect(dev: &str) {
    state::with(|st| {
        st.phone_notifs.retain(|n| n.device != dev);
        if st.phone_media.as_ref().map(|m| m.device == dev).unwrap_or(false) { st.phone_media = None; }
        if st.call.as_ref().map(|c| c.device == dev).unwrap_or(false) { st.call = None; }
    });
    PLAYERS.lock().unwrap().retain(|(d, _), _| d != dev);
    FOLLOWERS.lock().unwrap().remove(dev);
    util::wake();
}

pub fn pair_requested(_dev: &str, name: &str) {
    // shown even in focus mode: it needs an answer
    state::with(|st| st.show(Banner::Info { glyph: GLYPH, title: format!("{name} wants to pair"), body: "Open the notch to compare the code and accept".into(), open: None }));
    util::wake();
}

pub fn on_packet(dev: &str, p: &Value) {
    let b = &p["body"];
    match p["type"].as_str().unwrap_or("") {
        "kdeconnect.battery" => {
            let charge = b["currentCharge"].as_i64().unwrap_or(-1) as i32;
            let charging = b["isCharging"].as_bool().unwrap_or(false);
            state::with(|st| if let Some(ph) = st.phones.iter_mut().find(|x| x.id == dev) { ph.battery = (charge >= 0).then_some((charge, charging)); });
            util::wake();
        }
        "kdeconnect.clipboard" | "kdeconnect.clipboard.connect" => {
            if p["type"] == "kdeconnect.clipboard.connect" && b["timestamp"].as_u64().unwrap_or(0) == 0 { return; }
            if let Some(text) = b["content"].as_str().filter(|t| !t.is_empty()) {
                *LAST_FROM_PHONE.lock().unwrap() = Some(text.to_string());
                clipboard::set_text(text);
            }
        }
        "kdeconnect.share.request" => on_share(dev, p),
        "kdeconnect.notification" => on_notification(dev, p),
        "kdeconnect.mpris" => on_mpris(dev, p),
        "kdeconnect.mpris.request" => on_pc_media_request(dev, b),
        "kdeconnect.telephony" if CALLS_TEXTS.load(Ordering::Relaxed) => on_call(dev, b),
        "kdeconnect.sms.messages" if CALLS_TEXTS.load(Ordering::Relaxed) => on_sms(b),
        "kdeconnect.contacts.response_uids_timestamps" => {
            // ask for every contact's card; names are what we're after
            let uids: Vec<Value> = b["uids"].as_array().cloned().unwrap_or_default();
            if !uids.is_empty() { kdc::send(dev, packet("kdeconnect.contacts.request_vcards_by_uid", json!({ "uids": uids }))); }
        }
        "kdeconnect.contacts.response_vcards" => on_vcards(b),
        "kdeconnect.ping" => info(GLYPH, format!("Ping from {}", name_of(dev)), b["message"].as_str().unwrap_or("Hello!").to_string(), None),
        _ => {}
    }
}

// ----------------------------------------------------------------- notifications

fn on_notification(dev: &str, p: &Value) {
    let b = &p["body"];
    let Some(id) = b["id"].as_str().map(String::from) else { return };
    if b["isCancel"].as_bool().unwrap_or(false) {
        state::with(|st| st.phone_notifs.retain(|n| !(n.device == dev && n.id == id)));
        util::wake();
        return;
    }
    let s = |k: &str| b[k].as_str().unwrap_or("").to_string();
    let mut title = s("title");
    let mut text = s("text");
    if title.is_empty() && text.is_empty() { text = s("ticker"); }
    if title.is_empty() { title = s("appName"); }
    let n = PhoneNotif {
        device: dev.to_string(), id: id.clone(), app: s("appName"), title, text,
        reply_id: b["requestReplyId"].as_str().filter(|r| !r.is_empty()).map(String::from),
        clearable: b["isClearable"].as_bool().unwrap_or(true),
        time: b["time"].as_str().and_then(|t| t.parse().ok()).or_else(|| b["time"].as_u64()).unwrap_or_else(|| util::unix_now() * 1000),
        icon: None,
    };
    let silent = b["silent"].as_bool().unwrap_or(false);
    let key = n.key();
    state::with(|st| {
        let icon = st.phone_notifs.iter().find(|x| x.key() == key).and_then(|x| x.icon.clone());
        st.phone_notifs.retain(|x| x.key() != key);
        let mut n2 = n.clone();
        n2.icon = icon;
        st.phone_notifs.insert(0, n2.clone());
        st.phone_notifs.truncate(40);
        if !silent && !st.focus { st.show(Banner::Phone(n2)); }
    });
    util::wake();
    // app icon arrives as a small PNG payload
    if p.get("payloadTransferInfo").is_some() {
        let (dev, p) = (dev.to_string(), p.clone());
        std::thread::spawn(move || {
            util::init_mta();
            let mut bytes = Vec::new();
            if kdc::fetch_payload(&dev, &p, 8 << 20, |c| { bytes.extend_from_slice(c); Ok(()) }).is_ok() {
                if let Some(img) = imaging::decode_square(&bytes, 64) {
                    state::with(|st| {
                        for x in st.phone_notifs.iter_mut().filter(|x| x.key() == key) { x.icon = Some(img.clone()); }
                        if let Some((Banner::Phone(x), _)) = st.banner.as_mut() { if x.key() == key { x.icon = Some(img.clone()); } }
                    });
                    util::wake();
                }
            }
        });
    }
}

/// Reply to a phone notification (WhatsApp, Messages, Telegram...). The phone sends it.
pub fn reply(key: &str, text: &str) -> bool {
    let Some(n) = state::with(|st| st.phone_notifs.iter().find(|n| n.key() == key).cloned()) else { return false };
    let Some(rid) = n.reply_id.clone() else { return false };
    let ok = kdc::send(&n.device, packet("kdeconnect.notification.reply", json!({ "requestReplyId": rid, "message": text })));
    if ok { info(GLYPH, format!("Replied to {}", n.title), util::truncate(text, 80), None); }
    ok
}

pub fn dismiss(key: &str) {
    let Some(n) = state::with(|st| st.phone_notifs.iter().find(|n| n.key() == key).cloned()) else { return };
    if n.clearable { kdc::send(&n.device, packet("kdeconnect.notification.request", json!({ "cancel": n.id }))); }
    state::with(|st| st.phone_notifs.retain(|x| x.key() != key));
    util::wake();
}

pub fn dismiss_all() {
    let keys: Vec<String> = state::with(|st| st.phone_notifs.iter().filter(|n| n.clearable).map(|n| n.key()).collect());
    for k in keys { dismiss(&k); }
}

// ----------------------------------------------------------------- phone media

fn on_mpris(dev: &str, p: &Value) {
    let b = &p["body"];
    if let Some(list) = b["playerList"].as_array() {
        let names: Vec<String> = list.iter().filter_map(|x| x.as_str().map(String::from)).collect();
        PLAYERS.lock().unwrap().retain(|(d, pl), _| d != dev || names.contains(pl));
        for pl in &names { kdc::send(dev, packet("kdeconnect.mpris.request", json!({ "player": pl, "requestNowPlaying": true }))); }
        refresh_media();
    }
    let Some(player) = b["player"].as_str().map(String::from) else { return };
    // album art arriving as a payload
    if b["transferringAlbumArt"].as_bool().unwrap_or(false) {
        let (dev, p, url) = (dev.to_string(), p.clone(), b["albumArtUrl"].as_str().unwrap_or("").to_string());
        std::thread::spawn(move || {
            util::init_mta();
            let mut bytes = Vec::new();
            if kdc::fetch_payload(&dev, &p, 8 << 20, |c| { bytes.extend_from_slice(c); Ok(()) }).is_ok() {
                if let Some(img) = imaging::decode_square(&bytes, 192) {
                    if let Some((m, _)) = PLAYERS.lock().unwrap().get_mut(&(dev.clone(), player.clone())) { if m.art_url == url { m.art = Some(img); } }
                    refresh_media();
                }
            }
        });
        return;
    }
    let mut want_art = None;
    {
        let mut players = PLAYERS.lock().unwrap();
        let (m, t) = players.entry((dev.to_string(), player.clone())).or_insert_with(|| (PhoneMedia { device: dev.to_string(), player: player.clone(), ..Default::default() }, Instant::now()));
        if let Some(x) = b["title"].as_str() { m.title = x.to_string(); }
        if let Some(x) = b["artist"].as_str() { m.artist = x.to_string(); }
        if let Some(x) = b["isPlaying"].as_bool() { m.playing = x; *t = Instant::now(); }
        if let Some(x) = b["pos"].as_f64() { m.pos = x / 1000.0; m.pos_at = Some(Instant::now()); }
        if let Some(x) = b["length"].as_f64() { m.len = x / 1000.0; }
        if let Some(u) = b["albumArtUrl"].as_str() {
            if u != m.art_url { m.art_url = u.to_string(); m.art = None; if !u.is_empty() { want_art = Some(u.to_string()); } }
        }
    }
    if let Some(u) = want_art { kdc::send(dev, packet("kdeconnect.mpris.request", json!({ "player": player, "albumArtUrl": u }))); }
    refresh_media();
}

/// Show the phone player that is playing (or played most recently).
fn refresh_media() {
    let best = {
        let players = PLAYERS.lock().unwrap();
        players.values().filter(|(m, _)| !m.title.is_empty())
            .max_by_key(|(m, t)| (m.playing, *t)).map(|(m, _)| m.clone())
    };
    state::with(|st| st.phone_media = best);
    util::wake();
}

pub fn media_cmd(action: &str) {
    let Some(m) = state::with(|st| st.phone_media.clone()) else { return };
    kdc::send(&m.device, packet("kdeconnect.mpris.request", json!({ "player": m.player, "action": action })));
    if action == "PlayPause" {
        if let Some((pm, _)) = PLAYERS.lock().unwrap().get_mut(&(m.device.clone(), m.player.clone())) { pm.pos = pm.position_now(); pm.pos_at = Some(Instant::now()); pm.playing = !pm.playing; }
        refresh_media();
    }
}

// ----------------------------------------------------------------- the phone controlling the PC's media

fn pc_status() -> Value {
    let m = state::with(|st| st.media.clone());
    json!({
        "player": PC_PLAYER, "title": m.title, "artist": m.artist, "album": "",
        "isPlaying": m.playing, "pos": (m.position_now() * 1000.0) as i64, "length": (m.dur * 1000.0) as i64,
        "canPause": m.active, "canPlay": m.active, "canGoNext": m.active, "canGoPrevious": m.active, "canSeek": m.can_seek,
        "volume": (state::with(|st| st.audio.volume) * 100.0).round() as i64,
    })
}

fn on_pc_media_request(dev: &str, b: &Value) {
    if b["requestPlayerList"].as_bool().unwrap_or(false) {
        kdc::send(dev, packet("kdeconnect.mpris", json!({ "playerList": [PC_PLAYER], "supportAlbumArtPayload": false })));
    }
    if b["player"].as_str() != Some(PC_PLAYER) { return; }
    FOLLOWERS.lock().unwrap().insert(dev.to_string());
    if let Some(a) = b["action"].as_str() {
        let playing = state::with(|st| st.media.playing);
        match a {
            "PlayPause" => media::command(media::Cmd::Toggle),
            "Play" if !playing => media::command(media::Cmd::Toggle),
            "Pause" | "Stop" if playing => media::command(media::Cmd::Toggle),
            "Next" => media::command(media::Cmd::Next),
            "Previous" => media::command(media::Cmd::Prev),
            _ => {}
        }
    }
    if let Some(v) = b["setVolume"].as_f64() { crate::audio::send(crate::audio::Cmd::SetVolume((v / 100.0).clamp(0.0, 1.0) as f32)); }
    if let Some(ms) = b["SetPosition"].as_f64() { media::command(media::Cmd::Seek(ms / 1000.0)); }
    if b["requestNowPlaying"].as_bool().unwrap_or(false) || b["action"].is_string() {
        kdc::send(dev, packet("kdeconnect.mpris", pc_status()));
    }
}

/// Keep phones that follow the PC's media up to date.
fn media_pusher() {
    std::thread::spawn(|| {
        let mut last = String::new();
        loop {
            std::thread::sleep(Duration::from_millis(1000));
            let followers: Vec<String> = FOLLOWERS.lock().unwrap().iter().cloned().collect();
            if followers.is_empty() { continue; }
            let sig = state::with(|st| format!("{}|{}|{}|{}", st.media.title, st.media.artist, st.media.playing, st.media.active));
            if sig == last { continue; }
            last = sig;
            let p = packet("kdeconnect.mpris", pc_status());
            for f in followers { kdc::send(&f, p.clone()); }
        }
    });
}

// ----------------------------------------------------------------- clipboard

/// Called for every new PC copy (private copies never get here).
pub fn clipboard_changed(text: &str) {
    if !CLIP_SYNC.load(Ordering::Relaxed) { return; }
    if LAST_FROM_PHONE.lock().unwrap().as_deref() == Some(text) { return; }
    kdc::broadcast(packet("kdeconnect.clipboard", json!({ "content": text })));
}

fn looks_like_url(s: &str) -> bool {
    let s = s.trim();
    (s.starts_with("http://") || s.starts_with("https://")) && !s.contains(char::is_whitespace)
}

/// "Send clipboard" button: links open on the phone, anything else lands on its clipboard.
pub fn send_clipboard() {
    let Some(dev) = target() else { return };
    let Some(text) = clipboard::text().filter(|t| !t.trim().is_empty()) else { info(GLYPH, "Clipboard is empty".into(), "Copy something first".into(), None); return };
    if looks_like_url(&text) {
        kdc::send(&dev, packet("kdeconnect.share.request", json!({ "url": text.trim() })));
        info(GLYPH, format!("Opened on {}", name_of(&dev)), util::truncate(text.trim(), 80), None);
    } else {
        kdc::send(&dev, packet("kdeconnect.clipboard", json!({ "content": text })));
        info(GLYPH, format!("Copied to {}", name_of(&dev)), util::truncate(&text, 80), None);
    }
}

pub fn ring() {
    if let Some(dev) = target() {
        kdc::send(&dev, packet("kdeconnect.findmyphone.request", json!({})));
        info(GLYPH, format!("Ringing {}", name_of(&dev)), "Tap the notification on the phone to stop it".into(), None);
    }
}

// ----------------------------------------------------------------- files and links

fn on_share(dev: &str, p: &Value) {
    let b = &p["body"];
    let from = name_of(dev);
    if let Some(url) = b["url"].as_str() {
        if looks_like_url(url) { util::open(url); info(GLYPH, format!("Link from {from}"), util::truncate(url, 80), None); }
        return;
    }
    if let Some(text) = b["text"].as_str() {
        *LAST_FROM_PHONE.lock().unwrap() = Some(text.to_string());
        clipboard::set_text(text);
        info(GLYPH, format!("Text from {from}"), "Copied to the clipboard".into(), None);
        return;
    }
    if p.get("payloadTransferInfo").is_none() { return; }
    let name = safe_name(b["filename"].as_str().unwrap_or("file"));
    let size = p["payloadSize"].as_u64().unwrap_or(0);
    let (dev, p) = (dev.to_string(), p.clone());
    std::thread::spawn(move || {
        let Some(dir) = downloads::downloads_dir() else { return };
        let path = unique(&dir, &name);
        let Ok(mut f) = std::fs::File::create(&path) else { return };
        state::with(|st| st.transfers.push((name.clone(), 0, size, true)));
        let mut done = 0u64;
        let mut last = Instant::now();
        let res = kdc::fetch_payload(&dev, &p, u64::MAX, |c| {
            f.write_all(c)?;
            done += c.len() as u64;
            if last.elapsed() > Duration::from_millis(150) {
                last = Instant::now();
                state::with(|st| if let Some(t) = st.transfers.iter_mut().find(|t| t.0 == name && t.3) { t.1 = done; });
                util::wake();
            }
            Ok(())
        });
        drop(f);
        // Mark of the Web: Windows warns before running anything that came from the phone
        let _ = std::fs::write(format!("{}:Zone.Identifier", path.display()), "[ZoneTransfer]\r\nZoneId=3\r\n");
        state::with(|st| st.transfers.retain(|t| !(t.0 == name && t.3)));
        match res {
            Ok(_) => info('\u{E896}', format!("Received {name}"), format!("from {from} \u{00B7} saved to Downloads"), Some(path.display().to_string())),
            Err(e) => { util::log(&format!("phone: receive failed: {e}")); let _ = std::fs::remove_file(&path); info(GLYPH, format!("Couldn't receive {name}"), e.to_string(), None); }
        }
    });
}

fn safe_name(n: &str) -> String {
    let base = Path::new(n).file_name().and_then(|x| x.to_str()).unwrap_or("file");
    let s: String = base.chars().map(|c| if "<>:\"/\\|?*".contains(c) || c.is_control() { '_' } else { c }).collect();
    if s.trim_matches('.').is_empty() { "file".into() } else { s }
}

fn unique(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    if !p.exists() { return p; }
    let stem = Path::new(name).file_stem().and_then(|s| s.to_str()).unwrap_or("file").to_string();
    let ext = Path::new(name).extension().and_then(|s| s.to_str()).map(|e| format!(".{e}")).unwrap_or_default();
    (1..1000).map(|i| dir.join(format!("{stem} ({i}){ext}"))).find(|p| !p.exists()).unwrap_or(p)
}

/// Send files to the connected phone (dropped on the Phone section).
pub fn send_files(paths: &[PathBuf]) {
    let Some(dev) = target() else { return };
    let files: Vec<&PathBuf> = paths.iter().filter(|p| p.is_file()).collect();
    let total: u64 = files.iter().filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).sum();
    let count = files.len();
    for p in files {
        let Ok(f) = std::fs::File::open(p) else { continue };
        let size = f.metadata().map(|m| m.len()).unwrap_or(0);
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("file").to_string();
        let modified = f.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64).unwrap_or(0);
        let pk = packet("kdeconnect.share.request", json!({ "filename": name, "lastModified": modified, "open": false, "numberOfFiles": count, "totalPayloadSize": total }));
        state::with(|st| st.transfers.push((name.clone(), 0, size, false)));
        let (n2, n3, to) = (name.clone(), name.clone(), name_of(&dev));
        let progress = Box::new(move |done: u64| {
            state::with(|st| if let Some(t) = st.transfers.iter_mut().find(|t| t.0 == n2 && !t.3) { t.1 = done; });
            if done >= size {
                state::with(|st| st.transfers.retain(|t| !(t.0 == n2 && !t.3)));
                info(GLYPH, format!("Sent {n2}"), format!("to {to}"), None);
            }
            util::wake();
        });
        if !kdc::send_payload(&dev, pk, size, Box::new(f), progress) {
            state::with(|st| st.transfers.retain(|t| !(t.0 == n3 && !t.3)));
            info(GLYPH, format!("Couldn't send {n3}"), "The phone link is not ready".into(), None);
        }
    }
    util::wake();
}

/// Start the phone link (once), if the user has turned it on.
pub fn spawn() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    if !crate::settings::PHONE_LINK.load(Ordering::Relaxed) { return; }
    STARTED.call_once(|| { kdc::spawn(); media_pusher(); });
}

// ----------------------------------------------------------------- calls

/// Last 10 digits: "+91 98765-43210" and "098765 43210" are the same number.
fn number_key(n: &str) -> String {
    let d: String = n.chars().filter(|c| c.is_ascii_digit()).collect();
    if d.len() > 10 { d[d.len() - 10..].to_string() } else { d }
}

/// The contact's name for a number, or the number itself.
pub fn contact_name(number: &str) -> String {
    let k = number_key(number);
    if k.len() >= 5 { if let Some(n) = CONTACTS.lock().unwrap().get(&k) { return n.0.clone(); } }
    number.to_string()
}

/// Contacts whose name contains `q`: (name, number), best first.
pub fn find_contacts(q: &str, max: usize) -> Vec<(String, String)> {
    let q = q.trim().to_lowercase();
    if q.is_empty() { return Vec::new(); }
    let c = CONTACTS.lock().unwrap();
    let mut v: Vec<(String, String)> = c.values().filter(|(n, _)| n.to_lowercase().contains(&q)).cloned().collect();
    v.sort_by_key(|(n, _)| (!n.to_lowercase().starts_with(&q), n.len()));
    v.dedup_by(|a, b| a.0 == b.0);
    v.truncate(max);
    v
}

fn on_vcards(b: &Value) {
    let Some(obj) = b.as_object() else { return };
    let mut c = CONTACTS.lock().unwrap();
    for (k, v) in obj {
        if k == "uids" { continue; }
        let Some(card) = v.as_str() else { continue };
        let mut name = String::new();
        let mut tels = Vec::new();
        for line in card.lines() {
            let line = line.trim_end_matches('\r');
            if let Some(n) = line.strip_prefix("FN:").or_else(|| line.strip_prefix("FN;CHARSET=UTF-8:")) { name = n.trim().to_string(); }
            else if line.starts_with("TEL") { if let Some((_, num)) = line.split_once(':') { tels.push(num.trim().to_string()); } }
        }
        if name.is_empty() { continue; }
        for t in tels { let key = number_key(&t); if key.len() >= 5 { c.insert(key, (name.clone(), t.replace(' ', ""))); } }
    }
    let n = c.len();
    drop(c);
    util::log(&format!("phone: {n} contact numbers"));
    // conversations that arrived first get their names now
    state::with(|st| for t in st.sms_threads.iter_mut() { t.name = thread_name(&t.addresses); });
    util::wake();
}

fn on_call(dev: &str, b: &Value) {
    let event = b["event"].as_str().unwrap_or("");
    let cancel = b["isCancel"].as_bool().unwrap_or(false) || b["isCancel"].as_str() == Some("true");
    let number = b["phoneNumber"].as_str().unwrap_or("").to_string();
    let name = b["contactName"].as_str().filter(|s| !s.is_empty()).map(String::from).unwrap_or_else(|| contact_name(&number));
    let name = if name.is_empty() { "Unknown caller".to_string() } else { name };
    match (event, cancel) {
        (_, true) => state::with(|st| {
            st.call = None;
            if matches!(st.banner, Some((Banner::Call(_), _))) { st.banner = None; }
        }),
        ("ringing", _) => state::with(|st| {
            let c = Call { device: dev.to_string(), name, number, talking: false, since: Instant::now(), muted: false };
            st.call = Some(c.clone());
            // calls break through focus mode
            st.show(Banner::Call(c));
        }),
        ("talking", _) => state::with(|st| {
            st.call = Some(Call { device: dev.to_string(), name, number, talking: true, since: Instant::now(), muted: false });
            if matches!(st.banner, Some((Banner::Call(_), _))) { st.banner = None; }
        }),
        ("missedCall", _) => {
            let n = PhoneNotif { device: dev.to_string(), id: format!("missed-{}", util::unix_now()), app: "Phone".into(), title: "Missed call".into(),
                text: name.clone(), reply_id: None, clearable: true, time: util::unix_now() * 1000, icon: None };
            state::with(|st| {
                st.phone_notifs.insert(0, n);
                st.phone_notifs.truncate(40);
                if !st.focus { st.show(Banner::Info { glyph: '\u{E717}', title: "Missed call".into(), body: name, open: None }); }
            });
        }
        _ => {}
    }
    util::wake();
}

/// Silence the ringing phone (KDE Connect can't answer or decline a call).
pub fn mute_ringer() {
    let dev = state::with(|st| {
        let c = st.call.as_mut()?;
        c.muted = true;
        if let Some((Banner::Call(b), _)) = st.banner.as_mut() { b.muted = true; }
        Some(c.device.clone())
    });
    if let Some(d) = dev { kdc::send(&d, packet("kdeconnect.telephony.request_mute", json!({}))); }
    util::wake();
}

// ----------------------------------------------------------------- text messages

fn thread_name(addresses: &[String]) -> String {
    let names: Vec<String> = addresses.iter().map(|a| contact_name(a)).collect();
    if names.is_empty() { "Unknown".into() } else { names.join(", ") }
}

fn on_sms(b: &Value) {
    let Some(list) = b["messages"].as_array() else { return };
    let num = |v: &Value| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())).unwrap_or(0);
    let msgs: Vec<Sms> = list.iter().map(|m| Sms {
        thread: num(&m["thread_id"]),
        body: m["body"].as_str().unwrap_or("").to_string(),
        date: num(&m["date"]),
        // Android message types: 1 inbox, 2 sent, 4 outbox, 5 failed, 6 queued
        outgoing: matches!(num(&m["type"]), 2 | 4 | 5 | 6),
        addresses: m["addresses"].as_array().map(|a| a.iter().filter_map(|x| x["address"].as_str().map(String::from)).collect()).unwrap_or_default(),
        read: m["read"].as_bool().unwrap_or(true) || num(&m["read"]) == 1,
    }).filter(|m| m.thread != 0).collect();
    if msgs.is_empty() { return; }
    state::with(|st| {
        for m in msgs {
            match st.sms_threads.iter_mut().find(|t| t.id == m.thread) {
                Some(t) => { if m.date >= t.last.date { t.last = m.clone(); } if t.addresses.is_empty() { t.addresses = m.addresses.clone(); t.name = thread_name(&t.addresses); } }
                None => st.sms_threads.push(SmsThread { id: m.thread, name: thread_name(&m.addresses), addresses: m.addresses.clone(), last: m.clone() }),
            }
            let v = st.sms.entry(m.thread).or_default();
            // the phone's copy of a text sent from here replaces the one shown right away
            if m.outgoing { v.retain(|x| !(x.outgoing && x.body == m.body && x.date != m.date && (x.date - m.date).abs() < 120_000)); }
            if !v.iter().any(|x| x.date == m.date && x.body == m.body) { v.push(m); }
            v.sort_by_key(|x| x.date);
            if v.len() > 60 { let cut = v.len() - 60; v.drain(..cut); }
        }
        st.sms_threads.sort_by(|a, b| b.last.date.cmp(&a.last.date));
        st.sms_threads.truncate(60);
    });
    util::wake();
}

/// Load the recent messages of one conversation (and count it as read here).
pub fn open_thread(id: i64) {
    state::with(|st| if let Some(t) = st.sms_threads.iter_mut().find(|t| t.id == id) { t.last.read = true; });
    if let Some(d) = target() { kdc::send(&d, packet("kdeconnect.sms.request_conversation", json!({ "threadID": id, "numberToRequest": 30 }))); }
}

/// Send a text from the phone. `to` is one or more numbers.
pub fn send_sms(to: &[String], body: &str) -> bool {
    let Some(d) = target() else { return false };
    let addresses: Vec<Value> = to.iter().map(|a| json!({ "address": a })).collect();
    kdc::send(&d, packet("kdeconnect.sms.request", json!({ "version": 2, "addresses": addresses, "messageBody": body })));
    // the phone reports the sent message itself; ask again in case it doesn't
    let thread = state::with(|st| {
        let id = st.sms_threads.iter().find(|t| t.addresses == to).map(|t| t.id)?;
        // show it straight away; the phone's own copy replaces it
        let m = Sms { thread: id, body: body.to_string(), date: util::unix_now() as i64 * 1000, outgoing: true, addresses: to.to_vec(), read: true };
        st.sms.entry(id).or_default().push(m.clone());
        if let Some(t) = st.sms_threads.iter_mut().find(|t| t.id == id) { t.last = m; }
        Some(id)
    });
    util::wake();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(3));
        match thread { Some(t) => open_thread(t), None => { if let Some(d) = target() { kdc::send(&d, packet("kdeconnect.sms.request_conversations", json!({}))); } } }
    });
    true
}
