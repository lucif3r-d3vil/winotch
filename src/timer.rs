//! Timer, Pomodoro and Focus mode.
//! Focus = a 25-minute focus session followed by a 5-minute break. While it runs, Winotch holds back
//! its notification and agent banners (permission requests still come through).

use std::time::{Duration, Instant};

use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::UI::WindowsAndMessaging::MB_ICONASTERISK;

use crate::state::{self, Banner, Phase, Timer};
use crate::util;

pub const FOCUS_MIN: u32 = 25;
pub const BREAK_MIN: u32 = 5;

pub fn start(phase: Phase, mins: u32) {
    let total = mins as f64 * 60.0;
    state::with(|st| {
        st.timer = Some(Timer { phase, total, end: Some(Instant::now() + Duration::from_secs_f64(total)), paused_left: None });
        st.focus = matches!(phase, Phase::Focus | Phase::Break);
    });
    util::wake();
}

pub fn toggle_pause() {
    state::with(|st| {
        if let Some(t) = st.timer.as_mut() {
            if t.end.is_some() { t.paused_left = Some(t.left()); t.end = None; }
            else { t.end = Some(Instant::now() + Duration::from_secs_f64(t.paused_left.take().unwrap_or(t.total))); }
        }
    });
    util::wake();
}

pub fn reset() {
    state::with(|st| { st.timer = None; st.focus = false; });
    util::wake();
}

pub fn toggle_focus() {
    if state::with(|st| st.focus) { reset(); } else { start(Phase::Focus, FOCUS_MIN); }
}

fn info(title: &str, body: &str) -> Banner {
    Banner::Info { glyph: '\u{E916}', title: title.into(), body: body.into(), open: None }
}

pub fn spawn() {
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_millis(250));
        let done = state::with(|st| match &st.timer {
            Some(t) if t.end.is_some() && t.left() <= 0.0 => Some(t.phase),
            _ => None,
        });
        let Some(phase) = done else { continue };
        unsafe { let _ = MessageBeep(MB_ICONASTERISK); }
        match phase {
            Phase::Focus => {
                start(Phase::Break, BREAK_MIN);
                state::with(|st| st.banner = Some((info("Focus session complete", "Nice work. Take a 5-minute break."), Instant::now())));
            }
            Phase::Break => {
                reset();
                state::with(|st| st.banner = Some((info("Break's over", "Ready for another focus session?"), Instant::now())));
            }
            Phase::Timer => {
                reset();
                state::with(|st| st.banner = Some((info("Timer done", "Time's up"), Instant::now())));
            }
        }
        util::wake();
    });
}
