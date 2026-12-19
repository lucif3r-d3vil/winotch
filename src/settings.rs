//! Persistent user settings (%LOCALAPPDATA%\Winotch\settings.json).

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{json, Value};

use crate::{theme, util};

/// Take over the volume and media keys so Windows' own flyouts never appear.
pub static REPLACE_VOLUME_OSD: AtomicBool = AtomicBool::new(true);
/// Phone link (opens network ports): off until the user turns it on in More > Phone.
pub static PHONE_LINK: AtomicBool = AtomicBool::new(false);
/// After Claude finishes, hold the session up to 2 minutes for a reply typed in the notch.
pub static CLAUDE_REPLY: AtomicBool = AtomicBool::new(false);
/// Step aside while a fullscreen app or game runs.
pub static HIDE_FULLSCREEN: AtomicBool = AtomicBool::new(true);
/// Which display the notch lives on: 0 = main display, n = the n-th display.
pub static MONITOR: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

fn path() -> std::path::PathBuf { util::data_dir().join("settings.json") }

pub fn load() {
    let v: Value = std::fs::read_to_string(path()).ok().and_then(|s| serde_json::from_str(s.trim_start_matches('\u{feff}')).ok()).unwrap_or(json!({}));
    REPLACE_VOLUME_OSD.store(v.get("replace_volume_osd").and_then(|b| b.as_bool()).unwrap_or(true), Ordering::Relaxed);
    PHONE_LINK.store(v.get("phone_link").and_then(|b| b.as_bool()).unwrap_or(false), Ordering::Relaxed);
    CLAUDE_REPLY.store(v.get("claude_reply").and_then(|b| b.as_bool()).unwrap_or(false), Ordering::Relaxed);
    HIDE_FULLSCREEN.store(v.get("hide_fullscreen").and_then(|b| b.as_bool()).unwrap_or(true), Ordering::Relaxed);
    MONITOR.store(v.get("monitor").and_then(|b| b.as_u64()).unwrap_or(0).min(16) as u8, Ordering::Relaxed);
    crate::battery::ENABLED.store(v.get("battery_alerts").and_then(|b| b.as_bool()).unwrap_or(true), Ordering::Relaxed);
    crate::battery::FULL.store(v.get("battery_full").and_then(|b| b.as_bool()).unwrap_or(true), Ordering::Relaxed);
    crate::battery::LOW.store(v.get("battery_low").and_then(|b| b.as_u64()).unwrap_or(20).clamp(5, 50) as u8, Ordering::Relaxed);
    *crate::ics::LINKS.lock().unwrap() = v.get("calendars").and_then(|c| c.as_array()).map(|a| a.iter().filter_map(|s| s.as_str()).filter_map(crate::ics::normalize).collect()).unwrap_or_default();
    crate::command::HOTKEY.store(v.get("command_hotkey").and_then(|b| b.as_u64()).unwrap_or(1).min(3) as u8, Ordering::Relaxed);
    crate::command::CURRENCY.store(v.get("currency").and_then(|b| b.as_bool()).unwrap_or(false), Ordering::Relaxed);
    crate::update::AUTO.store(v.get("auto_update_check").and_then(|b| b.as_bool()).unwrap_or(false), Ordering::Relaxed);
    crate::screenshots::ENABLED.store(v.get("screenshots").and_then(|b| b.as_bool()).unwrap_or(true), Ordering::Relaxed);
    crate::screenshots::KEEP.store(v.get("screenshots_keep").and_then(|b| b.as_u64()).unwrap_or(10).min(50) as u8, Ordering::Relaxed);
    crate::weather::ENABLED.store(v.get("weather").and_then(|b| b.as_bool()).unwrap_or(false), Ordering::Relaxed);
    crate::weather::RAIN_ALERTS.store(v.get("weather_rain").and_then(|b| b.as_bool()).unwrap_or(true), Ordering::Relaxed);
    crate::weather::FAHRENHEIT.store(v.get("weather_unit").and_then(|b| b.as_str()) == Some("F"), Ordering::Relaxed);
    if let Some(p) = v.get("weather_place") {
        if let (Some(n), Some(la), Some(lo)) = (p.get("name").and_then(|x| x.as_str()), p.get("lat").and_then(|x| x.as_f64()), p.get("lon").and_then(|x| x.as_f64())) {
            *crate::weather::PLACE.lock().unwrap() = Some((n.to_string(), la, lo));
        }
    }
    crate::meeting::ENABLED.store(v.get("meeting_mode").and_then(|b| b.as_bool()).unwrap_or(true), Ordering::Relaxed);
    crate::whisper::MODEL.store(if v.get("speech_model").and_then(|b| b.as_str()) == Some("small") { 1 } else { 0 }, Ordering::Relaxed);
    {
        let mut c = crate::ai::CONFIG.lock().unwrap();
        c.provider = v.get("notes_provider").and_then(|p| p.as_str()).and_then(crate::ai::Provider::from_id);
        c.keys = crate::ai::PROVIDERS.iter().filter_map(|(p, _)| {
            let e = v.get("notes_keys")?.get(p.id())?;
            Some((*p, e.get("key").and_then(|k| k.as_str()).unwrap_or("").to_string(), e.get("model").and_then(|k| k.as_str()).unwrap_or("").to_string()))
        }).collect();
    }
    crate::phone::CALLS_TEXTS.store(v.get("phone_calls_texts").and_then(|b| b.as_bool()).unwrap_or(true), Ordering::Relaxed);
    crate::phone::CLIP_SYNC.store(v.get("phone_clipboard").and_then(|b| b.as_bool()).unwrap_or(false), Ordering::Relaxed);
    if let Some(t) = v.get("theme").and_then(|t| t.as_str()).and_then(theme::by_name) { theme::set_theme(t); }
    if let Some(a) = v.get("accent").and_then(|t| t.as_str()) {
        if let Some(i) = theme::ACCENTS.iter().position(|(n, _)| n.eq_ignore_ascii_case(a)) { theme::set_accent(i); }
    }
}

pub fn save() {
    let v = json!({
        "replace_volume_osd": REPLACE_VOLUME_OSD.load(Ordering::Relaxed),
        "theme": theme::name(theme::chosen()),
        "phone_clipboard": crate::phone::CLIP_SYNC.load(Ordering::Relaxed),
        "phone_calls_texts": crate::phone::CALLS_TEXTS.load(Ordering::Relaxed),
        "phone_link": PHONE_LINK.load(Ordering::Relaxed),
        "claude_reply": CLAUDE_REPLY.load(Ordering::Relaxed),
        "accent": theme::ACCENTS[theme::accent_index()].0,
        "hide_fullscreen": HIDE_FULLSCREEN.load(Ordering::Relaxed),
        "monitor": MONITOR.load(Ordering::Relaxed),
        "battery_alerts": crate::battery::ENABLED.load(Ordering::Relaxed),
        "battery_full": crate::battery::FULL.load(Ordering::Relaxed),
        "battery_low": crate::battery::LOW.load(Ordering::Relaxed),
        "calendars": crate::ics::LINKS.lock().unwrap().clone(),
        "screenshots": crate::screenshots::ENABLED.load(Ordering::Relaxed),
        "command_hotkey": crate::command::HOTKEY.load(Ordering::Relaxed),
        "currency": crate::command::CURRENCY.load(Ordering::Relaxed),
        "auto_update_check": crate::update::AUTO.load(Ordering::Relaxed),
        "screenshots_keep": crate::screenshots::KEEP.load(Ordering::Relaxed),
        "weather": crate::weather::ENABLED.load(Ordering::Relaxed),
        "weather_rain": crate::weather::RAIN_ALERTS.load(Ordering::Relaxed),
        "weather_unit": if crate::weather::FAHRENHEIT.load(Ordering::Relaxed) { "F" } else { "C" },
        "meeting_mode": crate::meeting::ENABLED.load(Ordering::Relaxed),
        "speech_model": if crate::whisper::MODEL.load(Ordering::Relaxed) == 1 { "small" } else { "base" },
        "notes_provider": crate::ai::CONFIG.lock().unwrap().provider.map(|p| p.id()),
        "notes_keys": crate::ai::CONFIG.lock().unwrap().keys.iter().map(|(p, k, m)| (p.id().to_string(), json!({"key": k, "model": m}))).collect::<serde_json::Map<String, Value>>(),
        "weather_place": crate::weather::PLACE.lock().unwrap().clone().map(|(n, la, lo)| json!({"name": n, "lat": la, "lon": lo})),
    });
    let _ = std::fs::write(path(), serde_json::to_string_pretty(&v).unwrap_or_default());
}
