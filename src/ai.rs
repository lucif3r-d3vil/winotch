//! Meeting notes from a transcript, written by the AI provider the user picked in Settings
//! (Anthropic, OpenAI or OpenRouter) with their own API key. The key is stored encrypted
//! for this Windows user (DPAPI) and only ever sent to that provider.

use std::sync::Mutex;

use serde_json::{json, Value};

use crate::util;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Provider { Anthropic, OpenAI, OpenRouter }

pub const PROVIDERS: [(Provider, &str); 3] = [(Provider::Anthropic, "Anthropic"), (Provider::OpenAI, "OpenAI"), (Provider::OpenRouter, "OpenRouter")];

impl Provider {
    pub fn id(self) -> &'static str { match self { Provider::Anthropic => "anthropic", Provider::OpenAI => "openai", Provider::OpenRouter => "openrouter" } }
    pub fn from_id(s: &str) -> Option<Provider> { PROVIDERS.iter().map(|p| p.0).find(|p| p.id() == s) }
    pub fn default_model(self) -> &'static str {
        match self { Provider::Anthropic => "claude-opus-5-5", Provider::OpenAI => "gpt-5.5", Provider::OpenRouter => "anthropic/claude-opus-5.5" }
    }
    pub fn key_hint(self) -> &'static str {
        match self { Provider::Anthropic => "sk-ant-\u{2026} from platform.claude.com", Provider::OpenAI => "sk-\u{2026} from platform.openai.com", Provider::OpenRouter => "sk-or-\u{2026} from openrouter.ai" }
    }
}

pub struct Config {
    /// None = transcript only, nothing is sent anywhere
    pub provider: Option<Provider>,
    /// per provider: (encrypted key, model)
    pub keys: Vec<(Provider, String, String)>,
}

pub static CONFIG: Mutex<Config> = Mutex::new(Config { provider: None, keys: Vec::new() });

pub fn model(p: Provider) -> String {
    CONFIG.lock().unwrap().keys.iter().find(|k| k.0 == p).map(|k| k.2.clone()).filter(|m| !m.trim().is_empty()).unwrap_or_else(|| p.default_model().to_string())
}

pub fn has_key(p: Provider) -> bool { CONFIG.lock().unwrap().keys.iter().any(|k| k.0 == p && !k.1.is_empty()) }

fn key(p: Provider) -> Option<String> {
    let enc = CONFIG.lock().unwrap().keys.iter().find(|k| k.0 == p).map(|k| k.1.clone())?;
    util::unprotect(&enc)
}

pub fn set_key(p: Provider, plain: &str) -> bool {
    let plain = plain.trim();
    let enc = if plain.is_empty() { String::new() } else { match util::protect(plain) { Some(e) => e, None => return false } };
    let mut c = CONFIG.lock().unwrap();
    match c.keys.iter_mut().find(|k| k.0 == p) { Some(k) => k.1 = enc, None => c.keys.push((p, enc, String::new())) }
    true
}

pub fn set_model(p: Provider, m: &str) {
    let mut c = CONFIG.lock().unwrap();
    match c.keys.iter_mut().find(|k| k.0 == p) { Some(k) => k.2 = m.trim().to_string(), None => c.keys.push((p, String::new(), m.trim().to_string())) }
}

const SYSTEM: &str = "You turn meeting transcripts into clear, accurate meeting notes. \
The transcript comes from automatic speech recognition, so expect misheard words; fix obvious ones from context and never invent facts, names, numbers or commitments that aren't in it. \
Lines marked \"You\" are the person these notes are for; \"Others\" is everyone else on the call (speech recognition can't tell them apart, so don't guess names unless people say them). \
Write in the language most of the meeting was in. Use Markdown with exactly these sections, leaving out any that would be empty: \
## Summary (3 to 6 sentences), ## Key points (bullets), ## Decisions (bullets), ## Action items (a checklist: \"- [ ] task \u{2014} owner, due date\" when stated), ## Open questions (bullets). \
Don't add a title, a preamble or a closing remark.";

/// Notes for `transcript`, or an error message for the user.
pub fn notes(title: &str, when: &str, transcript: &str) -> Result<String, String> {
    let Some(p) = CONFIG.lock().unwrap().provider else { return Err("no provider".into()) };
    let key = key(p).ok_or_else(|| format!("Add your {} API key in Settings \u{2192} Meetings", PROVIDERS.iter().find(|x| x.0 == p).map(|x| x.1).unwrap_or("")))?;
    let model = model(p);
    let user = format!("Meeting: {title}\nWhen: {when}\n\nTranscript:\n{transcript}");
    let (status, body) = match p {
        Provider::Anthropic => {
            let mut req = json!({
                "model": model, "max_tokens": 16000, "system": SYSTEM,
                "messages": [{ "role": "user", "content": user }],
            });
            // refusals on the newest models fall back to another model server-side
            let fallback = ["claude-opus-5-5", "claude-fable-5-2", "claude-fable-5-1", "claude-opus-5", "claude-sonnet-5-5"].contains(&model.as_str());
            if fallback { req["fallbacks"] = json!("default"); }
            let mut headers = vec![("x-api-key", key.as_str()), ("anthropic-version", "2026-10-21")];
            if fallback { headers.push(("anthropic-beta", "server-side-fallback-2026-07-01")); }
            util::http_post_json("https://api.anthropic.com/v1/messages", &headers, &req.to_string())?
        }
        Provider::OpenAI | Provider::OpenRouter => {
            let req = json!({ "model": model, "messages": [{ "role": "system", "content": SYSTEM }, { "role": "user", "content": user }] });
            let auth = format!("Bearer {key}");
            let (url, mut headers) = match p {
                Provider::OpenAI => ("https://api.openai.com/v1/chat/completions", vec![("Authorization", auth.as_str())]),
                _ => ("https://openrouter.ai/api/v1/chat/completions", vec![("Authorization", auth.as_str())]),
            };
            if p == Provider::OpenRouter { headers.push(("X-Title", "Winotch")); headers.push(("HTTP-Referer", "https://github.com/lucif3r-d3vil/winotch")); }
            util::http_post_json(url, &headers, &req.to_string())?
        }
    };
    let v: Value = serde_json::from_str(&body).unwrap_or(json!({}));
    if status >= 400 {
        let msg = v.pointer("/error/message").and_then(|m| m.as_str()).unwrap_or("request failed");
        return Err(match status { 401 | 403 => format!("The API key was rejected ({status}). Check it in Settings \u{2192} Meetings"), 429 => format!("Rate limited or out of credit: {msg}"), _ => format!("{status}: {msg}") });
    }
    let text = match p {
        Provider::Anthropic => {
            if v.get("stop_reason").and_then(|s| s.as_str()) == Some("refusal") { return Err("The model declined to write notes for this transcript".into()); }
            v.get("content").and_then(|c| c.as_array()).map(|blocks| blocks.iter()
                .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("text"))
                .filter_map(|b| b.get("text").and_then(|t| t.as_str())).collect::<Vec<_>>().join("\n")).unwrap_or_default()
        }
        _ => v.pointer("/choices/0/message/content").and_then(|c| c.as_str()).unwrap_or("").to_string(),
    };
    let text = text.trim().to_string();
    if text.is_empty() { Err("The provider returned no text".into()) } else { Ok(text) }
}
