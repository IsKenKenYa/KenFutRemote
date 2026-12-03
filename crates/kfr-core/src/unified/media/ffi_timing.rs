use std::{
    ffi::{CString, c_char},
    panic::{AssertUnwindSafe, catch_unwind},
    ptr::null_mut,
};

use kfr_protocol::extensions::media::{MAX_VIDEO_FRAME_BYTES, VideoFrameHeader};
use tokio::sync::mpsc;

use crate::extensions::telemetry::FrameTimingStats;

use super::{
    KfrMediaClientHandle, KfrMediaHostHandle, OutgoingFrame, codec_from_code,
    telemetry::timing_now_us,
};

/// # Safety
/// `handle` must be live and `payload_ptr` must point to `payload_len` readable bytes.
/// Timestamps use `kfr_core_media_timing_now_us`; zero means unavailable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_media_host_send_frame_timed(
    handle: *mut KfrMediaHostHandle,
    frame_id: u64,
    pts_us: u64,
    codec: u8,
    flags: u8,
    width: u16,
    height: u16,
    payload_ptr: *const u8,
    payload_len: u32,
    capture_start_us: u64,
    capture_done_us: u64,
    encode_start_us: u64,
    encode_done_us: u64,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(host) = (unsafe { handle.as_ref() }) else {
            return -1;
        };
        let Some(codec_enum) = codec_from_code(codec) else {
            return -5;
        };
        if payload_ptr.is_null() || payload_len == 0 || (payload_len as usize) > MAX_VIDEO_FRAME_BYTES {
            return -6;
        }
        let sender = host.active_sender.lock().ok().and_then(|g| g.clone());
        let Some(tx) = sender else {
            return -4; // no active remote client
        };
        let payload = unsafe { std::slice::from_raw_parts(payload_ptr, payload_len as usize) }.to_vec();
        let frame = OutgoingFrame {
            header: VideoFrameHeader {
                frame_id,
                pts_us,
                codec: codec_enum,
                flags,
                width,
                height,
                payload_len,
            },
            payload,
            timing: FrameTimingStats {
                frame_index: frame_id,
                capture_start_us,
                capture_done_us,
                encode_start_us,
                encode_done_us,
                packetize_done_us: timing_now_us(),
                ..Default::default()
            },
        };
        if ![
            capture_start_us,
            capture_done_us,
            encode_start_us,
            encode_done_us,
            frame.timing.packetize_done_us,
        ]
        .into_iter()
        .filter(|&timestamp| timestamp != 0)
        .is_sorted()
        {
            return -6;
        }
        match tx.try_send(frame) {
            Ok(()) => 0,
            Err(mpsc::error::TrySendError::Full(_)) => {
                // 会话切换后，旧队列的丢帧不计入新会话。
                if let Ok(sender) = host.active_sender.lock()
                    && sender.as_ref().is_some_and(|current| current.same_channel(&tx))
                    && let Ok(mut timing) = host.timing.lock()
                {
                    timing.record_dropped(1);
                }
                1
            }
            Err(mpsc::error::TrySendError::Closed(_)) => -4,
        }
    }))
    .unwrap_or(-99)
}

#[unsafe(no_mangle)]
pub extern "C" fn kfr_core_media_timing_now_us() -> u64 {
    catch_unwind(timing_now_us).unwrap_or(0)
}

/// # Safety
/// `handle` must be live. Free the returned string with `kfr_core_string_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_media_host_timing_json(
    handle: *mut KfrMediaHostHandle,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let host = (unsafe { handle.as_ref() })?;
        let timing = host.timing.lock().ok()?;
        CString::new(timing.snapshot_json()).ok().map(CString::into_raw)
    }))
    .ok()
    .flatten()
    .unwrap_or(null_mut())
}

/// # Safety
/// `handle` must be live. Free the returned string with `kfr_core_string_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_media_client_timing_json(
    handle: *mut KfrMediaClientHandle,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let client = (unsafe { handle.as_ref() })?;
        let timing = client.timing.lock().ok()?;
        CString::new(timing.session.snapshot_json()).ok().map(CString::into_raw)
    }))
    .ok()
    .flatten()
    .unwrap_or(null_mut())
}

/// # Safety
/// `handle` must be live. Timestamps use `kfr_core_media_timing_now_us`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kfr_core_media_client_report_present(
    handle: *mut KfrMediaClientHandle,
    frame_id: u64,
    decode_start_us: u64,
    decode_done_us: u64,
    present_done_us: u64,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(client) = (unsafe { handle.as_ref() }) else {
            return -1;
        };
        let Ok(mut timing) = client.timing.lock() else {
            return -3;
        };
        timing.report_present(frame_id, decode_start_us, decode_done_us, present_done_us)
    }))
    .unwrap_or(-99)
}
