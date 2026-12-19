//! Screenshots land on the shelf: watches Pictures\Screenshots (Print Screen, Win+PrtScn and
//! Snipping Tool's auto-save) and, for Win+Shift+S snips that only went to the clipboard,
//! saves the snip into that folder first.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::time::{Duration, Instant, SystemTime};

use windows::Win32::UI::Shell::{FOLDERID_Screenshots, SHGetKnownFolderPath, KF_FLAG_CREATE};

use crate::state::{self, Banner};
use crate::{shelf, util};

/// Put new screenshots on the shelf.
pub static ENABLED: AtomicBool = AtomicBool::new(true);
/// Keep at most this many screenshots on the shelf (0 = no limit).
pub static KEEP: AtomicU8 = AtomicU8::new(10);
/// When a snipping-tool image last reached the clipboard (unix ms), 0 = none pending.
static CLIP_AT: AtomicU64 = AtomicU64::new(0);

const IMAGE: [&str; 4] = ["png", "jpg", "jpeg", "gif"];

pub fn dir() -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Screenshots, KF_FLAG_CREATE, None).ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
        s.map(PathBuf::from)
    }
}

fn ms_now() -> u64 { SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0) }

/// The clipboard changed and holds an image put there by the snipping tool.
pub fn snip_on_clipboard() {
    if ENABLED.load(Ordering::Relaxed) { CLIP_AT.store(ms_now(), Ordering::Relaxed); }
}

fn is_image(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).map(|e| IMAGE.contains(&e.to_lowercase().as_str())).unwrap_or(false)
}

fn listing(dir: &Path) -> HashSet<PathBuf> {
    std::fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.path()).filter(|p| is_image(p)).collect()).unwrap_or_default()
}

pub fn spawn() {
    std::thread::spawn(|| {
        util::init_mta();
        let Some(dir) = dir() else { util::log("screenshots: no Screenshots folder"); return };
        let mut known = listing(&dir);
        let mut last_new = Instant::now() - Duration::from_secs(60);
        loop {
            std::thread::sleep(Duration::from_millis(600));
            if !ENABLED.load(Ordering::Relaxed) { known = listing(&dir); CLIP_AT.store(0, Ordering::Relaxed); continue; }
            let now = listing(&dir);
            let mut fresh: Vec<PathBuf> = now.difference(&known).cloned().collect();
            known = now;
            fresh.sort();
            if !fresh.is_empty() {
                // let the writer finish
                std::thread::sleep(Duration::from_millis(400));
                last_new = Instant::now();
                CLIP_AT.store(0, Ordering::Relaxed);
                arrived(fresh);
                continue;
            }
            // a snip that only went to the clipboard: wait a moment for Snipping Tool's own auto-save
            let at = CLIP_AT.load(Ordering::Relaxed);
            if at != 0 && ms_now().saturating_sub(at) > 2500 {
                CLIP_AT.store(0, Ordering::Relaxed);
                if last_new.elapsed() > Duration::from_secs(4) {
                    if let Some(p) = save_clipboard(&dir) { known.insert(p.clone()); last_new = Instant::now(); arrived(vec![p]); }
                }
            }
        }
    });
}

fn arrived(paths: Vec<PathBuf>) {
    let list: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
    let name = paths.last().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    shelf::add(list);
    trim();
    let body = if paths.len() > 1 { format!("{} screenshots added to the shelf", paths.len()) } else { format!("{name} \u{00B7} on the shelf") };
    if !state::with(|st| st.focus) {
        state::with(|st| st.show(Banner::Info { glyph: '\u{E722}', title: "Screenshot saved".into(), body, open: None }));
        util::wake();
    }
}

/// Drop the oldest screenshots beyond the limit (other shelf files are left alone).
fn trim() {
    let keep = KEEP.load(Ordering::Relaxed) as usize;
    let Some(dir) = dir() else { return };
    if keep == 0 { return; }
    let d = dir.display().to_string().to_lowercase();
    loop {
        let idx = state::with(|st| {
            let shots: Vec<usize> = st.shelf.iter().enumerate().filter(|(_, i)| i.path.to_lowercase().starts_with(&d)).map(|(n, _)| n).collect();
            if shots.len() > keep { shots.first().copied() } else { None }
        });
        match idx { Some(i) => shelf::remove(i), None => break }
    }
}

/// Save the clipboard image as "Screenshot <date> <time>.png" in the Screenshots folder.
fn save_clipboard(dir: &Path) -> Option<PathBuf> {
    let t = util::local_now();
    let name = format!("Screenshot {:04}-{:02}-{:02} {:02}{:02}{:02}.png", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    let out = dir.join(name);
    // .NET's clipboard reader handles every bitmap flavour the snipping tool puts there
    let script = "Add-Type -AssemblyName System.Windows.Forms,System.Drawing; $i=[Windows.Forms.Clipboard]::GetImage(); if($i){$i.Save($args[0],[Drawing.Imaging.ImageFormat]::Png); exit 0}; exit 1";
    let st = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-STA", "-WindowStyle", "Hidden", "-Command", &format!("& {{ {script} }}"), &out.display().to_string()])
        .creation_flags(0x0800_0000)
        .status().ok()?;
    (st.success() && out.exists()).then_some(out)
}

use std::os::windows::process::CommandExt;
