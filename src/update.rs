//! Updates from GitHub releases. "Update now" downloads the new installer, checks it against the
//! release's SHA256SUMS.txt, and runs it silently; the installer closes Winotch, replaces it and
//! starts it again. Copies that weren't installed (the portable exe) get the release page instead.
//! Nothing is checked unless the user clicks "Check for updates" or turns on the daily check.

use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::state::{self, Banner};
use crate::util;

const API: &str = "https://api.github.com/repos/lucif3r-d3vil/winotch/releases/latest";
pub const RELEASES: &str = "https://github.com/lucif3r-d3vil/winotch/releases/latest";
/// The installer's AppId, as Windows lists it under Installed apps.
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{8F3C2A51-7D4E-4B9A-9C61-2E5D7A1B4F09}_is1";

/// Check GitHub once a day (off until turned on in Settings).
pub static AUTO: AtomicBool = AtomicBool::new(false);

#[derive(Clone, PartialEq, Debug)]
pub enum Status {
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    /// percent
    Downloading(u32),
    Installing,
    Failed(String),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Release { pub version: String, setup: String, sums: Option<String>, setup_name: String }

pub static STATUS: Mutex<Status> = Mutex::new(Status::Idle);
/// The version a banner was last shown for, so the daily check doesn't repeat itself.
static TOLD: Mutex<String> = Mutex::new(String::new());

pub fn status() -> Status { STATUS.lock().unwrap().clone() }

fn set(s: Status) {
    *STATUS.lock().unwrap() = s;
    crate::prefs::repaint();
    util::wake();
}

/// Was this copy put here by the installer? Only then can the installer replace it.
pub fn installed() -> bool {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    let Ok(k) = RegKey::predef(HKEY_CURRENT_USER).open_subkey(UNINSTALL_KEY) else { return false };
    let Ok(loc) = k.get_value::<String, _>("InstallLocation") else { return false };
    let Ok(exe) = std::env::current_exe() else { return false };
    let norm = |p: &Path| p.to_string_lossy().trim_end_matches('\\').to_lowercase();
    exe.parent().map(|d| norm(d) == norm(Path::new(&loc))).unwrap_or(false)
}

pub fn newer(a: &str, b: &str) -> bool {
    let p = |s: &str| s.split('.').map(|x| x.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>();
    p(a) > p(b)
}

fn latest() -> Result<Release, String> {
    let body = util::http_get(API).ok_or_else(|| "Couldn't reach GitHub".to_string())?;
    let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let version = v.get("tag_name").and_then(|t| t.as_str()).map(|s| s.trim_start_matches('v').to_string()).ok_or("No release found")?;
    let assets = v.get("assets").and_then(|a| a.as_array()).cloned().unwrap_or_default();
    let url = |pred: &dyn Fn(&str) -> bool| assets.iter().find_map(|a| {
        let name = a.get("name")?.as_str()?;
        if !pred(name) { return None; }
        Some((name.to_string(), a.get("browser_download_url")?.as_str()?.to_string()))
    });
    let (setup_name, setup) = url(&|n| n.starts_with("Winotch-Setup-") && n.ends_with(".exe")).unwrap_or_default();
    let sums = url(&|n| n == "SHA256SUMS.txt").map(|(_, u)| u);
    Ok(Release { version, setup, sums, setup_name })
}

/// Look for a newer release in the background. `banner`: show a notch banner if one is found.
pub fn check(banner: bool) {
    if matches!(status(), Status::Checking | Status::Downloading(_) | Status::Installing) { return; }
    set(Status::Checking);
    std::thread::spawn(move || {
        util::init_mta();
        match latest() {
            Ok(r) if newer(&r.version, env!("CARGO_PKG_VERSION")) => {
                let v = r.version.clone();
                set(Status::Available(r));
                let mut told = TOLD.lock().unwrap();
                if banner && *told != v {
                    *told = v.clone();
                    state::with(|st| st.show(Banner::Update(v)));
                    util::wake();
                }
            }
            Ok(_) => set(Status::UpToDate),
            Err(e) => set(Status::Failed(e)),
        }
    });
}

/// Download, verify and run the new installer (or open the release page for a portable copy).
pub fn install() {
    let Status::Available(r) = status() else { check(false); return };
    if !installed() || r.setup.is_empty() { util::open(RELEASES); return; }
    set(Status::Downloading(0));
    std::thread::spawn(move || {
        util::init_mta();
        match fetch(&r) {
            Ok(path) => {
                set(Status::Installing);
                util::log(&format!("update: running {}", path.display()));
                // the installer closes this copy, replaces it and starts the new one
                let ok = Command::new(&path)
                    .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/SP-"])
                    .creation_flags(0x0000_0008 /* DETACHED_PROCESS */)
                    .spawn().is_ok();
                if !ok { set(Status::Failed("Couldn't start the installer".into())); }
            }
            Err(e) => { util::log(&format!("update: {e}")); set(Status::Failed(e)); }
        }
    });
}

fn fetch(r: &Release) -> Result<PathBuf, String> {
    let sums_url = r.sums.as_deref().ok_or("This release has no checksums, so it can't be verified")?;
    let sums = util::http_get(sums_url).ok_or("Couldn't download the checksums")?;
    let want = sums.lines()
        .find_map(|l| { let mut it = l.split_whitespace(); let h = it.next()?; let n = it.next()?.trim_start_matches('*'); (n == r.setup_name).then(|| h.to_lowercase()) })
        .ok_or("The installer isn't listed in the checksums")?;
    let dir = std::env::temp_dir().join("Winotch-update");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let out = dir.join(&r.setup_name);
    let part = out.with_extension("part");
    let curl = std::env::var("SystemRoot").map(|s| PathBuf::from(s).join("System32").join("curl.exe")).unwrap_or_else(|_| PathBuf::from("curl.exe"));
    let mut child = Command::new(curl).args(["-sSfL", "--retry", "3", "-o"]).arg(&part).arg(&r.setup)
        .creation_flags(0x0800_0000).spawn().map_err(|e| format!("Couldn't start the download: {e}"))?;
    let size = 4_000_000f64;
    loop {
        if let Some(st) = child.try_wait().map_err(|e| e.to_string())? {
            if !st.success() { return Err("Download failed. Check your internet connection and try again".into()); }
            break;
        }
        let got = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0) as f64;
        set(Status::Downloading(((got / size) * 100.0).min(95.0) as u32));
        std::thread::sleep(Duration::from_millis(300));
    }
    let mut f = std::fs::File::open(&part).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop { let n = f.read(&mut buf).map_err(|e| e.to_string())?; if n == 0 { break; } h.update(&buf[..n]); }
    drop(f);
    let got: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if got != want { let _ = std::fs::remove_dir_all(&dir); return Err("The download didn't match its checksum, so it was deleted".into()); }
    std::fs::rename(&part, &out).map_err(|e| e.to_string())?;
    Ok(out)
}

/// The daily check, when turned on: a minute after start, then every 24 hours.
pub fn spawn() {
    std::thread::spawn(|| {
        // an update just ran: clear the downloaded installer once it has exited
        std::thread::sleep(Duration::from_secs(60));
        let _ = std::fs::remove_dir_all(std::env::temp_dir().join("Winotch-update"));
        loop {
            if AUTO.load(Ordering::Relaxed) { check(true); }
            std::thread::sleep(Duration::from_secs(24 * 3600));
        }
    });
}
