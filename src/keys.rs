//! Volume keys: handled by Winotch so the notch HUD replaces Windows' own volume flyout.
//! Windows draws its flyout in response to the volume key press itself, so the keys are taken
//! (low-level keyboard hook) and the volume is changed directly instead.

use std::sync::atomic::Ordering;
use std::time::Instant;

use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK, VK_VOLUME_DOWN, VK_VOLUME_MUTE, VK_VOLUME_UP};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::state::{self, HudKind};
use crate::{audio, settings, util};

pub fn install() {
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        if let Err(e) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(proc_), inst, 0) {
            util::log(&format!("keyboard hook: {e}"));
        }
    }
}

unsafe extern "system" fn proc_(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && settings::REPLACE_VOLUME_OSD.load(Ordering::Relaxed) {
        let k = &*(lp.0 as *const KBDLLHOOKSTRUCT);
        let injected = k.flags.0 & LLKHF_INJECTED.0 != 0 && k.dwExtraInfo == 0x574E4F54; // our own
        let vk = k.vkCode as u16;
        if !injected && (vk == VK_VOLUME_UP.0 || vk == VK_VOLUME_DOWN.0 || vk == VK_VOLUME_MUTE.0) {
            let down = wp.0 as u32 == WM_KEYDOWN || wp.0 as u32 == WM_SYSKEYDOWN;
            if down {
                if vk == VK_VOLUME_MUTE.0 { audio::send(audio::Cmd::ToggleMute); }
                else { audio::send(audio::Cmd::Step(if vk == VK_VOLUME_UP.0 { 1 } else { -1 })); }
                state::with(|st| st.hud = Some((HudKind::Volume, Instant::now())));
                util::wake();
            }
            return LRESULT(1); // swallow: Windows never sees the key, so no flyout
        }
        // media keys: route to the current media session ourselves (no Windows media flyout).
        // Only when there is a session to control; otherwise Windows handles the key as usual.
        let media = [(VK_MEDIA_PLAY_PAUSE.0, 0), (VK_MEDIA_NEXT_TRACK.0, 1), (VK_MEDIA_PREV_TRACK.0, 2)];
        if let Some(&(_, which)) = media.iter().find(|(v, _)| *v == vk) {
            if !injected && state::with(|st| st.media.active) {
                if wp.0 as u32 == WM_KEYDOWN || wp.0 as u32 == WM_SYSKEYDOWN {
                    crate::media::command(match which { 0 => crate::media::Cmd::Toggle, 1 => crate::media::Cmd::Next, _ => crate::media::Cmd::Prev });
                    if which == 0 { state::with(|st| { st.media.pos = st.media.position_now(); st.media.pos_at = Some(Instant::now()); st.media.playing = !st.media.playing; }); }
                    util::wake();
                }
                return LRESULT(1);
            }
        }
    }
    CallNextHookEx(None, code, wp, lp)
}
