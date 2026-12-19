//! Battery alerts: a banner when this PC, a Bluetooth device, a controller or a paired phone runs
//! low, and when a charging PC or phone is full. Each device alerts once per low (or full) spell.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant};

use crate::state::{self, Banner};
use crate::util;

pub static ENABLED: AtomicBool = AtomicBool::new(true);
/// Percentage at or below which a device counts as low.
pub static LOW: AtomicU8 = AtomicU8::new(20);
/// Also tell when a charging PC or phone reaches 100%.
pub static FULL: AtomicBool = AtomicBool::new(true);

pub const LOW_CHOICES: [u8; 4] = [10, 15, 20, 30];
const GLYPH_LOW: char = '\u{E850}';
const GLYPH_FULL: char = '\u{E83F}';

#[derive(Default)]
struct Seen { low: bool, critical: bool, full: bool }

/// (key, name, percent, charging, can report "full")
fn readings() -> Vec<(String, String, u8, bool, bool)> {
    state::with(|st| {
        let mut v: Vec<(String, String, u8, bool, bool)> = st.devices.iter()
            .map(|d| (format!("dev:{}", d.name), d.name.clone(), d.battery, d.charging, d.kind == state::DevKind::Computer))
            .collect();
        for p in st.phones.iter().filter(|p| p.paired && p.connected) {
            if let Some((pct, chg)) = p.battery { v.push((format!("phone:{}", p.id), p.name.clone(), pct.clamp(0, 100) as u8, chg, true)); }
        }
        v
    })
}

fn alert(glyph: char, title: String, body: String) {
    util::log(&format!("battery: {title} ({body})"));
    state::with(|st| if !st.focus { st.banner = Some((Banner::Info { glyph, title, body, open: None }, Instant::now())); });
    util::wake();
}

pub fn spawn() {
    std::thread::spawn(|| {
        let mut seen: HashMap<String, Seen> = HashMap::new();
        // let the device and phone pollers fill in first
        std::thread::sleep(Duration::from_secs(20));
        loop {
            if ENABLED.load(Ordering::Relaxed) {
                let low = LOW.load(Ordering::Relaxed);
                // several devices can cross a line in the same check: one banner for all of them
                let mut lows: Vec<(String, u8, bool)> = Vec::new();
                let mut full: Vec<String> = Vec::new();
                for (key, name, pct, charging, can_full) in readings() {
                    // already full when first seen (PC plugged in all day): nothing to announce
                    let s = seen.entry(key).or_insert_with(|| Seen { full: charging && pct >= 100, ..Default::default() });
                    if charging || pct > low + 5 { s.low = false; s.critical = false; }
                    if !charging || pct < 95 { s.full = false; }
                    if !charging && pct <= low && !s.low {
                        s.low = true;
                        if pct <= 10 { s.critical = true; }
                        lows.push((name, pct, pct <= 10));
                    } else if !charging && pct <= 10 && low > 10 && !s.critical {
                        s.critical = true;
                        lows.push((name, pct, true));
                    } else if can_full && charging && pct >= 100 && !s.full && FULL.load(Ordering::Relaxed) {
                        s.full = true;
                        full.push(name);
                    }
                }
                match lows.len() {
                    0 => {}
                    1 => { let (n, p, crit) = &lows[0]; alert(GLYPH_LOW, format!("{n} battery {}", if *crit { "very low" } else { "low" }), format!("{p}% left{}", if *crit { ". Charge it soon" } else { "" })); }
                    k => alert(GLYPH_LOW, format!("{k} devices are low on battery"), lows.iter().map(|(n, p, _)| format!("{n} {p}%")).collect::<Vec<_>>().join(" \u{00B7} ")),
                }
                if !full.is_empty() && lows.is_empty() {
                    alert(GLYPH_FULL, if full.len() == 1 { format!("{} is fully charged", full[0]) } else { format!("{} are fully charged", full.join(" and ")) }, "100%. You can unplug it".into());
                }
            }
            std::thread::sleep(Duration::from_secs(30));
        }
    });
}
