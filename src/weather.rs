//! Weather from Open-Meteo (free, no key, no tracking) for a city typed in Settings.
//! Off until the user turns it on; then one request about every 30 minutes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::state::{self, Banner, Weather};
use crate::util;

pub static ENABLED: AtomicBool = AtomicBool::new(false);
/// Banner when rain is about to start.
pub static RAIN_ALERTS: AtomicBool = AtomicBool::new(true);
pub static FAHRENHEIT: AtomicBool = AtomicBool::new(false);

/// The chosen place: (display name, latitude, longitude).
pub static PLACE: Mutex<Option<(String, f64, f64)>> = Mutex::new(None);
/// Bumped whenever settings change, so the loop refetches at once.
static GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn changed() { GEN.fetch_add(1, Ordering::Relaxed); }

/// Look a city up: "Pune" -> ("Pune, Maharashtra, India", lat, lon).
pub fn geocode(name: &str) -> Result<(String, f64, f64), String> {
    let url = format!("https://geocoding-api.open-meteo.com/v1/search?count=1&format=json&name={}", util::url_encode(name.trim()));
    let body = util::http_get(&url).ok_or("Couldn't reach the weather service")?;
    let v: Value = serde_json::from_str(&body).map_err(|_| "Unexpected answer from the weather service")?;
    let r = v.get("results").and_then(|r| r.get(0)).ok_or_else(|| format!("No place called \u{201C}{}\u{201D} found", name.trim()))?;
    let s = |k: &str| r.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let parts: Vec<String> = [s("name"), s("admin1"), s("country")].into_iter().filter(|p| !p.is_empty()).collect();
    let mut label = Vec::new();
    for p in parts { if !label.contains(&p) { label.push(p); } }
    let lat = r.get("latitude").and_then(|x| x.as_f64()).ok_or("No coordinates")?;
    let lon = r.get("longitude").and_then(|x| x.as_f64()).ok_or("No coordinates")?;
    Ok((label.join(", "), lat, lon))
}

pub fn spawn() {
    std::thread::spawn(|| {
        util::init_mta();
        let mut seen_gen = u64::MAX;
        let mut next = Instant::now();
        let mut rain_warned: Option<Instant> = None;
        loop {
            std::thread::sleep(Duration::from_secs(2));
            let gen = GEN.load(Ordering::Relaxed);
            let on = ENABLED.load(Ordering::Relaxed);
            let place = PLACE.lock().unwrap().clone();
            if !on || place.is_none() {
                if state::with(|st| st.weather.take()).is_some() { util::wake(); }
                seen_gen = gen;
                continue;
            }
            if gen == seen_gen && Instant::now() < next { continue; }
            seen_gen = gen;
            let (name, lat, lon) = place.unwrap();
            match fetch(lat, lon) {
                Some(mut w) => {
                    w.place = name.split(',').next().unwrap_or(&name).to_string();
                    let rain = w.rain_in;
                    state::with(|st| st.weather = Some(w));
                    util::wake();
                    next = Instant::now() + Duration::from_secs(30 * 60);
                    if let Some(m) = rain {
                        // tighter checks while rain is near
                        next = Instant::now() + Duration::from_secs(10 * 60);
                        let quiet = rain_warned.map(|t| t.elapsed() < Duration::from_secs(3 * 3600)).unwrap_or(false);
                        if RAIN_ALERTS.load(Ordering::Relaxed) && !quiet && !state::with(|st| st.focus) {
                            rain_warned = Some(Instant::now());
                            let body = if m <= 15 { "Rain is starting within 15 minutes".to_string() } else { format!("Rain expected in about {m} minutes") };
                            state::with(|st| st.show(Banner::Info { glyph: '\u{E9C6}', title: "Rain soon".into(), body, open: None }));
                            util::wake();
                        }
                    }
                }
                None => { util::log("weather: fetch failed"); next = Instant::now() + Duration::from_secs(5 * 60) }
            }
        }
    });
}

fn fetch(lat: f64, lon: f64) -> Option<Weather> {
    let unit = if FAHRENHEIT.load(Ordering::Relaxed) { "&temperature_unit=fahrenheit" } else { "" };
    let url = format!("https://api.open-meteo.com/v1/forecast?latitude={lat:.4}&longitude={lon:.4}&current=temperature_2m,apparent_temperature,weather_code,is_day,precipitation&hourly=temperature_2m,weather_code,precipitation_probability,is_day&minutely_15=precipitation&forecast_hours=9&forecast_minutely_15=8&timezone=auto{unit}");
    let body = util::http_get(&url);
    if body.is_none() { util::log("weather: no response"); }
    let v: Value = match serde_json::from_str(&body?) { Ok(v) => v, Err(e) => { util::log(&format!("weather: bad json {e}")); return None } };
    let cur = v.get("current")?;
    let f = |o: &Value, k: &str| o.get(k).and_then(|x| x.as_f64());
    let temp = f(cur, "temperature_2m")?;
    let code = f(cur, "weather_code").unwrap_or(0.0) as u32;
    let day = f(cur, "is_day").unwrap_or(1.0) > 0.5;
    let feels = f(cur, "apparent_temperature").unwrap_or(temp);
    let raining_now = f(cur, "precipitation").unwrap_or(0.0) > 0.05 || (51..=99).contains(&code);
    let h = v.get("hourly")?;
    let arr = |k: &str| h.get(k).and_then(|x| x.as_array()).cloned().unwrap_or_default();
    let (times, temps, codes, pops, days) = (arr("time"), arr("temperature_2m"), arr("weather_code"), arr("precipitation_probability"), arr("is_day"));
    let now_t = cur.get("time").and_then(|t| t.as_str()).unwrap_or("").to_string();
    let mut hours = Vec::new();
    for i in 0..times.len() {
        let t = times[i].as_str().unwrap_or("");
        // hours still to come
        if t <= now_t.as_str() || hours.len() >= 6 { continue; }
        let hour: u16 = t.get(11..13).and_then(|s| s.parse().ok()).unwrap_or(0);
        let label = if hour == 0 { "12 AM".into() } else if hour < 12 { format!("{hour} AM") } else if hour == 12 { "12 PM".into() } else { format!("{} PM", hour - 12) };
        hours.push((label, temps.get(i).and_then(|x| x.as_f64()).unwrap_or(temp), codes.get(i).and_then(|x| x.as_f64()).unwrap_or(0.0) as u32,
            pops.get(i).and_then(|x| x.as_f64()).unwrap_or(0.0) as u32, days.get(i).and_then(|x| x.as_f64()).unwrap_or(1.0) > 0.5));
    }
    // first 15-minute slot with rain, if it isn't raining already
    let mut rain_in = None;
    if !raining_now {
        if let Some(m) = v.get("minutely_15").and_then(|m| m.get("precipitation")).and_then(|p| p.as_array()) {
            rain_in = m.iter().position(|x| x.as_f64().unwrap_or(0.0) >= 0.1).filter(|&i| i >= 1 && i <= 4).map(|i| (i as i64) * 15);
        }
    }
    Some(Weather { place: String::new(), temp, feels, code, day, hours, rain_in, unit: if unit.is_empty() { 'C' } else { 'F' } })
}

/// Short description of a WMO weather code.
pub fn describe(code: u32) -> &'static str {
    match code {
        0 => "Clear", 1 => "Mostly clear", 2 => "Partly cloudy", 3 => "Cloudy",
        45 | 48 => "Fog", 51 | 53 | 55 | 56 | 57 => "Drizzle", 61 | 63 | 66 => "Rain", 65 | 67 => "Heavy rain",
        71 | 73 | 75 | 77 => "Snow", 80 | 81 => "Showers", 82 => "Heavy showers", 85 | 86 => "Snow showers",
        95 => "Thunderstorm", 96 | 99 => "Storm with hail", _ => "",
    }
}

/// A Segoe UI Symbol glyph for a weather code.
pub fn glyph(code: u32, day: bool) -> char {
    match code {
        0 | 1 => if day { '\u{2600}' } else { '\u{263E}' },
        2 => if day { '\u{26C5}' } else { '\u{2601}' },
        3 | 45 | 48 => '\u{2601}',
        51..=67 | 80..=82 => '\u{2602}',
        71..=77 | 85 | 86 => '\u{2744}',
        95..=99 => '\u{26A1}',
        _ => '\u{2601}',
    }
}
