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

fn path() -> std::path::PathBuf { util::data_dir().join("settings.json") }

pub fn load() {
    let v: Value = std::fs::read_to_string(path()).ok().and_then(|s| serde_json::from_str(s.trim_start_matches('\u{feff}')).ok()).unwrap_or(json!({}));
    REPLACE_VOLUME_OSD.store(v.get("replace_volume_osd").and_then(|b| b.as_bool()).unwrap_or(true), Ordering::Relaxed);
    PHONE_LINK.store(v.get("phone_link").and_then(|b| b.as_bool()).unwrap_or(false), Ordering::Relaxed);
    CLAUDE_REPLY.store(v.get("claude_reply").and_then(|b| b.as_bool()).unwrap_or(false), Ordering::Relaxed);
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
        "phone_link": PHONE_LINK.load(Ordering::Relaxed),
        "claude_reply": CLAUDE_REPLY.load(Ordering::Relaxed),
        "accent": theme::ACCENTS[theme::accent_index()].0,
    });
    let _ = std::fs::write(path(), serde_json::to_string_pretty(&v).unwrap_or_default());
}
