//! Mini system stats: CPU, GPU, RAM, disk, network, uptime (Windows performance counters).

use std::time::Duration;

use windows::core::{w, PCWSTR};
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Performance::*;
use windows::Win32::System::SystemInformation::{GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX};

use crate::state::{self, Stats};
use crate::util;

pub const HIST: usize = 60;

struct Pdh { q: isize, cpu: isize, gpu: isize, down: isize, up: isize }

fn counter(q: isize, path: PCWSTR) -> isize {
    let mut c = 0isize;
    unsafe { let _ = PdhAddEnglishCounterW(q, path, 0, &mut c); }
    c
}

impl Pdh {
    fn new() -> Option<Pdh> {
        unsafe {
            let mut q = 0isize;
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut q) != 0 { return None; }
            Some(Pdh {
                q,
                cpu: counter(q, w!("\\Processor Information(_Total)\\% Processor Utility")),
                gpu: counter(q, w!("\\GPU Engine(*engtype_3D)\\Utilization Percentage")),
                down: counter(q, w!("\\Network Interface(*)\\Bytes Received/sec")),
                up: counter(q, w!("\\Network Interface(*)\\Bytes Sent/sec")),
            })
        }
    }

    fn single(&self, c: isize) -> f64 {
        unsafe {
            let mut v = PDH_FMT_COUNTERVALUE::default();
            if PdhGetFormattedCounterValue(c, PDH_FMT(PDH_FMT_DOUBLE.0 | 0x8000), None, &mut v) != 0 { return 0.0; }
            v.Anonymous.doubleValue
        }
    }

    fn sum(&self, c: isize) -> f64 {
        unsafe {
            let (mut size, mut count) = (0u32, 0u32);
            let _ = PdhGetFormattedCounterArrayW(c, PDH_FMT(PDH_FMT_DOUBLE.0 | 0x8000), &mut size, &mut count, None);
            if size == 0 { return 0.0; }
            let mut buf = vec![0u8; size as usize];
            let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(c, PDH_FMT(PDH_FMT_DOUBLE.0 | 0x8000), &mut size, &mut count, Some(items)) != 0 { return 0.0; }
            (0..count as usize).map(|i| (*items.add(i)).FmtValue.Anonymous.doubleValue).filter(|v| v.is_finite()).sum()
        }
    }
}

fn push(h: &mut Vec<f32>, v: f32) {
    h.push(v);
    if h.len() > HIST { h.remove(0); }
}

pub fn spawn() {
    std::thread::spawn(|| {
        let Some(p) = Pdh::new() else { util::log("pdh unavailable"); return };
        unsafe { let _ = PdhCollectQueryData(p.q); }
        loop {
            std::thread::sleep(Duration::from_millis(1000));
            unsafe { let _ = PdhCollectQueryData(p.q); }
            let cpu = p.single(p.cpu).clamp(0.0, 100.0) as f32;
            let gpu = p.sum(p.gpu).clamp(0.0, 100.0) as f32;
            let (down, up) = (p.sum(p.down).max(0.0), p.sum(p.up).max(0.0));
            let mut mem = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
            unsafe { let _ = GlobalMemoryStatusEx(&mut mem); }
            let gb = 1024.0 * 1024.0 * 1024.0;
            let (mut total, mut free) = (0u64, 0u64);
            unsafe { let _ = GetDiskFreeSpaceExW(w!("C:\\"), None, Some(&mut total), Some(&mut free)); }
            state::with(|st| {
                let s: &mut Stats = &mut st.stats;
                s.cpu = cpu; s.gpu = gpu;
                s.ram_total = mem.ullTotalPhys as f64 / gb;
                s.ram_used = (mem.ullTotalPhys - mem.ullAvailPhys) as f64 / gb;
                s.ram = (s.ram_used / s.ram_total.max(0.1) * 100.0) as f32;
                s.disk_free = free as f64 / gb; s.disk_total = total as f64 / gb;
                s.down = down; s.up = up;
                s.uptime = unsafe { GetTickCount64() } / 1000;
                push(&mut s.hist_cpu, cpu); push(&mut s.hist_gpu, gpu); push(&mut s.hist_ram, s.ram);
                push(&mut s.hist_down, down as f32); push(&mut s.hist_up, up as f32);
            });
            util::wake();
        }
    });
}

pub fn rate(bps: f64) -> String {
    if bps >= 1024.0 * 1024.0 { format!("{:.1} MB/s", bps / 1024.0 / 1024.0) }
    else if bps >= 1024.0 { format!("{:.0} KB/s", bps / 1024.0) }
    else { format!("{:.0} B/s", bps) }
}

pub fn size(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1024.0 * 1024.0 * 1024.0 { format!("{:.2} GB", b / 1024.0 / 1024.0 / 1024.0) }
    else if b >= 1024.0 * 1024.0 { format!("{:.1} MB", b / 1024.0 / 1024.0) }
    else { format!("{:.0} KB", b / 1024.0) }
}

pub fn uptime(secs: u64) -> String {
    let (d, h, m) = (secs / 86400, (secs / 3600) % 24, (secs / 60) % 60);
    if d > 0 { format!("{d}d {h}h") } else if h > 0 { format!("{h}h {m}m") } else { format!("{m}m") }
}
