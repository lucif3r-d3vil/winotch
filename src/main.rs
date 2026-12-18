#![windows_subsystem = "windows"]
//! Winotch — a macOS-style notch for Windows.

mod agents;
mod audio;
mod backdrop;
mod calendar;
mod clipboard;
mod devices;
mod downloads;
mod gfx;
mod imaging;
mod kdc;
mod media;
mod mirror;
mod notif;
mod phone;
mod keys;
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
    // `winotch.exe update-hooks`: refresh Winotch's entries in ~/.claude/settings.json (only if already connected)
    if args.get(1).map(|s| s == "update-hooks").unwrap_or(false) {
        if !agents::hooks_installed() { println!("not connected; nothing changed"); return; }
        match tray::edit_hooks(true) { Ok(()) => println!("hooks updated"), Err(e) => println!("error: {e}") }
        return;
    }
    unsafe {
        let _m = CreateMutexW(None, true, w!("Winotch.SingleInstance"));
        if GetLastError() == ERROR_ALREADY_EXISTS { return; }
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

    ui::run();
}
