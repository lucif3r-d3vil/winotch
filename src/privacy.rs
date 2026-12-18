//! Privacy indicators: which apps are using the microphone / camera / location right now.
//! Windows records this per app under the CapabilityAccessManager consent store.

use std::time::Duration;

use winreg::enums::HKEY_CURRENT_USER;
use winreg::RegKey;

use crate::state::{self, Privacy};
use crate::util;

const BASE: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore";

fn pretty(key: &str) -> String {
    // NonPackaged keys look like C:#Program Files#Discord#Discord.exe ; packaged ones are family names
    let last = key.rsplit('#').next().unwrap_or(key);
    let mut name = last.trim_end_matches(".exe").trim_end_matches(".EXE").to_string();
    if key.contains('_') && !key.contains('#') {
        name = key.split('_').next().unwrap_or(key).rsplit('.').next().unwrap_or(key).to_string();
    }
    let mut c = name.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

fn in_use(k: &RegKey) -> bool {
    let start: u64 = k.get_value("LastUsedTimeStart").unwrap_or(0);
    let stop: u64 = k.get_value("LastUsedTimeStop").unwrap_or(1);
    start != 0 && stop == 0
}

fn users(cap: &str) -> Vec<String> {
    let mut out = Vec::new();
    let hk = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(root) = hk.open_subkey(format!(r"{BASE}\{cap}")) else { return out };
    for name in root.enum_keys().flatten() {
        let Ok(k) = root.open_subkey(&name) else { continue };
        if name == "NonPackaged" {
            for sub in k.enum_keys().flatten() {
                if let Ok(sk) = k.open_subkey(&sub) { if in_use(&sk) { out.push(pretty(&sub)); } }
            }
        } else if in_use(&k) {
            out.push(pretty(&name));
        }
    }
    out.sort();
    out.dedup();
    out
}

pub fn spawn() {
    std::thread::spawn(|| loop {
        let p = Privacy { mic: users("microphone"), cam: users("webcam"), loc: users("location") };
        let changed = state::with(|st| {
            let ch = st.privacy.mic != p.mic || st.privacy.cam != p.cam || st.privacy.loc != p.loc;
            st.privacy = p;
            ch
        });
        if changed { util::wake(); }
        std::thread::sleep(Duration::from_millis(1000));
    });
}
