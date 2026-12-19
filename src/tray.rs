//! Tray icon and menu: open, start with Windows (opt-in), connect Claude Code, quit.

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
use winreg::RegKey;

use crate::util;

pub const WM_TRAY: u32 = WM_APP + 2;
pub const ID_OPEN: u32 = 101;
pub const ID_STARTUP: u32 = 102;
pub const ID_HOOKS: u32 = 103;
pub const ID_QUIT: u32 = 104;
pub const ID_OSD: u32 = 105;
pub const ID_REPLY: u32 = 106;
pub const ID_SETTINGS: u32 = 108;
pub const ID_UNINSTALL: u32 = 107;
pub const ID_NOTES: u32 = 109;

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

fn data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut d = NOTIFYICONDATAW { cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: 1, ..Default::default() };
    d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    d.uCallbackMessage = WM_TRAY;
    d.hIcon = app_icon(unsafe { GetSystemMetrics(SM_CXSMICON) });
    let tip: Vec<u16> = "Winotch".encode_utf16().collect();
    d.szTip[..tip.len()].copy_from_slice(&tip);
    d
}

/// The Winotch icon (resource 1 in the exe) at a given pixel size.
pub fn app_icon(size: i32) -> HICON {
    unsafe {
        let inst = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap_or_default();
        LoadImageW(inst, PCWSTR(1 as _), IMAGE_ICON, size, size, LR_DEFAULTCOLOR)
            .map(|h| HICON(h.0))
            .unwrap_or_else(|_| LoadIconW(None, IDI_APPLICATION).unwrap_or_default())
    }
}

pub fn add(hwnd: HWND) { unsafe { let _ = Shell_NotifyIconW(NIM_ADD, &data(hwnd)); } }
pub fn remove(hwnd: HWND) { unsafe { let _ = Shell_NotifyIconW(NIM_DELETE, &data(hwnd)); } }

pub fn startup_enabled() -> bool {
    RegKey::predef(HKEY_CURRENT_USER).open_subkey(RUN).and_then(|k| k.get_value::<String, _>("Winotch")).is_ok()
}

pub fn toggle_startup() {
    let Ok(k) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN, KEY_READ | KEY_WRITE) else { return };
    if startup_enabled() {
        let _ = k.delete_value("Winotch");
    } else if let Ok(exe) = std::env::current_exe() {
        let _ = k.set_value("Winotch", &format!("\"{}\"", exe.display()));
    }
}

pub fn on_message(hwnd: HWND, lp: LPARAM) {
    let ev = (lp.0 & 0xFFFF) as u32;
    if ev != WM_RBUTTONUP && ev != WM_LBUTTONUP { return; }
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(menu, MF_STRING, ID_OPEN as usize, w!("Open Winotch\tCtrl+Alt+N"));
        let _ = AppendMenuW(menu, MF_STRING, ID_SETTINGS as usize, w!("Settings..."));
        let _ = AppendMenuW(menu, MF_STRING, ID_NOTES as usize, if crate::meeting::recording() { w!("Stop meeting notes") } else { w!("Take meeting notes now") });
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING | if startup_enabled() { MF_CHECKED } else { MF_UNCHECKED }, ID_STARTUP as usize, w!("Start with Windows"));
        let osd = crate::settings::REPLACE_VOLUME_OSD.load(std::sync::atomic::Ordering::Relaxed);
        let _ = AppendMenuW(menu, MF_STRING | if osd { MF_CHECKED } else { MF_UNCHECKED }, ID_OSD as usize, w!("Replace Windows volume && media popups"));
        let hooks = crate::agents::hooks_installed();
        let _ = AppendMenuW(menu, MF_STRING | if hooks { MF_CHECKED } else { MF_UNCHECKED }, ID_HOOKS as usize, w!("Connect Claude Code"));
        let reply = crate::settings::CLAUDE_REPLY.load(std::sync::atomic::Ordering::Relaxed);
        let _ = AppendMenuW(menu, MF_STRING | if reply { MF_CHECKED } else { MF_UNCHECKED } | if hooks { MF_ENABLED } else { MF_GRAYED }, ID_REPLY as usize, w!("Reply to Claude from the notch (holds finished sessions 2 min)"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, ID_UNINSTALL as usize, w!("Uninstall Winotch..."));
        let _ = AppendMenuW(menu, MF_STRING, ID_QUIT as usize, w!("Quit Winotch"));
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, p.x, p.y, 0, hwnd, None);
        let _ = DestroyMenu(menu);
    }
}

fn settings_path() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default()).join(".claude").join("settings.json")
}

/// Add (or remove) Winotch's hooks in ~/.claude/settings.json, after asking.
pub fn connect_claude(hwnd: HWND) {
    let installed = crate::agents::hooks_installed();
    let text = if installed {
        "Remove Winotch's hooks from Claude Code settings (~/.claude/settings.json)?"
    } else {
        "Add hooks to Claude Code settings (~/.claude/settings.json) so Winotch can show your sessions, let you Allow / Deny permission prompts, answer Claude's questions and reply to it from the notch?\n\nA backup of settings.json is saved first."
    };
    unsafe {
        if MessageBoxW(hwnd, &HSTRING::from(text), w!("Winotch"), MB_OKCANCEL | MB_ICONQUESTION) != IDOK { return; }
    }
    match edit_hooks(!installed) {
        Ok(()) => util::log(if installed { "hooks removed" } else { "hooks installed" }),
        Err(e) => unsafe { MessageBoxW(hwnd, &HSTRING::from(format!("Could not update settings.json:\n{e}")), w!("Winotch"), MB_OK | MB_ICONWARNING); },
    }
}

pub fn edit_hooks(install: bool) -> Result<(), String> {
    use serde_json::{json, Value};
    let path = settings_path();
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|_| "{}".into());
    let mut v: Value = serde_json::from_str(&raw).map_err(|e| format!("settings.json is not valid JSON: {e}"))?;
    if path.exists() { std::fs::write(path.with_extension("json.winotch-backup"), &raw).map_err(|e| e.to_string())?; }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?.display().to_string();
    let obj = v.as_object_mut().ok_or("settings.json is not an object")?;
    let hooks = obj.entry("hooks").or_insert_with(|| json!({}));
    let hooks = hooks.as_object_mut().ok_or("hooks is not an object")?;
    // (event, timeout in seconds, tool matcher). Stop waits up to 2 minutes for a reply typed in the notch.
    let events = [("UserPromptSubmit", 10, None), ("Notification", 10, None), ("Stop", 150, None), ("SessionEnd", 5, None),
        ("PermissionRequest", 40, None), ("PreToolUse", 330, Some("AskUserQuestion"))];
    for (ev, timeout, matcher) in events {
        let list = hooks.entry(ev).or_insert_with(|| json!([]));
        let Some(arr) = list.as_array_mut() else { continue };
        // drop any previous Winotch entries
        for group in arr.iter_mut() {
            if let Some(hs) = group.get_mut("hooks").and_then(|h| h.as_array_mut()) {
                hs.retain(|h| !h.get("command").and_then(|c| c.as_str()).map(|c| c.to_lowercase().contains("winotch")).unwrap_or(false));
            }
        }
        arr.retain(|g| g.get("hooks").and_then(|h| h.as_array()).map(|h| !h.is_empty()).unwrap_or(true));
        if install {
            let mut group = json!({ "hooks": [{ "type": "command", "command": exe, "args": ["hook"], "timeout": timeout }] });
            if let Some(m) = matcher { group["matcher"] = json!(m); }
            arr.push(group);
        }
        if arr.is_empty() { hooks.remove(ev); }
    }
    if hooks.is_empty() { obj.remove("hooks"); }
    let out = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    if let Some(dir) = path.parent() { let _ = std::fs::create_dir_all(dir); }
    std::fs::write(&path, out).map_err(|e| e.to_string())
}

/// Undo everything Winotch changed on this PC, then quit. Returns true if the user went ahead.
pub fn uninstall(hwnd: HWND) -> bool {
    let text = "Remove Winotch from this PC?\n\n\u{2022} Claude Code hooks are removed from ~/.claude/settings.json (a backup is kept)\n\u{2022} Start with Windows is turned off\n\u{2022} The phone-link firewall rules are removed (Windows asks for permission)\n\u{2022} Paired phones, settings and the shelf list are deleted\n\nWinotch then quits. Delete winotch.exe yourself afterwards.";
    unsafe {
        if MessageBoxW(hwnd, &HSTRING::from(text), w!("Uninstall Winotch"), MB_OKCANCEL | MB_ICONWARNING) != IDOK { return false; }
    }
    cleanup(true);
    true
}

/// Remove Claude Code hooks, the startup entry, the phone-link firewall rules and (optionally)
/// Winotch's data. Used by the tray's Uninstall and by the installer's uninstaller.
pub fn cleanup(remove_data: bool) {
    if crate::agents::hooks_installed() {
        if let Err(e) = edit_hooks(false) { util::log(&format!("uninstall: hooks: {e}")); }
    }
    if startup_enabled() { toggle_startup(); }
    let ps = |args: &str, elevated: bool| unsafe {
        let verb = if elevated { w!("runas") } else { w!("open") };
        ShellExecuteW(None, verb, w!("powershell.exe"), &HSTRING::from(format!("-NoProfile -WindowStyle Hidden -Command {args}")), PCWSTR::null(), SW_HIDE);
    };
    // firewall rules exist only if the phone link was set up with them
    let has_rules = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-Command", "if (Get-NetFirewallRule -DisplayName 'Winotch phone link*' -ErrorAction SilentlyContinue) { 'yes' }"])
        .creation_flags_hidden().output().map(|o| String::from_utf8_lossy(&o.stdout).contains("yes")).unwrap_or(false);
    if has_rules { ps("Remove-NetFirewallRule -DisplayName 'Winotch phone link*'", true); }
    if remove_data {
        // data folders go once Winotch has exited (its log file is open until then)
        let data = util::data_dir();
        let agent_dir = crate::agents::dir();
        ps(&format!("Start-Sleep 2; Remove-Item -LiteralPath '{}','{}' -Recurse -Force -ErrorAction SilentlyContinue", data.display(), agent_dir.display()), false);
    }
}

/// After an install or upgrade: point existing Claude Code hooks and the startup entry at this exe.
pub fn post_install() {
    if crate::agents::hooks_installed() {
        if let Err(e) = edit_hooks(true) { util::log(&format!("post-install: hooks: {e}")); }
    }
    if startup_enabled() {
        if let (Ok(k), Ok(exe)) = (RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN, KEY_READ | KEY_WRITE), std::env::current_exe()) {
            let _ = k.set_value("Winotch", &format!("\"{}\"", exe.display()));
        }
    }
}

trait Hidden { fn creation_flags_hidden(&mut self) -> &mut Self; }
impl Hidden for std::process::Command {
    fn creation_flags_hidden(&mut self) -> &mut Self { use std::os::windows::process::CommandExt; self.creation_flags(0x0800_0000) }
}
