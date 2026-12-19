#![windows_subsystem = "windows"]
//! Winotch — a macOS-style notch for Windows.

mod agents;
mod ai;
mod audio;
mod backdrop;
mod battery;
mod calendar;
mod clipboard;
mod command;
mod update;
mod devices;
mod downloads;
mod gfx;
mod ics;
mod imaging;
mod kdc;
mod media;
mod meeting;
mod mixer;
mod mirror;
mod notif;
mod phone;
mod keys;
mod prefs;
mod screenshots;
mod privacy;
mod settings;
mod shelf;
mod state;
mod stats;
mod theme;
mod timer;
mod toggles;
mod tray;
mod ui;
mod util;
mod weather;
mod whisper;

use windows::core::w;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(|s| s == "hook").unwrap_or(false) {
        std::process::exit(agents::hook_main());
    }
    // installer hooks: `post-install` (after install / upgrade), `cleanup [--data]` (uninstall)
    if args.get(1).map(|s| s == "query").unwrap_or(false) { command::debug_query(&args[2..].join(" ")); return; }
    if args.get(1).map(|s| s == "post-install").unwrap_or(false) { tray::post_install(); return; }
    if args.get(1).map(|s| s == "cleanup").unwrap_or(false) { tray::cleanup(args.iter().any(|a| a == "--data")); return; }
    // `winotch.exe update-hooks`: refresh Winotch's entries in ~/.claude/settings.json (only if already connected)
    if args.get(1).map(|s| s == "update-hooks").unwrap_or(false) {
        if !agents::hooks_installed() { println!("not connected; nothing changed"); return; }
        match tray::edit_hooks(true) { Ok(()) => println!("hooks updated"), Err(e) => println!("error: {e}") }
        return;
    }
    // `winotch.exe settings`: open the Settings window (of the running copy, if there is one)
    let want_settings = args.get(1).map(|s| s == "settings").unwrap_or(false);
    let section = args.get(2).map(|s| prefs::section_index(s)).unwrap_or(0);
    unsafe {
        let _m = CreateMutexW(None, true, w!("Winotch.SingleInstance"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // `winotch.exe notes`: start or stop meeting notes in the running copy
            if args.get(1).map(|s| s == "notes").unwrap_or(false) {
                if let Ok(h) = windows::Win32::UI::WindowsAndMessaging::FindWindowW(w!("WinotchNotch"), None) {
                    let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(h, windows::Win32::UI::WindowsAndMessaging::WM_COMMAND, windows::Win32::Foundation::WPARAM(tray::ID_NOTES as usize), windows::Win32::Foundation::LPARAM(0));
                }
                return;
            }
            if want_settings {
                if let Ok(h) = windows::Win32::UI::WindowsAndMessaging::FindWindowW(w!("WinotchNotch"), None) {
                    let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(h, windows::Win32::UI::WindowsAndMessaging::WM_COMMAND, windows::Win32::Foundation::WPARAM(tray::ID_SETTINGS as usize | (section << 16)), windows::Win32::Foundation::LPARAM(0));
                }
            }
            return;
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // OLE (not just COM) for drag and drop on the file shelf
        if windows::Win32::System::Ole::OleInitialize(None).is_err() {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        std::mem::forget(_m);
    }
    std::panic::set_hook(Box::new(|p| util::log(&format!("panic: {p}"))));
    util::log("start");
    settings::load();
    shelf::load();

    media::spawn();
    audio::spawn();
    mixer::spawn();
    notif::spawn();
    calendar::spawn();
    agents::spawn();
    privacy::spawn();
    devices::spawn();
    toggles::spawn();
    timer::spawn();
    stats::spawn();
    downloads::spawn();
    phone::spawn();
    battery::spawn();
    screenshots::spawn();
    weather::spawn();
    meeting::spawn();
    update::spawn();

    ui::OPEN_SETTINGS.store(if want_settings { section + 1 } else { 0 }, std::sync::atomic::Ordering::Relaxed);
    ui::run();
}
