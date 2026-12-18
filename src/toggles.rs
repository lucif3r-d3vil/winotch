//! Quick toggles: Wi-Fi, Bluetooth, airplane mode (all radios), dark mode, mic mute.

use std::time::Duration;

use windows::core::w;
use windows::Devices::Radios::{Radio, RadioKind, RadioState};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE};
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
use winreg::RegKey;

use crate::state;
use crate::util;

const THEME: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";

fn radios() -> Vec<Radio> {
    let _ = Radio::RequestAccessAsync().and_then(|a| a.get());
    Radio::GetRadiosAsync().and_then(|a| a.get()).map(|v| v.into_iter().collect()).unwrap_or_default()
}

fn read() {
    let rs = radios();
    let st_of = |k: RadioKind| rs.iter().find(|r| r.Kind().ok() == Some(k)).and_then(|r| r.State().ok()).map(|s| s == RadioState::On);
    let wifi = st_of(RadioKind::WiFi);
    let bt = st_of(RadioKind::Bluetooth);
    let dark = RegKey::predef(HKEY_CURRENT_USER).open_subkey(THEME).and_then(|k| k.get_value::<u32, _>("AppsUseLightTheme")).map(|v| v == 0).unwrap_or(true);
    state::with(|st| { st.toggles.wifi = wifi; st.toggles.bt = bt; st.toggles.dark = dark; });
    crate::theme::SYSTEM_DARK.store(dark, std::sync::atomic::Ordering::Relaxed);
    util::wake();
}

pub fn spawn() {
    std::thread::spawn(|| {
        util::init_mta();
        loop { read(); std::thread::sleep(Duration::from_secs(3)); }
    });
}

pub enum Toggle { Wifi, Bluetooth, Airplane, Dark, Mic }

pub fn flip(t: Toggle) {
    std::thread::spawn(move || {
        util::init_mta();
        match t {
            Toggle::Wifi | Toggle::Bluetooth => {
                let kind = if matches!(t, Toggle::Wifi) { RadioKind::WiFi } else { RadioKind::Bluetooth };
                for r in radios() {
                    if r.Kind().ok() == Some(kind) {
                        let on = r.State().ok() == Some(RadioState::On);
                        let res = r.SetStateAsync(if on { RadioState::Off } else { RadioState::On }).and_then(|a| a.get());
                        if let Err(e) = res { util::log(&format!("radio: {e}")); }
                    }
                }
            }
            Toggle::Airplane => {
                let rs = radios();
                let any_on = rs.iter().any(|r| r.State().ok() == Some(RadioState::On));
                for r in rs { let _ = r.SetStateAsync(if any_on { RadioState::Off } else { RadioState::On }).and_then(|a| a.get()); }
            }
            Toggle::Dark => {
                if let Ok(k) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(THEME, KEY_READ | KEY_WRITE) {
                    let dark = k.get_value::<u32, _>("AppsUseLightTheme").map(|v| v == 0).unwrap_or(true);
                    let v: u32 = if dark { 1 } else { 0 };
                    let _ = k.set_value("AppsUseLightTheme", &v);
                    let _ = k.set_value("SystemUsesLightTheme", &v);
                    unsafe {
                        SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), LPARAM(w!("ImmersiveColorSet").as_ptr() as isize), SMTO_ABORTIFHUNG, 200, None);
                    }
                    let _ = HWND::default();
                }
            }
            Toggle::Mic => {
                let muted = state::with(|st| st.audio.mic_muted);
                crate::audio::send(crate::audio::Cmd::SetMicMute(!muted));
            }
        }
        read();
    });
}

pub fn airplane_on() -> bool {
    state::with(|st| st.toggles.wifi == Some(false) && st.toggles.bt != Some(true))
}
