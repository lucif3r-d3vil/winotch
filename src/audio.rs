//! Audio: loopback spectrum analyser, master volume watcher (drives the volume HUD), mic mute.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::BOOL;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

use crate::state::{self, HudKind, BANDS};
use crate::util;

pub enum Cmd { SetVolume(f32), ToggleMute, SetMicMute(bool), Nudge(f32), Step(i32) }

static TX: OnceLock<Mutex<Sender<Cmd>>> = OnceLock::new();

pub fn send(c: Cmd) {
    if let Some(tx) = TX.get() { let _ = tx.lock().unwrap().send(c); }
}

pub fn spawn() {
    let (tx, rx) = channel();
    let _ = TX.set(Mutex::new(tx));
    std::thread::spawn(move || volume_loop(rx));
    std::thread::spawn(spectrum_loop);
}

fn endpoint(flow: EDataFlow) -> Option<IAudioEndpointVolume> {
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let dev = en.GetDefaultAudioEndpoint(flow, eConsole).ok()?;
        dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()
    }
}

fn volume_loop(rx: Receiver<Cmd>) {
    util::init_mta();
    let mut out: Option<IAudioEndpointVolume> = None;
    let mut mic: Option<IAudioEndpointVolume> = None;
    let mut last: Option<(f32, bool)> = None;
    let mut refreshed = Instant::now() - Duration::from_secs(10);
    let mut suppress_until = Instant::now();
    loop {
        // the default device can change; re-acquire every few seconds
        if refreshed.elapsed() > Duration::from_secs(3) {
            out = endpoint(eRender);
            mic = endpoint(eCapture);
            refreshed = Instant::now();
        }
        while let Ok(cmd) = rx.try_recv() {
            unsafe {
                match cmd {
                    Cmd::SetVolume(v) => { if let Some(e) = &out { let _ = e.SetMasterVolumeLevelScalar(v.clamp(0.0, 1.0), std::ptr::null()); let _ = e.SetMute(BOOL(0), std::ptr::null()); } suppress_until = Instant::now() + Duration::from_millis(400); }
                    Cmd::Nudge(d) => { if let Some(e) = &out { let v = e.GetMasterVolumeLevelScalar().unwrap_or(0.5); let _ = e.SetMasterVolumeLevelScalar((v + d).clamp(0.0, 1.0), std::ptr::null()); let _ = e.SetMute(BOOL(0), std::ptr::null()); } }
                    // a volume key press: 2% steps like Windows, snapped to the grid
                    Cmd::Step(dir) => { if let Some(e) = &out { let v = e.GetMasterVolumeLevelScalar().unwrap_or(0.5); let n = (((v * 50.0).round() + dir as f32) / 50.0).clamp(0.0, 1.0); let _ = e.SetMasterVolumeLevelScalar(n, std::ptr::null()); if dir > 0 { let _ = e.SetMute(BOOL(0), std::ptr::null()); } } }
                    Cmd::ToggleMute => { if let Some(e) = &out { let m = e.GetMute().map(|b| b.as_bool()).unwrap_or(false); let _ = e.SetMute(BOOL(!m as i32), std::ptr::null()); } }
                    Cmd::SetMicMute(m) => { if let Some(e) = &mic { let _ = e.SetMute(BOOL(m as i32), std::ptr::null()); } }
                }
            }
        }
        let cur = out.as_ref().and_then(|e| unsafe { Some((e.GetMasterVolumeLevelScalar().ok()?, e.GetMute().ok()?.as_bool())) });
        let mic_m = mic.as_ref().and_then(|e| unsafe { e.GetMute().ok() }).map(|b| b.as_bool()).unwrap_or(false);
        if let Some((v, m)) = cur {
            let changed = last.map(|(lv, lm)| (lv - v).abs() > 0.004 || lm != m).unwrap_or(false);
            state::with(|st| {
                st.audio.volume = v; st.audio.muted = m; st.audio.mic_muted = mic_m;
                if changed && Instant::now() > suppress_until { st.hud = Some((HudKind::Volume, Instant::now())); }
            });
            if changed { util::wake(); }
            last = Some((v, m));
        } else {
            state::with(|st| st.audio.mic_muted = mic_m);
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

// ------------------------------------------------------------------ spectrum

const N: usize = 2048;

fn spectrum_loop() {
    util::init_mta();
    loop {
        if let Err(e) = capture() { util::log(&format!("loopback: {e}")); }
        state::with(|st| st.audio.bands = [0.0; BANDS]);
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn capture() -> windows::core::Result<()> {
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let dev = en.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let dev_id = dev.GetId()?.to_string().unwrap_or_default();
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let fmt = client.GetMixFormat()?;
        let channels = (*fmt).nChannels as usize;
        let bits = (*fmt).wBitsPerSample;
        let rate = (*fmt).nSamplesPerSec as f32;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, 2_000_000, 0, fmt, None)?;
        let cap: IAudioCaptureClient = client.GetService()?;
        client.Start()?;

        let mut ring = vec![0f32; N];
        let mut wpos = 0usize;
        let mut smooth = [0f32; BANDS];
        let mut last_fft = Instant::now();
        let mut last_check = Instant::now();
        let window: Vec<f32> = (0..N).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (N - 1) as f32).cos()).collect();
        let edges = band_edges(rate);
        loop {
            let mut got = false;
            loop {
                let n = cap.GetNextPacketSize()?;
                if n == 0 { break; }
                let mut data: *mut u8 = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                cap.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let silent = flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
                for f in 0..frames as usize {
                    let mut s = 0f32;
                    if !silent {
                        for c in 0..channels {
                            let idx = f * channels + c;
                            s += if bits == 32 { *(data as *const f32).add(idx) } else if bits == 16 { *(data as *const i16).add(idx) as f32 / 32768.0 } else { 0.0 };
                        }
                        s /= channels as f32;
                    }
                    ring[wpos] = s;
                    wpos = (wpos + 1) % N;
                }
                cap.ReleaseBuffer(frames)?;
                got = true;
            }
            if last_fft.elapsed() >= Duration::from_millis(16) {
                last_fft = Instant::now();
                let mut re = vec![0f32; N];
                let mut im = vec![0f32; N];
                for i in 0..N { re[i] = ring[(wpos + i) % N] * window[i]; }
                fft(&mut re, &mut im);
                for b in 0..BANDS {
                    let (lo, hi) = edges[b];
                    let mut peak = 0f32;
                    for k in lo..=hi { peak = peak.max((re[k] * re[k] + im[k] * im[k]).sqrt()); }
                    let db = 20.0 * (peak / (N as f32 / 4.0) + 1e-9).log10();
                    let lvl = ((db + 62.0) / 52.0).clamp(0.0, 1.0);
                    let s = &mut smooth[b];
                    *s = if lvl > *s { *s + (lvl - *s) * 0.65 } else { *s + (lvl - *s) * 0.16 };
                }
                if !got { for s in smooth.iter_mut() { *s *= 0.9; } }
                state::with(|st| st.audio.bands = smooth);
            }
            // follow default-device changes
            if last_check.elapsed() > Duration::from_secs(3) {
                last_check = Instant::now();
                let now_id = en.GetDefaultAudioEndpoint(eRender, eConsole).ok().and_then(|d| d.GetId().ok()).and_then(|p| p.to_string().ok()).unwrap_or_default();
                if now_id != dev_id { let _ = client.Stop(); return Ok(()); }
            }
            std::thread::sleep(Duration::from_millis(8));
        }
    }
}

fn band_edges(rate: f32) -> Vec<(usize, usize)> {
    let (fmin, fmax) = (45f32, 14000f32.min(rate / 2.0 - 1.0));
    let bin = |f: f32| ((f / rate) * N as f32).round() as usize;
    (0..BANDS).map(|b| {
        let f0 = fmin * (fmax / fmin).powf(b as f32 / BANDS as f32);
        let f1 = fmin * (fmax / fmin).powf((b + 1) as f32 / BANDS as f32);
        let lo = bin(f0).max(1);
        (lo, bin(f1).max(lo))
    }).collect()
}

/// In-place iterative radix-2 FFT.
fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 { j ^= bit; bit >>= 1; }
        j |= bit;
        if i < j { re.swap(i, j); im.swap(i, j); }
    }
    let mut len = 2;
    while len <= n {
        let ang = -2.0 * std::f32::consts::PI / len as f32;
        let (wr, wi) = (ang.cos(), ang.sin());
        let mut i = 0;
        while i < n {
            let (mut cr, mut ci) = (1f32, 0f32);
            for k in 0..len / 2 {
                let (ar, ai) = (re[i + k], im[i + k]);
                let (br, bi) = (re[i + k + len / 2], im[i + k + len / 2]);
                let (tr, ti) = (br * cr - bi * ci, br * ci + bi * cr);
                re[i + k] = ar + tr; im[i + k] = ai + ti;
                re[i + k + len / 2] = ar - tr; im[i + k + len / 2] = ai - ti;
                let ncr = cr * wr - ci * wi;
                ci = cr * wi + ci * wr;
                cr = ncr;
            }
            i += len;
        }
        len <<= 1;
    }
}
