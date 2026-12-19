//! Meeting mode: a countdown in the notch before calendar meetings that have a join link,
//! a reminder banner a minute before, and (when asked, per meeting) meeting notes:
//! your microphone and the call audio are recorded on this PC as two tracks, transcribed
//! locally with whisper.cpp, then summarised by the AI provider chosen in Settings.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

use crate::state::{self, Banner, Meeting};
use crate::{ai, shelf, util, whisper};

pub static ENABLED: AtomicBool = AtomicBool::new(true);

const RATE: u32 = 16_000;

struct Rec { stop: Arc<AtomicBool>, threads: Vec<std::thread::JoinHandle<()>>, dir: PathBuf, title: String, started: i64 }
static REC: Mutex<Option<Rec>> = Mutex::new(None);

pub fn recording() -> bool { REC.lock().unwrap().is_some() }

pub fn spawn() {
    std::thread::spawn(|| {
        let mut reminded: Vec<(String, i64)> = Vec::new();
        // WINOTCH_TEST_MEETING=<seconds>: a pretend meeting that starts that many seconds after launch
        let test = std::env::var("WINOTCH_TEST_MEETING").ok().and_then(|s| s.parse::<i64>().ok())
            .map(|s| { let t = util::unix_now() as i64 + s; Meeting { title: "Design review".into(), link: Some("https://meet.google.com/abc-defg-hij".into()), start: t, end: t + 1800 } });
        loop {
            std::thread::sleep(Duration::from_millis(1000));
            let now = util::unix_now() as i64;
            let on = ENABLED.load(Ordering::Relaxed);
            let (cur, rec_end) = state::with(|st| {
                let m = if let Some(t) = test.clone() { Some(t) } else if on {
                    st.events.iter().filter(|e| e.link.is_some() && e.end > now && e.start - 600 <= now)
                        .min_by_key(|e| e.start).map(|e| Meeting { title: e.title.clone(), link: e.link.clone(), start: e.start, end: e.end })
                } else { None };
                (m, st.recording.as_ref().map(|r| r.end))
            });
            // reminder a minute before
            if let Some(m) = &cur {
                let key = (m.title.clone(), m.start);
                if m.start - now <= 60 && m.start - now > -60 && !reminded.contains(&key) {
                    reminded.push(key);
                    state::with(|st| st.show(Banner::Meeting(m.clone())));
                    util::wake();
                }
            }
            reminded.retain(|(_, s)| *s > now - 3600);
            let changed = state::with(|st| {
                let ch = st.meeting.as_ref().map(|m| (m.title.clone(), m.start)) != cur.as_ref().map(|m| (m.title.clone(), m.start));
                st.meeting = cur;
                ch
            });
            if changed { util::wake(); }
            // stop by itself 5 minutes after the meeting's scheduled end
            if let Some(end) = rec_end { if end > 0 && now > end + 300 { stop(); } }
        }
    });
}

/// Start taking notes for a meeting (or an unscheduled call when `meeting` is None).
pub fn start(meeting: Option<Meeting>) {
    if recording() { return; }
    let title = meeting.as_ref().map(|m| m.title.clone()).filter(|t| !t.trim().is_empty()).unwrap_or_else(|| "Meeting".into());
    let started = util::unix_now() as i64;
    let dir = util::data_dir().join("meetings").join(started.to_string());
    if std::fs::create_dir_all(&dir).is_err() { return; }
    let stop = Arc::new(AtomicBool::new(false));
    let t0 = Instant::now();
    let mut threads = Vec::new();
    for (flow, name) in [(eCapture, "you.wav"), (eRender, "others.wav")] {
        let (stop, path) = (stop.clone(), dir.join(name));
        threads.push(std::thread::spawn(move || {
            util::init_mta();
            if let Err(e) = record(flow, &path, &stop, t0) { util::log(&format!("meeting: recording {name}: {e}")); }
        }));
    }
    state::with(|st| {
        st.recording = Some(state::Recording { title: title.clone(), since: Instant::now(), end: meeting.as_ref().map(|m| m.end).unwrap_or(0) });
        st.notes_status = None;
    });
    *REC.lock().unwrap() = Some(Rec { stop, threads, dir, title, started });
    util::log("meeting: notes started");
    util::wake();
}

/// Stop recording and write the notes in the background.
pub fn stop() {
    let Some(rec) = REC.lock().unwrap().take() else { return };
    rec.stop.store(true, Ordering::Relaxed);
    state::with(|st| { st.recording = None; st.notes_status = Some(("Finishing recording\u{2026}".into(), false)); });
    util::wake();
    std::thread::spawn(move || {
        util::init_mta();
        for t in rec.threads { let _ = t.join(); }
        let secs = util::unix_now() as i64 - rec.started;
        let res = write_notes(&rec.dir, &rec.title, rec.started, secs);
        if let Ok((_, Some(w))) = &res { util::log(&format!("meeting: {w}")); }
        match res {
            Ok((path, warn)) => {
                let _ = std::fs::remove_dir_all(&rec.dir);
                let p = path.display().to_string();
                shelf::add(vec![p.clone()]);
                let body = warn.unwrap_or_else(|| path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
                state::with(|st| {
                    st.notes_status = None;
                    let title = if body.starts_with("Transcript saved") { "Transcript ready" } else { "Meeting notes ready" };
                    st.show(Banner::Info { glyph: '\u{E70B}', title: title.into(), body, open: Some(p) });
                });
            }
            Err(e) => {
                // keep the audio so nothing is lost; tell the user where it is
                util::log(&format!("meeting: notes failed: {e}"));
                state::with(|st| {
                    st.notes_status = None;
                    st.show(Banner::Info { glyph: '\u{E7BA}', title: "Couldn't write meeting notes".into(), body: e, open: Some(rec.dir.display().to_string()) });
                });
            }
        }
        util::wake();
    });
}

fn status(s: String) { state::with(|st| st.notes_status = Some((s, false))); util::wake(); }

fn mmss(ms: u64) -> String { let s = ms / 1000; if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{:02}:{:02}", s / 60, s % 60) } }

/// Returns the notes file and an optional warning (shown in the banner).
fn write_notes(dir: &Path, title: &str, started: i64, secs: i64) -> Result<(PathBuf, Option<String>), String> {
    if secs < 5 { return Err("The recording was too short".into()); }
    status("Preparing transcription\u{2026}".into());
    let model = whisper::ensure(&status)?;
    let mut lines: Vec<(u64, &'static str, String)> = Vec::new();
    let mut theirs: Vec<whisper::Segment> = Vec::new();
    for (file, who) in [("others.wav", "Others"), ("you.wav", "You")] {
        let p = dir.join(file);
        if std::fs::metadata(&p).map(|m| m.len() < 44 + RATE as u64).unwrap_or(true) { continue; }
        status(format!("Transcribing {}\u{2026}", if who == "You" { "your microphone" } else { "the call" }));
        let segs = whisper::transcribe(&p, model)?;
        for s in &segs {
            // with speakers instead of headphones the mic hears the call too: skip those echoes
            if who == "You" && theirs.iter().any(|t| echo(t, s)) { continue; }
            lines.push((s.from, who, s.text.clone()));
        }
        if who == "Others" { theirs = segs; }
    }
    if lines.is_empty() { return Err("No speech was heard in the recording".into()); }
    lines.sort_by_key(|l| l.0);
    let transcript: String = lines.iter().map(|(t, who, text)| format!("[{}] {who}: {text}", mmss(*t))).collect::<Vec<_>>().join("\n");

    let when_st = util::local_from_filetime((started + 11_644_473_600) * 10_000_000);
    let when = format!("{} {} {}, {} \u{00B7} {}", &util::WEEKDAYS[when_st.wDayOfWeek as usize][..3], util::MONTHS[when_st.wMonth as usize - 1], when_st.wDay, when_st.wYear, util::clock12(when_st.wHour, when_st.wMinute));
    let mut warn = None;
    let notes = if ai::CONFIG.lock().unwrap().provider.is_some() {
        status("Writing notes\u{2026}".into());
        match ai::notes(title, &when, &transcript) {
            Ok(n) => Some(n),
            Err(e) => { warn = Some(format!("Transcript saved, but the notes failed: {e}")); None }
        }
    } else { None };
    let mut md = format!("# {title}\n\n{when} \u{00B7} {} min\n\n", (secs + 30) / 60);
    if let Some(n) = notes { md.push_str(&n); md.push_str("\n\n"); }
    md.push_str("## Transcript\n\n");
    for (t, who, text) in &lines { md.push_str(&format!("**[{}] {who}:** {text}  \n", mmss(*t))); }
    let out_dir = notes_dir();
    std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
    let safe: String = title.chars().map(|c| if "<>:\"/\\|?*".contains(c) || c.is_control() { ' ' } else { c }).collect::<String>().trim().chars().take(80).collect();
    let name = format!("{:04}-{:02}-{:02} {:02}{:02} {safe}.md", when_st.wYear, when_st.wMonth, when_st.wDay, when_st.wHour, when_st.wMinute);
    let path = out_dir.join(name);
    std::fs::write(&path, md).map_err(|e| e.to_string())?;
    Ok((path, warn))
}

/// Documents\Winotch Meetings
pub fn notes_dir() -> PathBuf {
    use windows::Win32::UI::Shell::{FOLDERID_Documents, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    let docs = unsafe {
        SHGetKnownFolderPath(&FOLDERID_Documents, KF_FLAG_DEFAULT, None).ok().and_then(|p| {
            let s = p.to_string().ok();
            windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
            s
        })
    };
    docs.map(PathBuf::from).unwrap_or_else(util::data_dir).join("Winotch Meetings")
}

/// Is this mic segment the call's own audio heard through the speakers?
fn echo(t: &whisper::Segment, s: &whisper::Segment) -> bool {
    let overlap = (t.to.min(s.to) as i64 - t.from.max(s.from) as i64).max(0) as f32;
    let span = (s.to - s.from).max(1) as f32;
    let near = t.from < s.to + 1500 && s.from < t.to + 1500;
    let sim = similarity(&t.text, &s.text);
    (near && sim >= 0.6) || (overlap / span >= 0.5 && sim >= 0.3)
}

fn similarity(a: &str, b: &str) -> f32 {
    let words = |s: &str| s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 2).map(String::from).collect::<std::collections::HashSet<_>>();
    let (x, y) = (words(a), words(b));
    if x.is_empty() || y.is_empty() { return 0.0; }
    x.intersection(&y).count() as f32 / (x.len().min(y.len()) as f32)
}

// ------------------------------------------------------------------ recording

struct Wav { w: BufWriter<File>, samples: u64 }

impl Wav {
    fn create(p: &Path) -> std::io::Result<Wav> {
        let mut w = BufWriter::new(File::create(p)?);
        w.write_all(&[0u8; 44])?;
        Ok(Wav { w, samples: 0 })
    }
    fn push(&mut self, s: f32) -> std::io::Result<()> {
        self.samples += 1;
        self.w.write_all(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes())
    }
    fn finish(mut self) -> std::io::Result<()> {
        let data = (self.samples * 2) as u32;
        self.w.flush()?;
        let mut f = self.w.into_inner().map_err(|e| e.into_error())?;
        f.seek(SeekFrom::Start(0))?;
        let mut h = Vec::with_capacity(44);
        h.extend_from_slice(b"RIFF"); h.extend_from_slice(&(36 + data).to_le_bytes()); h.extend_from_slice(b"WAVEfmt ");
        h.extend_from_slice(&16u32.to_le_bytes()); h.extend_from_slice(&1u16.to_le_bytes()); h.extend_from_slice(&1u16.to_le_bytes());
        h.extend_from_slice(&RATE.to_le_bytes()); h.extend_from_slice(&(RATE * 2).to_le_bytes()); h.extend_from_slice(&2u16.to_le_bytes()); h.extend_from_slice(&16u16.to_le_bytes());
        h.extend_from_slice(b"data"); h.extend_from_slice(&data.to_le_bytes());
        f.write_all(&h)
    }
}

/// Record the default mic (eCapture) or what the PC plays (eRender, loopback) to a 16 kHz mono WAV.
fn record(flow: EDataFlow, path: &Path, stop: &AtomicBool, t0: Instant) -> Result<(), String> {
    let e = |x: windows::core::Error| x.message().to_string();
    let mut wav = Wav::create(path).map_err(|x| x.to_string())?;
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(e)?;
        let dev = en.GetDefaultAudioEndpoint(flow, if flow == eCapture { eCommunications } else { eConsole }).map_err(e)?;
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None).map_err(e)?;
        let fmt = client.GetMixFormat().map_err(e)?;
        let (channels, bits, rate) = ((*fmt).nChannels as usize, (*fmt).wBitsPerSample, (*fmt).nSamplesPerSec as f64);
        let flags = if flow == eRender { AUDCLNT_STREAMFLAGS_LOOPBACK } else { 0 };
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, fmt, None).map_err(e)?;
        let cap: IAudioCaptureClient = client.GetService().map_err(e)?;
        client.Start().map_err(e)?;
        let step = rate / RATE as f64; // input samples per output sample
        let (mut pos, mut prev, mut cur) = (0f64, 0f32, 0f32);
        // gentle low-pass before dropping to 16 kHz, so hiss above 8 kHz doesn't fold back
        let alpha = 1.0 - (-2.0 * std::f64::consts::PI * 7000.0 / rate).exp() as f32;
        let mut lp = 0f32;
        while !stop.load(Ordering::Relaxed) {
            loop {
                let n = cap.GetNextPacketSize().unwrap_or(0);
                if n == 0 { break; }
                let mut data: *mut u8 = std::ptr::null_mut();
                let (mut frames, mut fl) = (0u32, 0u32);
                if cap.GetBuffer(&mut data, &mut frames, &mut fl, None, None).is_err() { break; }
                let silent = fl & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
                for f in 0..frames as usize {
                    let mut s = 0f32;
                    if !silent {
                        for c in 0..channels {
                            let i = f * channels + c;
                            s += if bits == 32 { *(data as *const f32).add(i) } else if bits == 16 { *(data as *const i16).add(i) as f32 / 32768.0 } else { 0.0 };
                        }
                        s /= channels as f32;
                    }
                    lp += (s - lp) * alpha;
                    prev = cur; cur = lp;
                    // linear resampling to 16 kHz
                    while pos <= 1.0 {
                        let _ = wav.push(prev + (cur - prev) * pos as f32);
                        pos += step;
                    }
                    pos -= 1.0;
                }
                let _ = cap.ReleaseBuffer(frames);
            }
            // loopback sends nothing while the PC is silent: pad with silence to keep both tracks in time
            let expected = (t0.elapsed().as_secs_f64() * RATE as f64) as u64;
            if expected > wav.samples + RATE as u64 / 4 { while wav.samples + RATE as u64 / 10 < expected { let _ = wav.push(0.0); } }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = client.Stop();
    }
    wav.finish().map_err(|x| x.to_string())
}
