//! Webcam mirror: a live self-view, only while the Mirror tab is open (the camera is released
//! as soon as the notch closes or you switch tabs).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use windows::core::Interface;
use windows::Win32::Media::MediaFoundation::*;

use crate::state::{self, Image};
use crate::util;

pub static WANTED: AtomicBool = AtomicBool::new(false);
static RUNNING: AtomicBool = AtomicBool::new(false);
pub const FRAME_ID: u64 = u64::MAX - 7;

pub fn want(on: bool) {
    WANTED.store(on, Ordering::Relaxed);
    if on && !RUNNING.swap(true, Ordering::SeqCst) {
        std::thread::spawn(|| {
            util::init_mta();
            state::with(|st| st.mirror_status = "Starting camera\u{2026}".into());
            if let Err(e) = run() {
                util::log(&format!("mirror: {e}"));
                state::with(|st| st.mirror_status = "Camera unavailable".into());
            }
            state::with(|st| st.mirror = None);
            RUNNING.store(false, Ordering::SeqCst);
            util::wake();
        });
    }
}

fn run() -> windows::core::Result<()> {
    unsafe {
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        let r = capture();
        let _ = MFShutdown();
        r
    }
}

unsafe fn capture() -> windows::core::Result<()> {
    let mut attrs: Option<IMFAttributes> = None;
    MFCreateAttributes(&mut attrs, 1)?;
    let attrs = attrs.unwrap();
    attrs.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)?;
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    MFEnumDeviceSources(&attrs, &mut list, &mut count)?;
    if count == 0 {
        state::with(|st| st.mirror_status = "No camera found".into());
        return Ok(());
    }
    let devices = std::slice::from_raw_parts_mut(list, count as usize);
    let source: IMFMediaSource = devices[0].as_ref().unwrap().ActivateObject()?;
    for d in devices.iter_mut() { d.take(); }
    windows::Win32::System::Com::CoTaskMemFree(Some(list as _));

    let mut rattrs: Option<IMFAttributes> = None;
    MFCreateAttributes(&mut rattrs, 1)?;
    let rattrs = rattrs.unwrap();
    rattrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
    let reader = MFCreateSourceReaderFromMediaSource(&source, &rattrs)?;
    let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let mt = MFCreateMediaType()?;
    mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
    mt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
    reader.SetCurrentMediaType(stream, None, &mt)?;
    let cur = reader.GetCurrentMediaType(stream)?;
    let packed = cur.GetUINT64(&MF_MT_FRAME_SIZE)?;
    let (w, h) = ((packed >> 32) as usize, (packed & 0xFFFF_FFFF) as usize);
    state::with(|st| st.mirror_status = String::new());

    let mut frames = 0u64;
    while WANTED.load(Ordering::Relaxed) {
        let (mut idx, mut flags, mut ts) = (0u32, 0u32, 0i64);
        let mut sample: Option<IMFSample> = None;
        reader.ReadSample(stream, 0, Some(&mut idx), Some(&mut flags), Some(&mut ts), Some(&mut sample))?;
        let Some(sample) = sample else { std::thread::sleep(Duration::from_millis(5)); continue };
        let buf = sample.ConvertToContiguousBuffer()?;
        let mut px = vec![0u8; w * h * 4];
        if let Ok(b2) = buf.cast::<IMF2DBuffer>() {
            let mut scan0: *mut u8 = std::ptr::null_mut();
            let mut pitch = 0i32;
            b2.Lock2D(&mut scan0, &mut pitch)?;
            for y in 0..h {
                let row = scan0.offset(y as isize * pitch as isize);
                std::ptr::copy_nonoverlapping(row, px.as_mut_ptr().add(y * w * 4), w * 4);
            }
            let _ = b2.Unlock2D();
        } else {
            let mut p: *mut u8 = std::ptr::null_mut();
            let mut len = 0u32;
            buf.Lock(&mut p, None, Some(&mut len))?;
            let n = (len as usize).min(px.len());
            std::ptr::copy_nonoverlapping(p, px.as_mut_ptr(), n);
            let _ = buf.Unlock();
        }
        for a in px.chunks_exact_mut(4) { a[3] = 255; }
        frames += 1;
        if frames == 1 { util::log(&format!("mirror: camera streaming {w}x{h}")); }
        state::with(|st| st.mirror = Some(Image { id: FRAME_ID, w: w as u32, h: h as u32, px: Arc::new(px) }));
        util::wake();
    }
    util::log(&format!("mirror: camera released after {frames} frames"));
    let _ = source.Shutdown();
    Ok(())
}
