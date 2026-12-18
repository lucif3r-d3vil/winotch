//! Download progress: watches the Downloads folder for in-progress browser downloads
//! (.crdownload = Chrome/Edge/Brave/Opera, .part = Firefox) and announces finished ones.
//! Browsers don't write the final size into the folder, so progress is shown as size + speed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use windows::Win32::UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath, KF_FLAG_DEFAULT};

use crate::state::{self, Banner, Download};
use crate::util;

const PARTIAL: [&str; 5] = ["crdownload", "part", "partial", "download", "opdownload"];

pub fn downloads_dir() -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
        s.map(PathBuf::from)
    }
}

fn is_partial(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).map(|e| PARTIAL.contains(&e.to_lowercase().as_str())).unwrap_or(false)
}

fn display_name(p: &Path) -> String {
    let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    if stem.starts_with("Unconfirmed ") { "Downloading\u{2026}".into() } else { stem }
}

pub fn spawn() {
    std::thread::spawn(|| {
        util::init_mta();
        let Some(dir) = downloads_dir() else { return };
        let mut seen: HashMap<PathBuf, (u64, Instant, f64)> = HashMap::new();
        loop {
            let mut now_partials = Vec::new();
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for e in rd.flatten() {
                    let p = e.path();
                    if !is_partial(&p) { continue; }
                    let size = e.metadata().map(|m| m.len()).unwrap_or(0);
                    let (speed, prev) = match seen.get(&p) {
                        Some((s0, t0, sp)) => {
                            let dt = t0.elapsed().as_secs_f64().max(0.001);
                            let inst = (size.saturating_sub(*s0)) as f64 / dt;
                            (sp * 0.6 + inst * 0.4, true)
                        }
                        None => (0.0, false),
                    };
                    let _ = prev;
                    seen.insert(p.clone(), (size, Instant::now(), speed));
                    now_partials.push(Download { name: display_name(&p), size, speed });
                }
            }
            // finished: a partial file we were tracking is gone
            let gone: Vec<PathBuf> = seen.keys().filter(|p| !p.exists()).cloned().collect();
            for p in gone {
                seen.remove(&p);
                let direct = p.with_extension("");
                let final_path = if direct.exists() && !is_partial(&direct) { Some(direct) } else { newest_file(&dir) };
                if let Some(f) = final_path {
                    let name = f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    state::with(|st| st.banner = Some((Banner::Info { glyph: '\u{E896}', title: "Download complete".into(), body: name, open: Some(f.display().to_string()) }, Instant::now())));
                }
            }
            let changed = state::with(|st| { let ch = st.downloads.len() != now_partials.len() || !now_partials.is_empty(); st.downloads = now_partials; ch });
            if changed { util::wake(); }
            std::thread::sleep(Duration::from_millis(700));
        }
    });
}

fn newest_file(dir: &Path) -> Option<PathBuf> {
    let cutoff = SystemTime::now() - Duration::from_secs(15);
    std::fs::read_dir(dir).ok()?.flatten()
        .filter(|e| !is_partial(&e.path()) && e.metadata().map(|m| m.is_file()).unwrap_or(false))
        .filter_map(|e| e.metadata().ok()?.modified().ok().filter(|t| *t > cutoff).map(|t| (t, e.path())))
        .max_by_key(|(t, _)| *t).map(|(_, p)| p)
}

/// Show a finished download selected in Explorer.
pub fn reveal(path: &str) {
    let _ = std::process::Command::new("explorer.exe").arg(format!("/select,{path}")).spawn();
}
