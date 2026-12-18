//! Devices: this PC's battery, Bluetooth device batteries, Xbox-compatible controllers.

use std::time::Duration;

use windows::core::GUID;
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::Properties::{DEVPKEY_Device_FriendlyName, DEVPROPKEY, DEVPROPTYPE};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::UI::Input::XboxController::*;

use crate::state::{self, DevKind, Device};
use crate::util;

// Bluetooth battery level reported by the Windows Bluetooth stack (HFP / GATT battery service)
const DEVPKEY_BT_BATTERY: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x104EA319_6EE2_4701_BD47_8DDBF425BBE5),
    pid: 2,
};

fn kind_for(name: &str) -> DevKind {
    let n = name.to_lowercase();
    if ["headphone", "headset", "buds", "airpods", "earbud", "wh-", "wf-", "jabra", "bose", "beats", "hands-free", "audio"].iter().any(|k| n.contains(k)) { DevKind::Headphones }
    else if ["controller", "gamepad", "dualsense", "dualshock", "xbox"].iter().any(|k| n.contains(k)) { DevKind::Controller }
    else if n.contains("mouse") || n.contains("mx master") { DevKind::Mouse }
    else if n.contains("keyboard") || n.contains("keys") { DevKind::Keyboard }
    else if n.contains("phone") || n.contains("galaxy") || n.contains("pixel") { DevKind::Phone }
    else { DevKind::Other }
}

fn bluetooth() -> Vec<Device> {
    let mut out: Vec<Device> = Vec::new();
    unsafe {
        let Ok(set) = SetupDiGetClassDevsW(None, None, None, DIGCF_PRESENT | DIGCF_ALLCLASSES) else { return out };
        let mut i = 0;
        loop {
            let mut info = SP_DEVINFO_DATA { cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
            if SetupDiEnumDeviceInfo(set, i, &mut info).is_err() { break; }
            i += 1;
            let mut ty = DEVPROPTYPE::default();
            let mut b = [0u8; 4];
            if SetupDiGetDevicePropertyW(set, &info, &DEVPKEY_BT_BATTERY, &mut ty, Some(&mut b), None, 0).is_err() { continue; }
            let level = b[0];
            let mut name_buf = [0u8; 512];
            let mut size = 0u32;
            let name = if SetupDiGetDevicePropertyW(set, &info, &DEVPKEY_Device_FriendlyName, &mut ty, Some(&mut name_buf), Some(&mut size), 0).is_ok() {
                let u: Vec<u16> = name_buf[..size as usize].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
                String::from_utf16_lossy(&u)
            } else { "Bluetooth device".into() };
            let clean = name.replace(" Hands-Free AG", "").replace(" Hands-Free", "").replace(" Avrcp Transport", "").replace(" Stereo", "").trim().to_string();
            if level > 100 || out.iter().any(|d| d.name == clean) { continue; }
            out.push(Device { kind: kind_for(&name), name: clean, battery: level, charging: false });
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    out
}

fn controllers() -> Vec<Device> {
    let mut out = Vec::new();
    for i in 0..4u32 {
        unsafe {
            let mut st = XINPUT_STATE::default();
            if XInputGetState(i, &mut st) != 0 { continue; }
            let mut bi = XINPUT_BATTERY_INFORMATION::default();
            if XInputGetBatteryInformation(i, BATTERY_DEVTYPE_GAMEPAD, &mut bi) != 0 { continue; }
            if bi.BatteryType == BATTERY_TYPE_WIRED { out.push(Device { name: format!("Controller {}", i + 1), kind: DevKind::Controller, battery: 100, charging: true }); continue; }
            let pct = match bi.BatteryLevel { BATTERY_LEVEL_EMPTY => 5, BATTERY_LEVEL_LOW => 25, BATTERY_LEVEL_MEDIUM => 60, _ => 100 };
            out.push(Device { name: format!("Controller {}", i + 1), kind: DevKind::Controller, battery: pct, charging: false });
        }
    }
    out
}

fn this_pc() -> Option<Device> {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s).ok()?; }
    if s.BatteryFlag & 128 != 0 || s.BatteryLifePercent > 100 { return None; }
    Some(Device { name: "This PC".into(), kind: DevKind::Computer, battery: s.BatteryLifePercent, charging: s.ACLineStatus == 1 })
}

pub fn spawn() {
    std::thread::spawn(|| {
        util::init_mta();
        let mut n = 0u32;
        let mut bt = Vec::new();
        loop {
            if n % 6 == 0 { bt = bluetooth(); } // PnP enumeration is slower; every 60s
            n += 1;
            let mut list: Vec<Device> = this_pc().into_iter().collect();
            list.extend(bt.iter().cloned());
            list.extend(controllers());
            state::with(|st| st.devices = list);
            util::wake();
            std::thread::sleep(Duration::from_secs(10));
        }
    });
}
