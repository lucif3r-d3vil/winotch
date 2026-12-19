//! Local speech-to-text with whisper.cpp. The engine (from the project's GitHub release) and a
//! speech model (from its Hugging Face repo) are downloaded once, on first use, and checked
//! against pinned SHA-256 hashes before anything runs. Audio never leaves the PC.

use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU8, Ordering};

use sha2::{Digest, Sha256};

use crate::util;

const ENGINE_URL: &str = "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-x64.zip";
const ENGINE_SHA: &str = "ecca07b277d943e9b9f4712856a144b857271a6b333104e511e1988e80db582b";
const ENGINE_SIZE: u64 = 9_168_428;
/// Files taken out of the engine zip.
const ENGINE_FILES: [&str; 13] = ["whisper-cli.exe", "whisper.dll", "ggml.dll", "ggml-base.dll", "ggml-cpu-x64.dll", "ggml-cpu-sse42.dll", "ggml-cpu-sandybridge.dll",
    "ggml-cpu-haswell.dll", "ggml-cpu-skylakex.dll", "ggml-cpu-icelake.dll", "ggml-cpu-alderlake.dll", "ggml-cpu-cannonlake.dll", "ggml-cpu-cascadelake.dll"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Model { Base, Small }

impl Model {
    pub fn file(self) -> &'static str { match self { Model::Base => "ggml-base.bin", Model::Small => "ggml-small.bin" } }
    fn sha(self) -> &'static str {
        match self { Model::Base => "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe", Model::Small => "1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b" }
    }
    pub fn size(self) -> u64 { match self { Model::Base => 147_951_465, Model::Small => 487_601_967 } }
    pub fn label(self) -> &'static str { match self { Model::Base => "Fast (150 MB)", Model::Small => "Accurate (490 MB)" } }
}

/// 0 = Base, 1 = Small
pub static MODEL: AtomicU8 = AtomicU8::new(0);
pub fn model() -> Model { if MODEL.load(Ordering::Relaxed) == 1 { Model::Small } else { Model::Base } }

fn dir() -> PathBuf { util::data_dir().join("whisper") }
fn cli() -> PathBuf { dir().join("whisper-cli.exe") }

pub fn engine_ready() -> bool { cli().exists() && dir().join(".verified").exists() }
pub fn model_ready(m: Model) -> bool { dir().join(m.file()).exists() && dir().join(format!("{}.verified", m.file())).exists() }

fn sha256_file(p: &Path) -> Option<String> {
    let mut f = std::fs::File::open(p).ok()?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop { let n = f.read(&mut buf).ok()?; if n == 0 { break; } h.update(&buf[..n]); }
    Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Download `url` to `out` with Windows' own curl.exe, reporting progress 0..100.
fn download(url: &str, out: &Path, size: u64, progress: &dyn Fn(u32)) -> Result<(), String> {
    let part = out.with_extension("part");
    let _ = std::fs::remove_file(&part);
    let curl = std::env::var("SystemRoot").map(|r| PathBuf::from(r).join("System32").join("curl.exe")).unwrap_or_else(|_| PathBuf::from("curl.exe"));
    let mut child = Command::new(curl)
        .args(["-sSfL", "--retry", "3", "-o"]).arg(&part).arg(url)
        .creation_flags(0x0800_0000)
        .spawn().map_err(|e| format!("Couldn't start the download: {e}"))?;
    loop {
        if let Some(st) = child.try_wait().map_err(|e| e.to_string())? {
            if !st.success() { let _ = std::fs::remove_file(&part); return Err("Download failed. Check your internet connection and try again".into()); }
            break;
        }
        let got = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        progress(((got as f64 / size.max(1) as f64) * 100.0).min(99.0) as u32);
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    std::fs::rename(&part, out).map_err(|e| e.to_string())
}

/// Make sure the engine and the chosen model are on disk and verified. `status` gets progress text.
pub fn ensure(status: &dyn Fn(String)) -> Result<Model, String> {
    let m = model();
    std::fs::create_dir_all(dir()).map_err(|e| e.to_string())?;
    if !engine_ready() {
        let zip = dir().join("engine.zip");
        download(ENGINE_URL, &zip, ENGINE_SIZE, &|p| status(format!("Downloading speech engine\u{2026} {p}%")))?;
        if sha256_file(&zip).as_deref() != Some(ENGINE_SHA) { let _ = std::fs::remove_file(&zip); return Err("The speech engine download didn't match its checksum, so it was deleted".into()); }
        status("Unpacking speech engine\u{2026}".into());
        // unpack only the files we need, flattened, with PowerShell's zip reader
        let names = ENGINE_FILES.iter().map(|n| format!("'Release/{n}'")).collect::<Vec<_>>().join(",");
        let script = format!("Add-Type -AssemblyName System.IO.Compression.FileSystem; $z=[IO.Compression.ZipFile]::OpenRead($args[0]); try {{ foreach($e in $z.Entries) {{ if(@({names}) -contains $e.FullName) {{ [IO.Compression.ZipFileExtensions]::ExtractToFile($e, (Join-Path $args[1] $e.Name), $true) }} }} }} finally {{ $z.Dispose() }}");
        let ok = Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", &format!("& {{ {script} }}")]).arg(&zip).arg(dir())
            .creation_flags(0x0800_0000).status().map(|s| s.success()).unwrap_or(false);
        let _ = std::fs::remove_file(&zip);
        if !ok || !cli().exists() { return Err("Couldn't unpack the speech engine".into()); }
        let _ = std::fs::write(dir().join(".verified"), ENGINE_SHA);
    }
    if !model_ready(m) {
        let out = dir().join(m.file());
        let url = format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/{}", m.file());
        download(&url, &out, m.size(), &|p| status(format!("Downloading speech model\u{2026} {p}%")))?;
        status("Checking speech model\u{2026}".into());
        if sha256_file(&out).as_deref() != Some(m.sha()) { let _ = std::fs::remove_file(&out); return Err("The speech model download didn't match its checksum, so it was deleted".into()); }
        let _ = std::fs::write(dir().join(format!("{}.verified", m.file())), m.sha());
    }
    Ok(m)
}

/// A piece of transcript: start and end in milliseconds, text.
pub struct Segment { pub from: u64, pub to: u64, pub text: String }

/// Transcribe a 16 kHz mono WAV file.
pub fn transcribe(wav: &Path, m: Model) -> Result<Vec<Segment>, String> {
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 8).to_string();
    let out_base = wav.with_extension("");
    let st = Command::new(cli())
        .args(["-m"]).arg(dir().join(m.file()))
        .args(["-f"]).arg(wav)
        .args(["-l", "auto", "-t", &threads, "-oj", "-np", "-of"]).arg(&out_base)
        .current_dir(dir())
        .creation_flags(0x0800_0000 | 0x0000_4000 /* BELOW_NORMAL priority */)
        .status().map_err(|e| format!("Couldn't run the speech engine: {e}"))?;
    let json_path = out_base.with_extension("json");
    if !st.success() || !json_path.exists() { return Err("Transcription failed".into()); }
    let raw = std::fs::read(&json_path).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&json_path);
    let v: serde_json::Value = serde_json::from_str(&String::from_utf8_lossy(&raw)).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for s in v.get("transcription").and_then(|t| t.as_array()).cloned().unwrap_or_default() {
        let text = s.get("text").and_then(|t| t.as_str()).unwrap_or("").trim().to_string();
        // whisper marks silence and noise as [BLANK_AUDIO], (music), etc.
        let stripped: String = text.chars().filter(|c| c.is_alphanumeric()).collect();
        if stripped.is_empty() || (text.starts_with('[') && text.ends_with(']')) || (text.starts_with('(') && text.ends_with(')')) { continue; }
        let from = s.pointer("/offsets/from").and_then(|x| x.as_u64()).unwrap_or(0);
        let to = s.pointer("/offsets/to").and_then(|x| x.as_u64()).unwrap_or(from);
        out.push(Segment { from, to, text });
    }
    Ok(out)
}
